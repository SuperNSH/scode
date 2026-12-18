//! `poll_events`: drains completed LSP requests (stale-checked),
//! queued lifecycle events, index readiness, watcher batches
//! (silent reload / conflict), diagnostics and LSP status.
//! One coalesced batch per call; never blocks past `timeout`.

use crate::state::{
    AppState, ContentIdentity, DocEntry, EncodingInfo, SearchStreamMsg,
    external_write_without_reload,
};
use crate::types::{AppEvent, DocHandle, ProjectHandle, SearchHandle};
use crate::{App, canon, lsp_forward_delta};
use scode_index::IndexEventKind;
use scode_proto::ChangeOrigin;
use scode_workspace::{ConflictView, FsEventKind, WatchEvent, decode, hash_bytes};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn doc_info_conflict(entry: &DocEntry) -> ConflictView {
    entry.file_state.conflict()
}

fn mark_deleted_on_disk(entry: &mut DocEntry, batch: Option<u64>) {
    let was_deleted = entry.file_state.deleted;
    entry.file_state.deleted_on_disk();
    entry.deleted_batch = batch;
    if !was_deleted {
        entry.file_state.consented = false;
    }
}

fn read_doc_bytes(state: &AppState, path: &std::path::Path) -> Option<Vec<u8>> {
    match state.fs.read(path, crate::project::MAX_DOC_BYTES) {
        Ok(b) => Some(b.as_slice().to_vec()),
        Err(_) => None,
    }
}

const LATE_PAIR_MAX_DIR_ENTRIES: usize = 1000;

fn is_timestamp_suffix(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.bytes().all(|b| {
            b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.' | b':' | b'T' | b'Z' | b'+')
        })
        && text.bytes().filter(|b| b.is_ascii_digit()).count() >= 6
}

fn backup_name_matches(source: &str, dest: &str) -> bool {
    if source.is_empty() || dest.is_empty() {
        return false;
    }
    if let Some(ext) = dest.strip_prefix(&format!(".{source}.")) {
        return matches!(ext, "swp" | "swo" | "swx");
    }
    if dest
        .strip_prefix(&format!("#{source}#"))
        .is_some_and(|s| s.is_empty())
    {
        return true;
    }
    let Some(rest) = dest.strip_prefix(source) else {
        return false;
    };
    if rest == "~" {
        return true;
    }
    if let Some(nums) = rest.strip_prefix(".~").and_then(|r| r.strip_suffix('~'))
        && !nums.is_empty()
        && nums.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    for marker in [".bak", ".orig"] {
        if let Some(tail) = rest.strip_prefix(marker) {
            if tail.is_empty() {
                return true;
            }
            if let Some(ts) = tail.strip_prefix(['.', '~', '-', '_'])
                && (is_timestamp_suffix(ts)
                    || (!ts.is_empty() && ts.bytes().all(|b| b.is_ascii_digit())))
            {
                return true;
            }
        }
        if let Some(head) = rest.strip_suffix(marker)
            && let Some(ts) = head.strip_prefix(['.', '~', '-', '_'])
            && is_timestamp_suffix(ts)
        {
            return true;
        }
    }
    rest.strip_prefix(['.', '~', '-', '_'])
        .is_some_and(is_timestamp_suffix)
}

// why: Emacs backup-by-copying:nil and Vim backupcopy=auto save by renaming the original to a backup and writing a new file at the original name.
/// A destination with a backup-shaped path component is never a pairing or
/// re-path target, in any watcher emission shape or batch timing, even when
/// the source is absent and the destination hash/identity matches the
/// document. W62-01: every aligned parent component pair after the common
/// ancestor is checked, so an outer move to a non-backup name plus an inner
/// backup-shaped rename (`d/sub/f.txt` -> `e/sub~/f.txt`) still holds.
/// The basename check applies only when the parents are unchanged, keeping
/// the W58-02 cross-directory backup-shaped-basename trade-off intact.
/// Owner decision (W58-02): vim/emacs backup-rename saves must stay on the
/// real file; the trade-off is that a user who deliberately renames a file
/// or directory to a backup-shaped name (`x.orig`, `x~`, `#x#`, ...) sees
/// `DeletedOnDisk` at the old path and must reopen/find the moved file.
fn is_backup_destination(source: &Path, dest: &Path) -> bool {
    let (Some(source_parent), Some(dest_parent)) = (source.parent(), dest.parent()) else {
        return false;
    };
    if source_parent == dest_parent {
        let (Some(src), Some(dst)) = (
            source.file_name().and_then(|s| s.to_str()),
            dest.file_name().and_then(|s| s.to_str()),
        ) else {
            return false;
        };
        return backup_name_matches(src, dst);
    }
    let src: Vec<_> = source_parent.components().collect();
    let dst: Vec<_> = dest_parent.components().collect();
    let mut common = 0usize;
    while common < src.len() && common < dst.len() && src[common] == dst[common] {
        common += 1;
    }
    let source_names: Vec<&str> = src[common..]
        .iter()
        .filter_map(|component| component.as_os_str().to_str())
        .collect();
    for component in &dst[common..] {
        let Some(dest_name) = component.as_os_str().to_str() else {
            continue;
        };
        if source_names.contains(&dest_name) {
            continue;
        }
        if source_names
            .iter()
            .any(|source_name| backup_name_matches(source_name, dest_name))
        {
            return true;
        }
    }
    false
}

#[derive(PartialEq, Eq)]
enum PairDestination {
    Follow,
    BackupHold,
    NoMatch,
}

fn pair_destination(source: &Path, dest: &Path, content_identity_matches: bool) -> PairDestination {
    if is_backup_destination(source, dest) {
        PairDestination::BackupHold
    } else if content_identity_matches {
        PairDestination::Follow
    } else {
        PairDestination::NoMatch
    }
}

fn path_within(path: &Path, ancestor: &Path) -> bool {
    path == ancestor || path.starts_with(ancestor)
}

fn held_backup_blocks(
    state: &AppState,
    entry: &DocEntry,
    source: Option<&Path>,
    dest: &Path,
    allow_source_move: bool,
) -> bool {
    if entry.held_backups.iter().any(|held| {
        path_within(dest, held)
            || source.is_some_and(|src| path_within(src, held) || path_within(held, src))
    }) {
        return true;
    }
    if entry.held_backup_contents.is_empty() {
        return false;
    }
    let Some(bytes) = read_doc_bytes(state, dest) else {
        return false;
    };
    let content = ContentIdentity::from_bytes(&bytes);
    if !entry.held_backup_contents.contains(&content) {
        return false;
    }
    if allow_source_move
        && entry.held_backup_source_removal
        && content.hash == entry.file_state.disk_hash
        && identity_positive(
            entry.file_identity,
            crate::state::identity_at(state.fs.as_ref(), dest),
        )
    {
        return false;
    }
    true
}

fn remember_backup_hold(state: &mut AppState, doc: DocHandle, backup: &Path) {
    let content = read_doc_bytes(state, backup).map(|bytes| ContentIdentity::from_bytes(&bytes));
    if let Some(entry) = state.docs.get_mut(&doc) {
        entry.held_backups.insert(backup.to_path_buf());
        if let Some(content) = content {
            entry.held_backup_contents.insert(content);
        }
    }
}

fn unresolved_move_without_pair(
    state: &mut AppState,
    project: ProjectHandle,
    batch: Option<u64>,
    out: &mut Vec<AppEvent>,
) {
    let root = state
        .projects
        .get(&project)
        .map(|project| project.root.clone())
        .unwrap_or_default();
    let handles: Vec<DocHandle> = state
        .docs
        .values()
        .filter(|doc| {
            doc.project == project
                && (doc.file_state.deleted || state.fs.metadata(&doc.path).is_err())
        })
        .map(|doc| doc.handle)
        .collect();
    for handle in handles {
        let mut conflict = None;
        if let Some(entry) = state.docs.get_mut(&handle) {
            let was_deleted = entry.file_state.deleted;
            mark_deleted_on_disk(entry, batch);
            if !was_deleted {
                conflict = Some(doc_info_conflict(entry));
            }
        }
        if let Some(view) = conflict {
            out.push(AppEvent::Conflict { doc: handle, view });
        }
    }
    out.push(AppEvent::RescanNeeded { project, root });
}

fn late_pair_allowed(entry: &DocEntry, batch: Option<u64>) -> bool {
    match (entry.deleted_batch, batch) {
        (Some(deleted_in), Some(current)) if deleted_in == current => true,
        _ => !entry.doc.is_dirty(),
    }
}

fn late_pair_matches(
    state: &AppState,
    candidate: &std::path::Path,
    disk_hash: u64,
    stored_identity: Option<crate::state::FileIdentity>,
) -> bool {
    identity_allows(
        stored_identity,
        crate::state::identity_at(state.fs.as_ref(), candidate),
    ) && read_doc_bytes(state, candidate).is_some_and(|b| hash_bytes(&b) == disk_hash)
}

fn find_late_pair(state: &AppState, root: &Path, missing: &Path) -> (Option<PathBuf>, bool) {
    let Some(doc_entry) = state.docs.values().find(|d| d.path == missing) else {
        return (None, false);
    };
    let disk_hash = doc_entry.file_state.disk_hash;
    let stored_identity = doc_entry.file_identity;
    let mut found: Vec<PathBuf> = Vec::new();
    let mut saw_candidate = false;
    let mut ancestor = Some(missing);
    while let Some(gone) = ancestor {
        if gone == root || !gone.starts_with(root) {
            break;
        }
        if state.fs.metadata(gone).is_err() {
            let Some(parent) = gone.parent() else {
                return (None, saw_candidate);
            };
            if state.fs.metadata(parent).is_ok() {
                let Ok(listing) = state.fs.read_dir_bounded(parent, LATE_PAIR_MAX_DIR_ENTRIES)
                else {
                    return (None, true);
                };
                if listing.truncated {
                    return (None, true);
                }
                let Ok(suffix) = missing.strip_prefix(gone) else {
                    return (None, saw_candidate);
                };
                for entry in &listing.entries {
                    if entry.is_symlink || entry.path == missing {
                        continue;
                    }
                    let candidate = if suffix.as_os_str().is_empty() {
                        entry.path.clone()
                    } else if entry.is_dir {
                        entry.path.join(suffix)
                    } else {
                        continue;
                    };
                    saw_candidate = true;
                    if held_backup_blocks(
                        state,
                        doc_entry,
                        Some(&doc_entry.path),
                        &candidate,
                        false,
                    ) {
                        continue;
                    }
                    let evidence = late_pair_matches(state, &candidate, disk_hash, stored_identity);
                    if pair_destination(gone, &entry.path, evidence) == PairDestination::Follow
                        && pair_destination(missing, &candidate, evidence)
                            == PairDestination::Follow
                    {
                        found.push(candidate);
                    }
                }
                break;
            }
        }
        ancestor = gone.parent();
    }
    if found.len() == 1 {
        (Some(found.remove(0)), false)
    } else {
        (None, saw_candidate || !found.is_empty())
    }
}

/// After a watcher rename re-paths a doc, a `deleted` flag
/// set by an earlier Removed/replay observation in the same
/// batch would otherwise stick forever (the next save then
/// refuses "file was deleted on disk" at the NEW path). When
/// the file is present at the new path, settle the disk
/// state: hash-equal content just clears `deleted` (a
/// conflict remains only if an external write is still
/// unseen, `disk_rev != base_rev`); dirty+changed keeps a
/// ChangedOnDisk conflict; clean+changed resyncs like the
/// Modified-clean path. No-op when not deleted or still gone.
fn settle_deleted_after_repath(
    state: &mut AppState,
    doc: DocHandle,
    new_path: &std::path::Path,
    out: &mut Vec<AppEvent>,
) {
    let (hash, mtime, decoded_text) = {
        let Some(entry) = state.docs.get(&doc) else {
            return;
        };
        if !entry.file_state.deleted {
            return;
        }
        let Some(bytes) = read_doc_bytes(state, new_path) else {
            return;
        };
        let hash = hash_bytes(&bytes);
        let mtime = state.fs.metadata(new_path).ok().and_then(|m| m.modified);
        let decoded_text = if !entry.doc.is_dirty() && hash != entry.file_state.disk_hash {
            let decoded = decode(&bytes);
            Some((decoded.text, decoded.dominant_eol))
        } else {
            None
        };
        (hash, mtime, decoded_text)
    };
    let mut resync_delta = None;
    {
        let Some(entry) = state.docs.get_mut(&doc) else {
            return;
        };
        entry.file_state.deleted = false;
        if let Some((normalized_text, dominant_eol)) = decoded_text {
            let pre_text = if entry.syntax.is_some() {
                entry.doc.text()
            } else {
                String::new()
            };
            let text = entry.resync_text(&normalized_text, dominant_eol);
            let resync_result = entry
                .doc
                .resync(entry.doc_id, &text, ChangeOrigin::ExternalReload);
            if let Ok(delta) = resync_result {
                if entry.syntax.is_some()
                    && let Ok(ies) =
                        crate::features::input_edits_for_delta(&pre_text, delta.edits_slice())
                    && let Some(syntax) = &mut entry.syntax
                {
                    syntax.edited(&ies);
                }
                entry.syntax_stale = true;
                entry.file_state.external_write_observed(hash, mtime);
                entry.doc.mark_saved_current(delta.to);
                let rev = delta.to;
                resync_delta = Some(delta);
                out.push(AppEvent::DocumentReloaded { doc, rev });
            } else {
                external_write_without_reload(entry, hash, mtime);
                out.push(AppEvent::Conflict {
                    doc,
                    view: ConflictView::ChangedOnDisk,
                });
            }
        } else if hash == entry.file_state.disk_hash {
            entry.file_state.disk_mtime = mtime;
            entry.file_state.conflict = entry.file_state.disk_rev != entry.file_state.base_rev;
        } else {
            entry.file_state.disk_hash = hash;
            entry.file_state.disk_mtime = mtime;
            entry.file_state.conflict = true;
            entry.file_state.consented = false;
        }
    }
    if let Some(delta) = resync_delta {
        let entry_ref = state.docs.get(&doc).expect("doc present");
        lsp_forward_delta(state, entry_ref, &delta);
    }
}
/// W20-L4 identity veto for unpaired pairing: refuse when
/// both sides know the file identity and it differs (a
/// rename preserves dev/ino/birth; a different identity
/// provably is not the renamed file). Unknown identity on
/// either side (unsupported fs, metadata failure) falls
/// back to the pre-W20 hash heuristic -- on such a
/// filesystem a delete+create with identical bytes may
/// still hijack, which is the documented trade-off (see
/// research/notes/W21-fix-app.md). Residual on birth-
/// bearing filesystems: a delete+create inside the same
/// timestamp tick as the original creation, with the
/// inode immediately reused, can collide on all three
/// fields and still pair (observed tick ~4ms on the dev
/// fs); the snapshot is taken at open/save time, so the
/// window is a same-tick recreate right after open.
fn identity_allows(
    stored: Option<crate::state::FileIdentity>,
    dest: Option<crate::state::FileIdentity>,
) -> bool {
    match (stored, dest) {
        (Some(a), Some(b)) => a.compatible(&b),
        _ => true,
    }
}

/// W22-L1 identity-positive pairing: both sides know the
/// inode and it is equal, with no other known field
/// differing (dev/created). A genuine rename preserves all
/// three, so this positively identifies the destination as
/// the same file even when BOTH parent dir and file name
/// changed (external move+rename in one step; reviewer
/// probe-xdir shapes B/D both stranded pre-fix). The
/// identity_allows veto still applies on top, so a
/// delete+create whose known identity differs never pairs;
/// the residual same-tick+inode-reuse collision documented
/// on identity_allows can still pair here.
fn identity_positive(
    stored: Option<crate::state::FileIdentity>,
    dest: Option<crate::state::FileIdentity>,
) -> bool {
    match (stored, dest) {
        (Some(a), Some(b)) => {
            matches!((a.ino, b.ino), (Some(x), Some(y)) if x == y) && a.compatible(&b)
        }
        _ => false,
    }
}

/// Shared re-path tail for the Renamed branch and the two
/// unpaired-pairing branches (W20-L2 refactor): set the new
/// path, settle any stuck deleted flag, snapshot the file
/// identity at the new path (W20-L4), notify LSP (rename
/// notification or didClose/didOpen fallback), emit
/// FileChanged. Session persistence stays with callers.
fn repath_doc(
    state: &mut AppState,
    project: ProjectHandle,
    doc: DocHandle,
    old_doc_path: &std::path::Path,
    new_doc_path: &std::path::Path,
    out: &mut Vec<AppEvent>,
) {
    if let Some(e) = state.docs.get_mut(&doc) {
        e.path = new_doc_path.to_path_buf();
        e.file_state.path = new_doc_path.to_path_buf();
        // W24-M1: stored code-action offers name the old
        // path; clear them on every watcher re-path
        // (mirroring revoke) so apply cannot edit a
        // sentinel recreated at the old location.
        e.clear_code_actions();
        e.backup = None;
        e.clear_held_backups();
    }
    let retargeted = state
        .projects
        .get(&project)
        .is_some_and(|p| p.watcher.as_ref().is_some_and(|w| w.only().is_some()));
    if retargeted && let Some(proj) = state.projects.get_mut(&project) {
        if let Some(watcher) = proj.watcher.as_mut() {
            watcher.set_only(new_doc_path);
        }
        if proj.detached {
            proj.detached_file = Some(new_doc_path.to_path_buf());
        }
    }
    crate::state::refresh_readonly_path(state, old_doc_path);
    crate::state::refresh_readonly_path(state, new_doc_path);
    settle_deleted_after_repath(state, doc, new_doc_path, out);
    crate::state::refresh_file_identity(state, doc);
    let (client, lang, text, rev, doc_id) = {
        let e = state.docs.get(&doc).expect("doc present");
        let client = state.live_client(project);
        (
            client,
            e.language_name.clone(),
            e.doc.text(),
            e.doc.revision(),
            e.doc_id,
        )
    };
    if let Some(client) = &client {
        let old_uri = scode_lsp::features::path_to_file_uri(old_doc_path);
        let new_uri = scode_lsp::features::path_to_file_uri(new_doc_path);
        let notified = client.did_rename_files(&old_uri, &new_uri).unwrap_or(false);
        if !notified && let Some(lang) = &lang {
            let _ = client.close_document(doc_id);
            let _ = client.open_document(doc_id, &new_uri, lang, &text);
            let realign = scode_proto::DocDelta::new(
                doc_id,
                scode_proto::Revision::ZERO,
                rev,
                ChangeOrigin::Resync,
                scode_proto::EditList::new(),
                u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX),
            );
            let _ = client.did_change(&realign);
        }
    }
    out.push(AppEvent::FileChanged {
        project,
        path: new_doc_path.to_path_buf(),
    });
}

fn doc_content_observed(
    state: &mut AppState,
    project: ProjectHandle,
    doc: DocHandle,
    path_c: &Path,
    batch: Option<u64>,
    out: &mut Vec<AppEvent>,
) {
    let Some(bytes) = read_doc_bytes(state, path_c) else {
        // Vanished between event and read: treat as removed.
        let root = state.projects.get(&project).map(|p| p.root.clone());
        let (late_pair, late_rescan) = match state.docs.get(&doc) {
            Some(e) if !e.doc.is_dirty() => root
                .as_deref()
                .map_or((None, false), |root| find_late_pair(state, root, path_c)),
            _ => (None, false),
        };
        let root_gone = root
            .as_deref()
            .is_some_and(|root| state.fs.metadata(root).is_err());
        if let Some(e) = state.docs.get_mut(&doc) {
            mark_deleted_on_disk(e, batch);
        }
        if let Some(new_doc_path) = late_pair {
            let old_doc_path = path_c.to_path_buf();
            repath_doc(state, project, doc, &old_doc_path, &new_doc_path, out);
            crate::persist_session_locked(state, project);
            return;
        }
        if root_gone || late_rescan {
            out.push(AppEvent::RescanNeeded {
                project,
                root: root.unwrap_or_default(),
            });
        }
        out.push(AppEvent::Conflict {
            doc,
            view: ConflictView::DeletedOnDisk,
        });
        return;
    };
    if let Some(e) = state.docs.get_mut(&doc) {
        e.clear_held_backups();
    }
    let hash = hash_bytes(&bytes);
    let entry = state.docs.get(&doc).expect("doc present");
    if hash == entry.file_state.disk_hash {
        // W20-L4: snapshot identity at this path too
        // (an atomic external rewrite with equal bytes
        // still replaces the file).
        // W22-L2: an identical recreate after a delete
        // (file present again, bytes unchanged) must
        // clear the DeletedOnDisk banner instead of
        // stranding it until KeepMine/Reload (reviewer
        // probe-recreate pre-fix): mirror
        // settle_deleted_after_repath -- clear deleted
        // and recompute the conflict flag as
        // disk_rev != base_rev, so a dirty buffer shows
        // its normal dirty state and saves again.
        if entry.file_state.deleted {
            let mtime = state.fs.metadata(path_c).ok().and_then(|m| m.modified);
            let view = {
                let e = state.docs.get_mut(&doc).expect("doc present");
                e.file_state.deleted = false;
                e.file_state.disk_mtime = mtime;
                e.file_state.conflict = e.file_state.disk_rev != e.file_state.base_rev;
                doc_info_conflict(e)
            };
            // W24-L2: the branch actually cleared
            // deleted, so emit Conflict with the
            // recomputed view (like dirty-changed and
            // clean-changed below); returning silently
            // left event-driven UIs showing the
            // DeletedOnDisk banner until an unrelated
            // event made them re-query.
            out.push(AppEvent::Conflict { doc, view });
        }
        crate::state::refresh_file_identity(state, doc);
        return; // our own write echo
    }
    let mtime = state.fs.metadata(path_c).ok().and_then(|m| m.modified);
    if entry.doc.is_dirty() {
        let e = state.docs.get_mut(&doc).expect("doc present");
        e.file_state.external_write_observed(hash, mtime);
        // W22-L2: the file is demonstrably present
        // (bytes were just read at this path), so a
        // recreate with changed bytes must surface
        // ChangedOnDisk, not a stale DeletedOnDisk.
        e.file_state.deleted = false;
        out.push(AppEvent::Conflict {
            doc,
            view: ConflictView::ChangedOnDisk,
        });
        crate::state::refresh_file_identity(state, doc);
    } else {
        let decoded = decode(&bytes);
        let e = state.docs.get_mut(&doc).expect("doc present");
        e.encoding = EncodingInfo::from_decoded(&decoded);
        // W14 task 3: same incremental path as typing —
        // record the resync delta (a full replace) via
        // `edited()`; the next query reparses once.
        let pre_text = if e.syntax.is_some() {
            e.doc.text()
        } else {
            String::new()
        };
        let resync_text = e.resync_text(&decoded.text, decoded.dominant_eol);
        let resync_result = e
            .doc
            .resync(e.doc_id, &resync_text, ChangeOrigin::ExternalReload);
        if let Ok(delta) = resync_result {
            if e.syntax.is_some()
                && let Ok(ies) =
                    crate::features::input_edits_for_delta(&pre_text, delta.edits_slice())
                && let Some(syntax) = &mut e.syntax
            {
                syntax.edited(&ies);
            }
            e.syntax_stale = true;
            e.file_state.external_write_observed(hash, mtime);
            e.doc.mark_saved_current(delta.to);
            let rev = delta.to;
            let entry_ref = state.docs.get(&doc).expect("doc present");
            lsp_forward_delta(state, entry_ref, &delta);
            out.push(AppEvent::DocumentReloaded { doc, rev });
            crate::state::refresh_file_identity(state, doc);
        } else {
            external_write_without_reload(e, hash, mtime);
            out.push(AppEvent::Conflict {
                doc,
                view: ConflictView::ChangedOnDisk,
            });
            crate::state::refresh_file_identity(state, doc);
        }
    }
}

pub(crate) fn process_fs_event(
    state: &mut AppState,
    project: ProjectHandle,
    kind: FsEventKind,
    path: &std::path::Path,
    old_path: Option<&std::path::Path>,
    batch: Option<u64>,
    out: &mut Vec<AppEvent>,
) {
    let path_c = canon(path);
    // Rename: re-path every open doc at/under the old location
    // (W15 H3: folder renames observed via the watcher were
    // previously exact-match only, leaving descendants stale).
    if kind == FsEventKind::Renamed {
        if let Some(old) = old_path {
            let old_c = canon(old);
            let root = state.projects.get(&project).map(|p| p.root.clone());
            if root
                .as_deref()
                .is_some_and(|root| root == old_c || root.starts_with(&old_c))
            {
                let docs: Vec<DocHandle> = state
                    .docs
                    .values()
                    .filter(|d| d.project == project)
                    .map(|d| d.handle)
                    .collect();
                for doc in docs {
                    if let Some(e) = state.docs.get_mut(&doc)
                        && state.fs.metadata(&e.path).is_err()
                    {
                        mark_deleted_on_disk(e, batch);
                    }
                    if let Some(e) = state.docs.get(&doc) {
                        out.push(AppEvent::Conflict {
                            doc,
                            view: doc_info_conflict(e),
                        });
                    }
                }
                out.push(AppEvent::RescanNeeded {
                    project,
                    root: root.unwrap_or_default(),
                });
                return;
            }
            let affected: Vec<(DocHandle, std::path::PathBuf, std::path::PathBuf)> = state
                .docs
                .values()
                .filter(|d| d.project == project && (d.path == old_c || d.path.starts_with(&old_c)))
                .map(|d| {
                    let suffix = d
                        .path
                        .strip_prefix(&old_c)
                        .unwrap_or(std::path::Path::new(""));
                    // NB: `join("")` would append a trailing `/`.
                    let new_path = if suffix.as_os_str().is_empty() {
                        path_c.clone()
                    } else {
                        path_c.join(suffix)
                    };
                    (d.handle, d.path.clone(), new_path)
                })
                .collect();
            let had_docs = !affected.is_empty();
            let mut repathed = 0usize;
            for (doc, old_doc_path, new_doc_path) in affected {
                let backup_hold = pair_destination(&old_c, &path_c, true)
                    == PairDestination::BackupHold
                    || pair_destination(&old_doc_path, &new_doc_path, true)
                        == PairDestination::BackupHold;
                if backup_hold {
                    let source_present = read_doc_bytes(state, &old_doc_path).is_some();
                    if source_present {
                        doc_content_observed(state, project, doc, &old_doc_path, batch, out);
                    } else {
                        if let Some(e) = state.docs.get_mut(&doc) {
                            mark_deleted_on_disk(e, batch);
                        }
                        remember_backup_hold(state, doc, &new_doc_path);
                        if let Some(e) = state.docs.get(&doc) {
                            out.push(AppEvent::Conflict {
                                doc,
                                view: doc_info_conflict(e),
                            });
                        }
                    }
                    if let Some(proj) = state.projects.get_mut(&project)
                        && let Some(watcher) = proj.watcher.as_mut()
                        && watcher
                            .only()
                            .is_some_and(|only| only != old_doc_path.as_path())
                    {
                        watcher.set_only(&old_doc_path);
                    }
                    continue;
                }
                repath_doc(state, project, doc, &old_doc_path, &new_doc_path, out);
                repathed += 1;
            }
            // W16-L2: persist the re-pathed tabs (pre-fix the
            // session still held the old path, so a fresh App
            // reopened the renamed folder with no tabs).
            if repathed > 0 {
                crate::persist_session_locked(state, project);
            }
            if had_docs {
                return;
            }
            // W20-L2: zero affected docs. An api rename plus
            // an external rename in one debounce window
            // arrives chain-collapsed as Renamed(src->final)
            // while the doc already sits at the intermediate
            // path from the synchronous api re-path, so the
            // src selection above finds nothing. Fall through
            // to the unpaired-pairing routine below (hash +
            // parent/filename + identity) for the destination
            // before emitting a plain FileChanged.
        } else {
            out.push(AppEvent::FileChanged {
                project,
                path: path_c,
            });
            return;
        }
    }
    let doc = state
        .docs
        .values()
        .find(|d| d.project == project && d.path == path_c)
        .map(|d| d.handle);
    let Some(doc) = doc else {
        // W20-M1: a folder removed on disk arrives as a
        // single Removed(dir) with no per-file events, so the
        // exact-doc lookup above misses every open descendant.
        // Expand to all docs at/under the removed path (the
        // mirror of the Renamed affected-selection): mark each
        // DeletedOnDisk and emit its Conflict, exactly like an
        // exact Removed. A path with no open descendants keeps
        // the plain FileChanged below.
        if kind == FsEventKind::Removed {
            let mut descendants: Vec<(PathBuf, DocHandle)> = state
                .docs
                .values()
                .filter(|d| d.project == project && d.path.starts_with(&path_c))
                .map(|d| (d.path.clone(), d.handle))
                .collect();
            descendants.sort_by(|a, b| a.0.cmp(&b.0));
            // W26-M1 (split emission): the overwritten-inode
            // Removed(dest) can arrive in a later batch than the
            // Renamed(src->dest) that already re-pathed these docs
            // (captured lines: Renamed batch, then a separate
            // Removed(dest) batch). Files present at dest are not
            // deleted; only genuinely missing descendants are
            // marked. A genuine delete+recreate split across
            // batches is covered by the following Created batch.
            descendants.retain(|(path, _)| state.fs.metadata(path).is_err());
            if !descendants.is_empty() {
                for (_, descendant) in descendants {
                    if let Some(e) = state.docs.get_mut(&descendant) {
                        mark_deleted_on_disk(e, batch);
                        out.push(AppEvent::Conflict {
                            doc: descendant,
                            view: doc_info_conflict(e),
                        });
                    }
                }
                return;
            }
        }
        // W19 (re-fuzz): an unpaired rename surfaces as
        // Removed+Created (debouncer pairing is best-effort; a
        // save's temp-rename inside the same debounce window
        // breaks it deterministically — probe: save+rename
        // missed 10/10, plain/save+400ms re-pathed). Pair this
        // Created with a deleted-flagged doc only when exactly
        // one candidate matches on content hash and (same
        // parent dir or same file name, or a known-equal
        // inode identity -- W22-L1), then re-path like the
        // Renamed branch; anything else stays a plain
        // FileChanged and the DeletedOnDisk banner stands.
        // W20-L2: the Renamed zero-affected fall-through
        // above (api+external rename chains) reuses this same
        // pairing routine for its destination.
        // W26-M1 (lone Removed shape): a folder/file rename onto
        // a pre-existing dest can emit only Removed(dest) -- the
        // debouncer loses the whole rename pair (captured in
        // fuzz: raw=[Removed(emptydest)] alone, doc stranded
        // Clean at the old path). When the Removed subject still
        // exists, run the same pairing rescue below against it:
        // missing/deleted docs whose content hash (and identity,
        // when known) matches at the proposed dest path re-path.
        // Genuine removals have the subject missing, so they
        // never reach this rescue.
        if kind == FsEventKind::Created
            || kind == FsEventKind::Renamed
            || (kind == FsEventKind::Removed && state.fs.metadata(&path_c).is_ok())
        {
            // Directory form: an unpaired folder rename arrives
            // as Removed(old dir)+Created(new dir) with no
            // per-file events (re-fuzz sequence probe: dir-only
            // FCs, docs stranded under the old dir). Pair each
            // missing/deleted doc under a missing ancestor dir
            // by suffix + content hash at the proposed path;
            // ambiguous proposals (two docs claiming one path)
            // are skipped.
            if state
                .fs
                .metadata(&path_c)
                .map(|m| m.is_dir)
                .unwrap_or(false)
            {
                let candidates: Vec<(DocHandle, PathBuf, u64, Option<crate::state::FileIdentity>)> =
                    state
                        .docs
                        .values()
                        .filter(|d| {
                            d.project == project
                                && (d.file_state.deleted || state.fs.metadata(&d.path).is_err())
                                && late_pair_allowed(d, batch)
                        })
                        .map(|d| {
                            (
                                d.handle,
                                d.path.clone(),
                                d.file_state.disk_hash,
                                d.file_identity,
                            )
                        })
                        .collect();
                let mut matches: Vec<(DocHandle, PathBuf)> = Vec::new();
                let mut backup_holds: Vec<(DocHandle, PathBuf)> = Vec::new();
                let mut saw_candidates = false;
                for (handle, doc_path, disk_hash, stored_identity) in candidates {
                    // W20-L2 follow-up: try every missing ancestor
                    // as the renamed root, not only the deepest.
                    // A chain-collapsed folder rename (api +
                    // external in one window) renames an ancestor
                    // above the deepest missing dir; only the
                    // correct prefix holds a file matching the
                    // content hash and identity. Ambiguous handles
                    // (matching at two prefixes) are skipped by the
                    // per-handle uniqueness filter below.
                    let mut anc = doc_path.parent();
                    while let Some(p) = anc {
                        if state.fs.metadata(p).is_err()
                            && let Ok(suffix) = doc_path.strip_prefix(p)
                            && !suffix.as_os_str().is_empty()
                        {
                            let proposed = path_c.join(suffix);
                            saw_candidates = true;
                            if state.docs.get(&handle).is_some_and(|e| {
                                held_backup_blocks(state, e, old_path, &proposed, true)
                            }) {
                                anc = p.parent();
                                continue;
                            }
                            let bytes_match = read_doc_bytes(state, &proposed)
                                .is_some_and(|b| hash_bytes(&b) == disk_hash);
                            let evidence = bytes_match
                                && identity_allows(
                                    stored_identity,
                                    crate::state::identity_at(state.fs.as_ref(), &proposed),
                                );
                            let from_kind = pair_destination(p, &path_c, evidence);
                            let file_kind = pair_destination(&doc_path, &proposed, evidence);
                            if from_kind == PairDestination::BackupHold
                                || file_kind == PairDestination::BackupHold
                            {
                                backup_holds.push((handle, proposed));
                            } else if from_kind == PairDestination::Follow
                                && file_kind == PairDestination::Follow
                            {
                                matches.push((handle, proposed));
                            }
                        }
                        anc = p.parent();
                    }
                }
                for (doc, backup) in backup_holds {
                    remember_backup_hold(state, doc, &backup);
                }
                let paired: Vec<(DocHandle, PathBuf)> = matches
                    .iter()
                    .filter(|(handle, proposed)| {
                        matches.iter().filter(|(_, p)| p == proposed).count() == 1
                            && matches.iter().filter(|(h, _)| h == handle).count() == 1
                    })
                    .map(|(h, p)| (*h, p.clone()))
                    .collect();
                if !paired.is_empty() {
                    for (doc, new_doc_path) in paired {
                        let old_doc_path = state
                            .docs
                            .get(&doc)
                            .expect("candidate present")
                            .path
                            .clone();
                        repath_doc(state, project, doc, &old_doc_path, &new_doc_path, out);
                    }
                    crate::persist_session_locked(state, project);
                    return;
                }
                if saw_candidates {
                    unresolved_move_without_pair(state, project, batch, out);
                }
            }
            if let Some(hash) = read_doc_bytes(state, &path_c).map(|b| hash_bytes(&b)) {
                // Candidates: deleted-flagged (Removed processed
                // first) OR old path already gone from disk
                // (Created processed first in the batch — the
                // deterministic save-adjacent ordering).
                // W20-L4: a destination whose known identity
                // differs from the candidate snapshot provably
                // is not the renamed file (delete+create).
                let dest_identity = crate::state::identity_at(state.fs.as_ref(), &path_c);
                let mut candidates: Vec<DocHandle> = Vec::new();
                let mut backup_holds: Vec<(DocHandle, PathBuf)> = Vec::new();
                let mut saw_candidate = false;
                for d in state.docs.values() {
                    if d.project != project
                        || !(d.file_state.deleted || state.fs.metadata(&d.path).is_err())
                        || !late_pair_allowed(d, batch)
                    {
                        continue;
                    }
                    let evidence = d.file_state.disk_hash == hash
                        && identity_allows(d.file_identity, dest_identity);
                    saw_candidate = true;
                    if held_backup_blocks(state, d, old_path, &path_c, true) {
                        continue;
                    }
                    match pair_destination(&d.path, &path_c, evidence) {
                        PairDestination::Follow => candidates.push(d.handle),
                        PairDestination::BackupHold => {
                            backup_holds.push((d.handle, path_c.clone()));
                        }
                        PairDestination::NoMatch => {}
                    }
                }
                for (doc, backup) in backup_holds {
                    remember_backup_hold(state, doc, &backup);
                }
                if candidates.len() == 1 {
                    let doc = candidates[0];
                    let old_doc_path = state
                        .docs
                        .get(&doc)
                        .expect("candidate present")
                        .path
                        .clone();
                    repath_doc(state, project, doc, &old_doc_path, &path_c, out);
                    crate::persist_session_locked(state, project);
                    return;
                }
                if saw_candidate {
                    unresolved_move_without_pair(state, project, batch, out);
                }
            }
        }
        out.push(AppEvent::FileChanged {
            project,
            path: path_c,
        });
        return;
    };
    match kind {
        FsEventKind::Created | FsEventKind::Modified => {
            doc_content_observed(state, project, doc, &path_c, batch, out);
        }
        FsEventKind::Removed => {
            // W26-M1 (split emission): same guard as the folder
            // branch above -- a Removed(dest) arriving after the
            // rename that re-pathed this doc, while the file
            // exists at dest, is the overwritten inode (or a
            // recreate whose Created batch follows), not a
            // deletion. Genuine removals have the path missing.
            if state.fs.metadata(&path_c).is_ok() {
                out.push(AppEvent::FileChanged {
                    project,
                    path: path_c,
                });
                return;
            }
            let e = state.docs.get_mut(&doc).expect("doc present");
            if !e.held_backups.is_empty() {
                e.held_backup_source_removal = true;
            }
            mark_deleted_on_disk(e, batch);
            out.push(AppEvent::Conflict {
                doc,
                view: doc_info_conflict(e),
            });
        }
        FsEventKind::Renamed => {
            // W20-L2 fall-through: a doc already sits at the
            // rename destination (the zero-affected case is
            // handled by pairing above).
            // why: editors and write_atomic replace a file by renaming a temp file over it, which the debouncer reports as Renamed(tmp -> file), never as Modified.
            doc_content_observed(state, project, doc, &path_c, batch, out);
            out.push(AppEvent::FileChanged {
                project,
                path: path_c,
            });
        }
    }
}

impl App {
    /// Polls all event sources for up to `timeout` and returns
    /// one coalesced batch. LSP results older than their
    /// document's current revision (or cancelled) surface as
    /// `StaleDropped`, never as completions.
    ///
    /// `timeout == Duration::ZERO` is non-blocking (the bridge
    /// frame loop polls this way). With `timeout > 0` the call
    /// blocks on a condition variable until a completion or
    /// lifecycle event is notified or the deadline passes (the
    /// bridge awaits a Promise otherwise); watcher, index-scan
    /// and LSP-store sources have no wake hook and are sampled
    /// on each wake and at the deadline.
    pub fn poll_events(&self, timeout: Duration) -> Vec<AppEvent> {
        let started = Instant::now();
        let deadline = started
            .checked_add(timeout)
            .unwrap_or_else(|| started + Duration::from_secs(3600));
        loop {
            self.hub.note_poll_iteration();
            let generation = self.hub.poll_generation();
            let mut out: Vec<AppEvent> = Vec::new();
            {
                let mut state = self.state.lock();
                crate::shared::drain_all_shared_locked(&mut state);
                // Queued lifecycle events (session, backups...).
                while let Some(ev) = state.events.pop_front() {
                    out.push(ev);
                }
                // W15 L5: hub-overflow evictions surface as
                // StaleDropped instead of vanishing silently.
                let (dropped_items, dropped_overflow) = self.hub.drain_dropped_with_overflow();
                for item in dropped_items {
                    let current_rev = state
                        .docs
                        .get(&item.doc)
                        .map(|e| e.doc.revision())
                        .unwrap_or(item.rev);
                    self.hub.forget(item.request);
                    out.push(AppEvent::StaleDropped {
                        request: item.request,
                        doc: item.doc,
                        rev: item.rev,
                        current_rev,
                    });
                }
                if dropped_overflow > 0 {
                    // W16-L5: surface second-level hub loss.
                    out.push(AppEvent::CompletedOverflow {
                        dropped: dropped_overflow,
                    });
                }
                // Completed / stale LSP requests.
                let mut raw: Vec<crate::types::RawCompleted> = Vec::new();
                {
                    let mut q = self.hub.queue.lock().unwrap_or_else(|e| e.into_inner());
                    while let Some(item) = q.pop_front() {
                        raw.push(item);
                    }
                }
                for item in raw {
                    let req = item.request;
                    // W18-L2/L3: consume-order-independent
                    // stamps captured at push time. The live
                    // flag may already be forgotten by the wait
                    // path (`PendingRequest::store_result`);
                    // `forget` below only cleans the map.
                    let cancelled = item.cancelled;
                    let current_rev = state
                        .docs
                        .get(&item.doc)
                        .map(|e| e.doc.revision())
                        .unwrap_or(item.rev);
                    let doc_gone = !state.docs.contains_key(&item.doc);
                    self.hub.forget(req);
                    if cancelled || doc_gone || (!item.applied && current_rev != item.effective_rev)
                    {
                        out.push(AppEvent::StaleDropped {
                            request: req,
                            doc: item.doc,
                            rev: item.rev,
                            current_rev,
                        });
                    } else {
                        out.push(AppEvent::Completed(crate::types::Completed {
                            request: req,
                            doc: item.doc,
                            rev: item.rev,
                            result: item.result,
                        }));
                    }
                }
                {
                    let handles: Vec<SearchHandle> = state.searches.keys().copied().collect();
                    for handle in handles {
                        let mut rows: Vec<scode_search::FileMatch> = Vec::new();
                        let mut done = false;
                        if let Some(stream) = state.searches.get(&handle) {
                            loop {
                                match stream.rx.try_recv() {
                                    Ok(SearchStreamMsg::Rows(chunk)) => rows.extend(chunk),
                                    Ok(SearchStreamMsg::Done) => {
                                        done = true;
                                        break;
                                    }
                                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                        done = true;
                                        break;
                                    }
                                }
                            }
                        }
                        if done {
                            state.searches.remove(&handle);
                        }
                        if !rows.is_empty() || done {
                            out.push(AppEvent::SearchRows { handle, rows, done });
                        }
                    }
                }
                // Per-project sources.
                let project_handles: Vec<ProjectHandle> = state.projects.keys().copied().collect();
                for handle in project_handles {
                    if state.projects.get(&handle).is_some_and(|p| {
                        p.session_dirty
                            && p.session_last_write
                                .is_some_and(|t| t.elapsed() >= crate::SESSION_WRITE_INTERVAL)
                    }) {
                        crate::write_session_locked(&mut state, handle);
                    }
                    // Index readiness + watch batches.
                    let (stats_opt, watch_batch) = {
                        let proj = state.projects.get(&handle);
                        let stats = proj.and_then(|p| p.index.as_ref().map(|i| i.stats()));
                        let batch =
                            proj.and_then(|p| p.index_watch.as_ref().and_then(|w| w.try_recv()));
                        (stats, batch)
                    };
                    if let Some(stats) = stats_opt {
                        let root = state
                            .projects
                            .get(&handle)
                            .map(|p| p.root.clone())
                            .unwrap_or_default();
                        let mut emit_partial = false;
                        let mut emit_complete = false;
                        if let Some(proj) = state.projects.get_mut(&handle) {
                            if stats.files > 0 && !proj.index_partial_emitted {
                                proj.index_partial_emitted = true;
                                emit_partial = true;
                            }
                            if stats.complete
                                && !proj.index_complete_emitted
                                && !proj.index_is_placeholder
                            {
                                proj.index_complete_emitted = true;
                                emit_complete = true;
                            }
                        }
                        let engine = state
                            .projects
                            .get(&handle)
                            .map(|p| p.engine)
                            .unwrap_or(scode_index::EngineId::Ignore);
                        // W15 L1: emit BOTH events when a slow
                        // poller first observes a completed
                        // scan (pre-fix `else if` coalesced the
                        // pair into a single complete=true and
                        // the partial was never delivered).
                        if emit_partial {
                            out.push(AppEvent::IndexReady {
                                project: handle,
                                root: root.clone(),
                                files: stats.files,
                                complete: false,
                                engine,
                            });
                        }
                        if emit_complete {
                            out.push(AppEvent::IndexReady {
                                project: handle,
                                root,
                                files: stats.files,
                                complete: true,
                                engine,
                            });
                        }
                    }
                    if let Some(batch) = watch_batch {
                        let root = state
                            .projects
                            .get(&handle)
                            .map(|p| p.root.clone())
                            .unwrap_or_default();
                        for ev in &batch {
                            if ev.kind == IndexEventKind::Rescan {
                                out.push(AppEvent::RescanNeeded {
                                    project: handle,
                                    root: root.clone(),
                                });
                            }
                        }
                    }
                    // Watcher batch (non-blocking poll), bounded
                    // per call (W15 L9): at most
                    // `MAX_FS_EVENTS_PER_POLL` events are
                    // processed per project per poll_events
                    // call; the remainder stays queued in
                    // `pending_fs_events` for the next call
                    // instead of holding the lock (and blowing
                    // the caller's timeout) for a whole batch.
                    const MAX_FS_EVENTS_PER_POLL: usize = 256;
                    if state
                        .projects
                        .get(&handle)
                        .is_some_and(|p| p.pending_fs_events.is_empty())
                    {
                        let watch_ev = {
                            match state.projects.get_mut(&handle) {
                                Some(proj) => match &mut proj.watcher {
                                    Some(w) => w.poll().ok().flatten(),
                                    None => None,
                                },
                                None => None,
                            }
                        };
                        match watch_ev {
                            Some(WatchEvent::Batch(events)) => {
                                state.fs_batch_seq = state.fs_batch_seq.saturating_add(1);
                                let seq = state.fs_batch_seq;
                                if let Some(proj) = state.projects.get_mut(&handle) {
                                    proj.pending_fs_batch = Some(seq);
                                    proj.pending_fs_events.extend(events);
                                }
                            }
                            Some(WatchEvent::RescanNeeded) => {
                                let root = state
                                    .projects
                                    .get(&handle)
                                    .map(|p| p.root.clone())
                                    .unwrap_or_default();
                                out.push(AppEvent::RescanNeeded {
                                    project: handle,
                                    root,
                                });
                            }
                            None => {}
                        }
                    }
                    {
                        let mut budget = MAX_FS_EVENTS_PER_POLL;
                        let fs_batch = state.projects.get(&handle).and_then(|p| p.pending_fs_batch);
                        while budget > 0 {
                            let next = state
                                .projects
                                .get_mut(&handle)
                                .and_then(|p| p.pending_fs_events.pop_front());
                            let Some(ev) = next else {
                                break;
                            };
                            budget -= 1;
                            process_fs_event(
                                &mut state,
                                handle,
                                ev.kind,
                                &ev.path,
                                ev.old_path.as_deref(),
                                fs_batch,
                                &mut out,
                            );
                        }
                    }
                    // Diagnostics + LSP status diffs.
                    let client = state.live_client(handle);
                    if let Some(client) = &client {
                        let status = client.status();
                        let changed = match state.projects.get(&handle) {
                            Some(proj) => proj.last_status.as_ref() != Some(&status),
                            None => false,
                        };
                        if changed {
                            if let Some(proj) = state.projects.get_mut(&handle) {
                                proj.last_status = Some(status.clone());
                            }
                            out.push(AppEvent::LspStatus {
                                project: handle,
                                status,
                            });
                        }
                        let docs: Vec<DocHandle> = state
                            .docs
                            .values()
                            .filter(|d| d.project == handle)
                            .map(|d| d.handle)
                            .collect();
                        for doc in docs {
                            let uri = {
                                let e = state.docs.get(&doc).expect("doc present");
                                scode_lsp::features::path_to_file_uri(&e.path)
                            };
                            // W15 L9: check the generation
                            // FIRST; only clone the diagnostics
                            // snapshot when it actually moved
                            // (the 3ms poll loop previously
                            // re-cloned every doc's diagnostics
                            // on every iteration).
                            let generation = client.diagnostics_generation(&uri);
                            let known_generation =
                                state.docs.get(&doc).map(|e| e.last_diagnostics_generation);
                            if known_generation == Some(generation) {
                                continue;
                            }
                            let diags = client.diagnostics(&uri);
                            // W14 task 2: emit on every arrival
                            // (generation moved), dedup only the
                            // `changed` flag (snapshot compare).
                            let mut emit: Option<bool> = None;
                            if let Some(e) = state.docs.get_mut(&doc) {
                                let changed = e.last_diagnostics != diags;
                                e.last_diagnostics = diags.clone();
                                e.last_diagnostics_generation = generation;
                                emit = Some(changed);
                            }
                            if let Some(changed) = emit {
                                out.push(AppEvent::DiagnosticsUpdated {
                                    doc,
                                    diagnostics: diags,
                                    changed,
                                    generation,
                                });
                            }
                        }
                    }
                }
            }
            let restart_handles: Vec<ProjectHandle> = {
                let mut state = self.state.lock();
                let lsp_on = state.settings.lsp_enabled;
                let mut handles: Vec<ProjectHandle> = state
                    .projects
                    .iter()
                    .filter(|(_, p)| p.needs_restart)
                    .map(|(h, _)| *h)
                    .collect();
                handles.sort_by_key(|h| h.as_u64());
                let mut ready = Vec::new();
                for handle in handles {
                    let info = state
                        .projects
                        .get(&handle)
                        .map(|p| (p.root.clone(), p.client.is_some(), p.needs_restart));
                    let Some((root, has_client, needed)) = info else {
                        continue;
                    };
                    let live = state.trust.is_trusted(&root);
                    if let Some(proj) = state.projects.get_mut(&handle) {
                        proj.needs_restart = false;
                    }
                    if needed && lsp_on && has_client && live {
                        ready.push(handle);
                    }
                }
                ready
            };
            for handle in restart_handles {
                let _ = self.restart_lsp(handle);
            }
            if !out.is_empty() {
                return out;
            }
            let now = Instant::now();
            if now >= deadline {
                return out;
            }
            let remaining = deadline - now;
            self.hub.wait_poll_change(generation, remaining);
        }
    }
}

#[cfg(test)]
mod w26_tests {
    use super::*;
    use crate::{App, AppConfig, TrustDecision};
    use std::path::PathBuf;

    pub(crate) fn w26_fixture() -> (App, PathBuf, ProjectHandle) {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"));
        std::fs::create_dir_all(&base).unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = base.join(format!("w26-poll-{}-{nanos}", std::process::id()));
        let root = dir.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let app = App::new(AppConfig::with_storage_root(dir.join("storage"))).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open project");
        (app, root, project)
    }

    /// W26-M1 (split emission, red on pre-fix code): the
    /// overwritten-inode Removed(dest) can arrive in a later
    /// watcher batch than the Renamed(src->dest) that re-pathed
    /// the docs. Processing that Removed while the files exist
    /// at dest must not mark the docs DeletedOnDisk. Genuine
    /// removals (paths actually missing) still mark.
    #[test]
    fn w26_m1_split_batch_removed_dest_exists_does_not_strand() {
        let (app, root, project) = w26_fixture();
        for rel in [
            "g1/a.rs", "g2/b.rs", "g3/c.rs", "g4/d.rs", "g5/e.rs", "g6/f.rs", "g7/g.rs",
        ] {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("content-{rel}\n")).unwrap();
        }
        let doc1 = app
            .open_document(project, &root.join("g1/a.rs"))
            .expect("doc1");
        let doc2 = app
            .open_document(project, &root.join("g2/b.rs"))
            .expect("doc2");
        let doc3 = app
            .open_document(project, &root.join("g3/c.rs"))
            .expect("doc3");
        let doc4 = app
            .open_document(project, &root.join("g4/d.rs"))
            .expect("doc4");
        let doc5 = app
            .open_document(project, &root.join("g5/e.rs"))
            .expect("doc5");
        let doc6 = app
            .open_document(project, &root.join("g6/f.rs"))
            .expect("doc6");
        let doc7 = app
            .open_document(project, &root.join("g7/g.rs"))
            .expect("doc7");
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            process_fs_event(
                &mut state,
                project,
                FsEventKind::Removed,
                &root.join("g1"),
                None,
                None,
                &mut out,
            );
            assert!(
                out.iter()
                    .all(|ev| !matches!(ev, AppEvent::Conflict { doc, .. } if *doc == doc1)),
                "split-batch folder Removed emitted Conflict for doc1: {out:?}"
            );
        }
        assert_eq!(
            app.document(doc1).expect("info").conflict,
            ConflictView::Clean,
            "W26-M1 regression (split batch): Removed(dest dir) with moved files present at dest marked doc DeletedOnDisk"
        );
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            process_fs_event(
                &mut state,
                project,
                FsEventKind::Removed,
                &root.join("g2/b.rs"),
                None,
                None,
                &mut out,
            );
            assert!(
                out.iter()
                    .all(|ev| !matches!(ev, AppEvent::Conflict { doc, .. } if *doc == doc2)),
                "split-batch file Removed emitted Conflict for doc2: {out:?}"
            );
        }
        assert_eq!(
            app.document(doc2).expect("info").conflict,
            ConflictView::Clean,
            "W26-M1 regression (split batch): Removed(dest file) with the file present at dest marked doc DeletedOnDisk"
        );
        std::fs::remove_file(root.join("g3/c.rs")).unwrap();
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            process_fs_event(
                &mut state,
                project,
                FsEventKind::Removed,
                &root.join("g3/c.rs"),
                None,
                None,
                &mut out,
            );
        }
        assert_eq!(
            app.document(doc3).expect("info").conflict,
            ConflictView::DeletedOnDisk,
            "control: genuine file removal (path missing) must mark DeletedOnDisk"
        );
        std::fs::remove_file(root.join("g4/d.rs")).unwrap();
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            process_fs_event(
                &mut state,
                project,
                FsEventKind::Removed,
                &root.join("g4"),
                None,
                None,
                &mut out,
            );
        }
        assert_eq!(
            app.document(doc4).expect("info").conflict,
            ConflictView::DeletedOnDisk,
            "control: genuine folder removal with descendant missing must mark DeletedOnDisk"
        );
        // Lone Removed(dest) folder shape (captured in fuzz):
        // the debouncer emitted only Removed(emptydest) for a
        // folder rename onto a pre-existing empty dir -- no
        // Renamed, no Removed(src). The doc must still be
        // rescued to the dest path by pairing (hash + suffix).
        std::fs::create_dir(root.join("g5dest")).unwrap();
        std::fs::rename(root.join("g5"), root.join("g5dest")).unwrap();
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            process_fs_event(
                &mut state,
                project,
                FsEventKind::Removed,
                &root.join("g5dest"),
                None,
                None,
                &mut out,
            );
        }
        assert_eq!(
            app.document(doc5).expect("info").path,
            root.join("g5dest/e.rs"),
            "W26-M1 regression (lone Removed): folder rename onto existing empty dir emitted only Removed(dest); doc stranded at the old path"
        );
        assert_eq!(
            app.document(doc5).expect("info").conflict,
            ConflictView::Clean,
            "W26-M1 regression (lone Removed): rescued doc must be Clean at the dest path"
        );
        // Control: a lone Removed(existing empty dir) must not
        // rescue a genuinely missing doc to a path that does
        // not hold its content.
        std::fs::remove_file(root.join("g6/f.rs")).unwrap();
        std::fs::create_dir(root.join("g6dest")).unwrap();
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            process_fs_event(
                &mut state,
                project,
                FsEventKind::Removed,
                &root.join("g6dest"),
                None,
                None,
                &mut out,
            );
        }
        assert_eq!(
            app.document(doc6).expect("info").path,
            root.join("g6/f.rs"),
            "control: lone Removed(existing dir) must not repath a genuinely missing doc whose content is not at dest"
        );
        // Lone Removed(dest file) shape: file renamed onto a
        // pre-existing same-dir file, only Removed(dest)
        // emitted. Pairing (same parent + hash) rescues.
        std::fs::write(root.join("g7/dest.rs"), "pre-existing\n").unwrap();
        std::fs::rename(root.join("g7/g.rs"), root.join("g7/dest.rs")).unwrap();
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            process_fs_event(
                &mut state,
                project,
                FsEventKind::Removed,
                &root.join("g7/dest.rs"),
                None,
                None,
                &mut out,
            );
        }
        assert_eq!(
            app.document(doc7).expect("info").path,
            root.join("g7/dest.rs"),
            "W26-M1 regression (lone Removed file): doc stranded at the old path after overwrite rename emitted only Removed(dest)"
        );
    }

    #[test]
    fn w46_ro_watcher_repath_moves_readonly_flag() {
        let (app, root, project) = w26_fixture();
        let a = root.join("a.txt");
        std::fs::write(&a, "a\n").unwrap();
        let ro = app.open_document_read_only(&a).expect("ro open");
        let b = root.join("b.txt");
        std::fs::rename(&a, &b).unwrap();
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            process_fs_event(
                &mut state,
                project,
                FsEventKind::Renamed,
                &b,
                Some(a.as_path()),
                None,
                &mut out,
            );
        }
        let info = app.document(ro).expect("info after repath");
        assert!(info.read_only, "watcher-renamed doc must stay read-only");
        assert_eq!(info.path, b);
        app.close_document(project, ro, crate::types::DirtyPolicy::Discard)
            .expect("close watcher-renamed ro");
        std::fs::write(&a, "fresh a\n").unwrap();
        let reopened = app.open_document(project, &a).expect("open recreated a");
        let after = app.document(reopened).expect("info recreated").read_only;
        assert!(
            !after,
            "watcher repath must not leak read-only to the old path: recreated_a_read_only={after} expected false"
        );
    }
}

#[cfg(test)]
mod w31_poll_tests {
    use super::*;
    use crate::types::{CompletedResult, RawCompleted};
    use scode_proto::{RequestId, Revision, ScodeError};

    #[cfg(target_os = "linux")]
    fn voluntary_switches_current_thread() -> Option<u64> {
        let link = std::fs::read_link("/proc/thread-self").ok()?;
        let tid = link
            .components()
            .next_back()?
            .as_os_str()
            .to_string_lossy()
            .parse::<u64>()
            .ok()?;
        let status = std::fs::read_to_string(format!("/proc/self/task/{tid}/status")).ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
                return rest.trim().parse::<u64>().ok();
            }
        }
        None
    }

    #[test]
    fn w31_poll_events_wakes_on_hub_push() {
        let (app, _root, _project) = super::w26_tests::w26_fixture();
        let drain_deadline = Instant::now() + Duration::from_secs(10);
        let mut saw_complete = false;
        while Instant::now() < drain_deadline && !saw_complete {
            let batch = app.poll_events(Duration::from_millis(50));
            saw_complete = batch
                .iter()
                .any(|ev| matches!(ev, AppEvent::IndexReady { complete: true, .. }));
        }
        while !app.poll_events(Duration::ZERO).is_empty() {}
        let hub = app.hub.clone();
        let pusher = hub.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(800));
            pusher.push(RawCompleted {
                request: RequestId::new(1),
                doc: crate::types::DocHandle::new(999_999),
                rev: Revision::ZERO,
                effective_rev: Revision::ZERO,
                cancelled: false,
                applied: false,
                result: CompletedResult::Error(ScodeError::cancelled()),
            });
        });
        #[cfg(target_os = "linux")]
        let switches_before = voluntary_switches_current_thread();
        let iterations_before = hub.poll_iterations();
        let started = Instant::now();
        let batch = app.poll_events(Duration::from_secs(5));
        let elapsed = started.elapsed();
        #[cfg(target_os = "linux")]
        let switches_after = voluntary_switches_current_thread();
        handle.join().expect("pusher thread");
        assert!(
            batch
                .iter()
                .any(|ev| matches!(ev, AppEvent::StaleDropped { .. })),
            "w31 poll wake: hub push did not surface in poll batch: {batch:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "w31 poll wake: poll_events took {elapsed:?} after hub push at 800ms (condvar notify lost)"
        );
        let iterations_delta = hub.poll_iterations().saturating_sub(iterations_before);
        assert!(
            iterations_delta <= 10,
            "w31 poll wake: poll iterations {iterations_delta} during poll to hub push at 800ms (bound 10; 3ms sleep loop >= 100, condvar wait <= 2)"
        );
        #[cfg(target_os = "linux")]
        if let (Some(before), Some(after)) = (switches_before, switches_after) {
            let delta = after.saturating_sub(before);
            assert!(
                delta <= 10,
                "w31 poll wake: voluntary context switches {delta} during poll to hub push at 800ms (bound 10; pre-fix 3ms sleep loop >= 100, condvar wait <= 2)"
            );
        }
    }
}

#[cfg(test)]
mod w52_tests {
    use super::*;
    use crate::App;
    use std::path::Path;

    fn inject(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
        batch: Option<u64>,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, batch, &mut out);
        out
    }

    fn write_tree(root: &Path, dirs: usize, files_per_dir: usize) {
        for d in 0..dirs {
            let subdir = root.join(format!("pkg{d}"));
            std::fs::create_dir_all(&subdir).unwrap();
            for f in 0..files_per_dir {
                std::fs::write(subdir.join(format!("m{f}.rs")), "fn f() {}\n").unwrap();
            }
        }
    }

    #[test]
    fn w52_rename_before_watch_registration_reconciled_by_content() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        write_tree(&root, 120, 10);
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        std::fs::rename(&a, &b).unwrap();
        let started = Instant::now();
        inject(&app, project, FsEventKind::Modified, &a, None, None);
        eprintln!(
            "w52 late pair over a 121-entry parent took {:?}",
            started.elapsed()
        );
        let info = app.document(doc).expect("info after replay");
        assert_eq!(
            info.path, b,
            "W52 regression: install-time replay of a rename that landed before the watch was registered left the doc at a.rs"
        );
        assert_eq!(
            info.conflict,
            ConflictView::Clean,
            "W52 regression: late-paired doc must be Clean at b.rs"
        );
        assert_eq!(app.document_text(doc).expect("text kept"), "v1\n");
        app.save_document(doc).expect("save at the new path");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "v1\n");
    }

    #[test]
    fn w52_folder_rename_before_watch_registration_reconciled_by_content() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let x = sub.join("x.rs");
        std::fs::write(&x, "fn x() {}\n").unwrap();
        let doc = app.open_document(project, &x).expect("open x");
        std::fs::rename(&sub, root.join("sub_r")).unwrap();
        inject(&app, project, FsEventKind::Modified, &x, None, None);
        let info = app.document(doc).expect("info after replay");
        assert_eq!(
            info.path,
            root.join("sub_r/x.rs"),
            "W52 regression: folder rename before the watch was registered left the doc under the missing folder"
        );
        assert_eq!(info.conflict, ConflictView::Clean);
        assert_eq!(app.document_text(doc).expect("text kept"), "fn x() {}\n");
    }

    #[test]
    fn w52_late_pairing_refuses_doc_edited_since_last_disk_hash() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        app.document_edited(doc, "v1 edited\n").expect("edit");
        let mut state = app.state.lock();
        std::fs::rename(&a, &b).unwrap();
        let mut out = Vec::new();
        process_fs_event(
            &mut state,
            project,
            FsEventKind::Modified,
            &a,
            None,
            None,
            &mut out,
        );
        let e = state.docs.get(&doc).expect("info after replay");
        assert_eq!(
            e.path, a,
            "W52: a doc edited since its last known disk hash must not late-pair"
        );
        assert_eq!(e.file_state.conflict(), ConflictView::DeletedOnDisk);
        assert_eq!(e.doc.text(), "v1 edited\n");
    }

    #[test]
    fn w52_late_pairing_refuses_recreated_identical_sibling() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        let mut state = app.state.lock();
        std::fs::remove_file(&a).unwrap();
        std::fs::write(&b, "v1\n").unwrap();
        let mut out = Vec::new();
        process_fs_event(
            &mut state,
            project,
            FsEventKind::Modified,
            &a,
            None,
            None,
            &mut out,
        );
        let e = state.docs.get(&doc).expect("info after replay");
        assert_eq!(
            e.path, a,
            "W52: delete+create of identical bytes (new inode) must not late-pair"
        );
        assert_eq!(e.file_state.conflict(), ConflictView::DeletedOnDisk);
    }

    #[test]
    fn w52_split_emission_removed_then_created_pairs_clean_doc() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        let mut state = app.state.lock();
        std::fs::rename(&a, &b).unwrap();
        let mut out = Vec::new();
        process_fs_event(
            &mut state,
            project,
            FsEventKind::Removed,
            &a,
            None,
            Some(1),
            &mut out,
        );
        assert_eq!(
            state.docs.get(&doc).expect("info").file_state.conflict(),
            ConflictView::DeletedOnDisk,
            "control: Removed(a) alone marks DeletedOnDisk"
        );
        std::thread::sleep(Duration::from_millis(250));
        process_fs_event(
            &mut state,
            project,
            FsEventKind::Created,
            &b,
            None,
            Some(2),
            &mut out,
        );
        let e = state.docs.get(&doc).expect("info after Created(b)");
        assert_eq!(
            e.path, b,
            "W52: split emission must late-pair a clean doc (path stuck at a.rs)"
        );
        assert_eq!(e.file_state.conflict(), ConflictView::Clean);
        assert_eq!(e.doc.text(), "v1\n");
    }

    #[test]
    fn w52_split_emission_does_not_pair_doc_edited_since_deletion() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        app.document_edited(doc, "v1 edited\n").expect("edit");
        let mut state = app.state.lock();
        std::fs::rename(&a, &b).unwrap();
        let mut out = Vec::new();
        process_fs_event(
            &mut state,
            project,
            FsEventKind::Removed,
            &a,
            None,
            Some(1),
            &mut out,
        );
        std::thread::sleep(Duration::from_millis(250));
        process_fs_event(
            &mut state,
            project,
            FsEventKind::Created,
            &b,
            None,
            Some(2),
            &mut out,
        );
        let e = state.docs.get(&doc).expect("info after Created(b)");
        assert_eq!(
            e.path, a,
            "W52: a doc edited since its last known disk hash must not late-pair"
        );
        assert_eq!(e.file_state.conflict(), ConflictView::DeletedOnDisk);
        assert_eq!(e.doc.text(), "v1 edited\n");
    }

    #[test]
    fn w52_same_batch_removed_created_keeps_pairing_for_dirty_doc() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        app.document_edited(doc, "v1 edited\n").expect("edit");
        let mut state = app.state.lock();
        std::fs::rename(&a, &b).unwrap();
        let mut out = Vec::new();
        process_fs_event(
            &mut state,
            project,
            FsEventKind::Removed,
            &a,
            None,
            Some(7),
            &mut out,
        );
        process_fs_event(
            &mut state,
            project,
            FsEventKind::Created,
            &b,
            None,
            Some(7),
            &mut out,
        );
        let e = state.docs.get(&doc).expect("info after Created(b)");
        assert_eq!(
            e.path, b,
            "W52: in-window (same batch) pairing of a dirty doc must be unchanged"
        );
        assert_eq!(e.doc.text(), "v1 edited\n");
    }
}

#[cfg(test)]
mod w54_tests {
    use super::*;
    use crate::App;
    use scode_proto::ErrorCode;
    use scode_workspace::{
        DirEntry, FileBytes, FileSystem, LocalFs, Metadata, WriteOptions, WriteReport,
    };
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn inject(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, None, &mut out);
        out
    }

    #[test]
    fn w53_06_rename_of_the_project_root_does_not_repath_docs_outside_the_root() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let x = root.join("x.rs");
        std::fs::write(&x, "fn x() {}\n").unwrap();
        let doc = app.open_document(project, &x).expect("open x");
        let renamed = root.with_file_name("proj_r");
        std::fs::rename(&root, &renamed).unwrap();
        let out = inject(&app, project, FsEventKind::Modified, &x, None);
        let info = app.document(doc).expect("info after replay");
        assert_eq!(
            info.path, x,
            "W53-06 regression: a rename of the project root re-pathed the doc outside the root"
        );
        assert!(
            info.path.starts_with(&root),
            "the doc keeps an in-root path: {}",
            info.path.display()
        );
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "fn x() {}\n");
        assert!(
            out.iter()
                .any(|e| matches!(e, AppEvent::RescanNeeded { project: p, .. } if *p == project)),
            "a renamed root is a project-level rescan: {out:?}"
        );
        let save = app
            .save_document(doc)
            .map(|r| r.bytes_written)
            .map_err(|e| e.code);
        assert_eq!(
            save,
            Err(ErrorCode::Conflict),
            "a doc that stayed inside the renamed root is DeletedOnDisk, never saved at the old path"
        );
        std::fs::rename(&renamed, &root).unwrap();
    }

    #[test]
    fn w53_06_injected_rename_of_the_root_keeps_every_doc_inside_the_root() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let x = root.join("x.rs");
        let y = root.join("sub/y.rs");
        std::fs::create_dir_all(y.parent().unwrap()).unwrap();
        std::fs::write(&x, "fn x() {}\n").unwrap();
        std::fs::write(&y, "fn y() {}\n").unwrap();
        let dx = app.open_document(project, &x).expect("open x");
        let dy = app.open_document(project, &y).expect("open y");
        let elsewhere = root.with_file_name("proj_r");
        std::fs::rename(&root, &elsewhere).unwrap();
        let out = inject(&app, project, FsEventKind::Renamed, &elsewhere, Some(&root));
        for (doc, path) in [(dx, &x), (dy, &y)] {
            let info = app.document(doc).expect("info");
            assert_eq!(
                info.path, *path,
                "W53-06 regression: Renamed(root -> elsewhere) re-pathed docs outside the root"
            );
            assert_eq!(
                info.conflict,
                ConflictView::DeletedOnDisk,
                "the files are gone from the project root"
            );
        }
        assert!(
            out.iter()
                .any(|e| matches!(e, AppEvent::RescanNeeded { project: p, .. } if *p == project)),
            "events={out:?}"
        );
        std::fs::rename(&elsewhere, &root).unwrap();
    }

    #[test]
    fn w53_06_control_rename_of_a_folder_inside_the_root_still_repaths() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let x = sub.join("x.rs");
        std::fs::write(&x, "fn x() {}\n").unwrap();
        let doc = app.open_document(project, &x).expect("open x");
        std::fs::rename(&sub, root.join("sub_r")).unwrap();
        inject(&app, project, FsEventKind::Modified, &x, None);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, root.join("sub_r/x.rs"));
        assert_eq!(info.conflict, ConflictView::Clean);
    }

    struct NoUnboundedReadDirFs {
        inner: LocalFs,
        bounded_calls: AtomicUsize,
    }

    impl FileSystem for NoUnboundedReadDirFs {
        fn read(&self, path: &Path, max: usize) -> scode_proto::ScodeResult<FileBytes> {
            self.inner.read(path, max)
        }
        fn write_atomic(
            &self,
            path: &Path,
            bytes: &[u8],
            opts: WriteOptions,
        ) -> scode_proto::ScodeResult<WriteReport> {
            self.inner.write_atomic(path, bytes, opts)
        }
        fn metadata(&self, path: &Path) -> scode_proto::ScodeResult<Metadata> {
            self.inner.metadata(path)
        }
        fn read_dir(&self, path: &Path) -> scode_proto::ScodeResult<Vec<DirEntry>> {
            panic!(
                "W53-07 regression: unbounded read_dir of {} under the state lock",
                path.display()
            )
        }
        fn read_dir_bounded(
            &self,
            path: &Path,
            max_entries: usize,
        ) -> scode_proto::ScodeResult<scode_workspace::BoundedDirListing> {
            self.bounded_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.read_dir_bounded(path, max_entries)
        }
        fn create_dir_all(&self, path: &Path) -> scode_proto::ScodeResult<()> {
            self.inner.create_dir_all(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> scode_proto::ScodeResult<()> {
            self.inner.rename(from, to)
        }
        fn remove(&self, path: &Path, trash: bool) -> scode_proto::ScodeResult<()> {
            self.inner.remove(path, trash)
        }
    }

    #[test]
    fn w53_07_late_pair_scan_uses_the_bounded_listing() {
        let base = std::env::var_os("TMPDIR")
            .map(std::path::PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| std::path::PathBuf::from(h).join("cache/tmp"))
                    .filter(|p| !p.as_os_str().is_empty())
            })
            .unwrap_or_else(|| std::path::PathBuf::from("target/w54-unit"));
        let dir = base.join(format!(
            "w54-late-pair-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = dir.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(dir.join("storage")).unwrap();
        let fs = Arc::new(NoUnboundedReadDirFs {
            inner: LocalFs::new(),
            bounded_calls: AtomicUsize::new(0),
        });
        let app =
            App::new(crate::AppConfig::with_storage_root(dir.join("storage")).with_fs(fs.clone()))
                .expect("app");
        let project = app
            .open_project(&root, crate::TrustDecision::Untrusted)
            .expect("open project");
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        std::fs::rename(&a, &b).unwrap();
        inject(&app, project, FsEventKind::Modified, &a, None);
        let info = app.document(doc).expect("info after replay");
        assert_eq!(
            (info.path.as_path(), info.conflict),
            (b.as_path(), ConflictView::Clean),
            "the bounded listing still pairs a 2-entry parent"
        );
        assert_eq!(
            fs.bounded_calls.load(Ordering::SeqCst),
            1,
            "exactly one bounded listing per missing doc"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod w57_tests {
    use super::*;
    use crate::types::ConflictResolution;
    use crate::{App, AppConfig, TrustDecision};
    use scode_proto::ErrorCode;
    use std::path::PathBuf;

    fn inject_batch(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
        batch: u64,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, Some(batch), &mut out);
        out
    }

    fn fixture(label: &str) -> (App, PathBuf, ProjectHandle) {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"));
        std::fs::create_dir_all(&base).unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = base.join(format!("w57-{label}-{}-{nanos}", std::process::id()));
        let root = dir.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(dir.join("storage")).unwrap();
        let app = App::new(AppConfig::with_storage_root(dir.join("storage"))).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open project");
        (app, root, project)
    }

    #[test]
    fn w55_01_backup_destination_variants_keep_doc_on_source() {
        for (i, name) in [
            "a.txt~",
            ".a.txt.swp",
            "#a.txt#",
            "a.txt.orig",
            "a.txt.bak",
            "a.txt.20261216-120000",
            "a.txt.bak.2026-12-16_12-00-00",
            "a.txt.~1~",
            "a.txt.orig.20261216T120000",
        ]
        .into_iter()
        .enumerate()
        {
            let (app, root, project) = fixture("backup-variant");
            let path = root.join("a.txt");
            std::fs::write(&path, "v1\n").unwrap();
            let doc = app.open_document(project, &path).expect("open");
            let backup = root.join(name);
            std::fs::rename(&path, &backup).unwrap();
            std::fs::write(&path, "v2\n").unwrap();
            inject_batch(
                &app,
                project,
                FsEventKind::Renamed,
                &backup,
                Some(&path),
                i as u64 + 1,
            );
            let info = app.document(doc).expect("info");
            assert_eq!(
                info.path, path,
                "W55-01 regression: backup shape {name} moved the document to the backup"
            );
            assert_eq!(
                app.document_text(doc).unwrap_or_default(),
                "v2\n",
                "backup shape {name} must reload the rewritten source"
            );
            assert_eq!(info.conflict, ConflictView::Clean);
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), "v1\n");
        }
    }

    #[test]
    fn w55_01_backup_rename_following_batch_reloads_source() {
        let (app, root, project) = fixture("backup-following");
        let path = root.join("a.txt");
        let backup = root.join("a.txt~");
        std::fs::write(&path, "v1\n").unwrap();
        let doc = app.open_document(project, &path).expect("open");
        std::fs::rename(&path, &backup).unwrap();
        inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&path), 1);
        let gone = app.document(doc).expect("info gone");
        assert_eq!(gone.path, path);
        assert_eq!(gone.conflict, ConflictView::DeletedOnDisk);
        std::fs::write(&path, "v3\n").unwrap();
        inject_batch(&app, project, FsEventKind::Created, &path, None, 2);
        let info = app.document(doc).expect("info restored");
        assert_eq!(info.path, path);
        assert_eq!(info.conflict, ConflictView::Clean);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "v3\n");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "v1\n");
    }

    #[test]
    fn w55_01_dirty_backup_rename_surfaces_conflict_and_keepmine_saves_source() {
        let (app, root, project) = fixture("backup-dirty");
        let path = root.join("a.txt");
        let backup = root.join("a.txt~");
        std::fs::write(&path, "v1\n").unwrap();
        let doc = app.open_document(project, &path).expect("open");
        app.document_edited(doc, "USER EDITS\n").unwrap();
        std::fs::rename(&path, &backup).unwrap();
        std::fs::write(&path, "EXTERNAL v2\n").unwrap();
        let out = inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&path), 1);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, path);
        assert_eq!(info.conflict, ConflictView::ChangedOnDisk);
        assert!(info.dirty);
        assert_eq!(
            out.iter()
                .filter(|e| matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::ChangedOnDisk } if *d == doc))
                .count(),
            1
        );
        assert_eq!(
            app.save_document(doc).map_err(|e| e.code),
            Err(ErrorCode::Conflict)
        );
        app.resolve_conflict(doc, ConflictResolution::KeepMine)
            .unwrap();
        let saved = app.save_document(doc).expect("save after keep mine");
        assert_eq!(saved.path, path);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "USER EDITS\n");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "v1\n");
    }

    #[test]
    fn w55_01_dirty_backup_rename_following_batch_conflicts() {
        let (app, root, project) = fixture("backup-dirty-following");
        let path = root.join("a.txt");
        let backup = root.join("a.txt~");
        std::fs::write(&path, "v1\n").unwrap();
        let doc = app.open_document(project, &path).expect("open");
        app.document_edited(doc, "USER EDITS\n").unwrap();
        std::fs::rename(&path, &backup).unwrap();
        inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&path), 1);
        std::fs::write(&path, "EXTERNAL\n").unwrap();
        inject_batch(&app, project, FsEventKind::Modified, &path, None, 2);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, path);
        assert_eq!(info.conflict, ConflictView::ChangedOnDisk);
        assert_eq!(
            app.save_document(doc).map_err(|e| e.code),
            Err(ErrorCode::Conflict)
        );
    }

    #[test]
    fn w55_01_control_non_backup_rename_still_repaths() {
        let (app, root, project) = fixture("normal-rename");
        let path = root.join("a.txt");
        let renamed = root.join("b.txt");
        std::fs::write(&path, "v1\n").unwrap();
        let doc = app.open_document(project, &path).expect("open");
        std::fs::rename(&path, &renamed).unwrap();
        inject_batch(
            &app,
            project,
            FsEventKind::Renamed,
            &renamed,
            Some(&path),
            1,
        );
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, renamed);
        assert_eq!(info.conflict, ConflictView::Clean);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "v1\n");
    }
}

#[cfg(test)]
mod w59_tests {
    use super::*;
    use crate::{App, AppConfig, TrustDecision};
    use scode_proto::ErrorCode;
    use std::path::PathBuf;

    fn fixture(label: &str) -> (App, PathBuf, ProjectHandle) {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"));
        std::fs::create_dir_all(&base).unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = base.join(format!("w59-{label}-{}-{nanos}", std::process::id()));
        let root = dir.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(dir.join("storage")).unwrap();
        let app = App::new(AppConfig::with_storage_root(dir.join("storage"))).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open project");
        (app, root, project)
    }

    fn inject_batch(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
        batch: u64,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, Some(batch), &mut out);
        out
    }

    fn source_rewrite_outcome(
        app: &App,
        project: ProjectHandle,
        doc: DocHandle,
        path: &Path,
        backup: &Path,
        dirty: bool,
    ) {
        std::fs::write(path, "EXTERNAL v2\n").unwrap();
        inject_batch(app, project, FsEventKind::Created, path, None, 2);
        inject_batch(app, project, FsEventKind::Modified, path, None, 2);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, path);
        if dirty {
            assert_eq!(info.conflict, ConflictView::ChangedOnDisk);
            assert!(info.dirty);
            assert_eq!(app.document_text(doc).unwrap_or_default(), "USER EDITS\n");
            assert_eq!(
                app.save_document(doc).map_err(|e| e.code),
                Err(ErrorCode::Conflict)
            );
        } else {
            assert_eq!(info.conflict, ConflictView::Clean);
            assert!(!info.dirty);
            assert_eq!(app.document_text(doc).unwrap_or_default(), "EXTERNAL v2\n");
        }
        assert_eq!(std::fs::read_to_string(path).unwrap(), "EXTERNAL v2\n");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), "v1\n");
    }

    #[test]
    fn w58_01_exact_backup_rename_keeps_source_clean_and_dirty() {
        for dirty in [false, true] {
            let label = if dirty { "exact-dirty" } else { "exact-clean" };
            let (app, root, project) = fixture(label);
            let path = root.join("a.txt");
            let backup = root.join("a.txt~");
            std::fs::write(&path, "v1\n").unwrap();
            let doc = app.open_document(project, &path).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            std::fs::rename(&path, &backup).unwrap();
            std::fs::write(&path, "EXTERNAL v2\n").unwrap();
            inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&path), 1);
            inject_batch(&app, project, FsEventKind::Created, &path, None, 1);
            inject_batch(&app, project, FsEventKind::Modified, &path, None, 1);
            let info = app.document(doc).expect("info");
            assert_eq!(info.path, path, "dirty={dirty}");
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), "v1\n");
            if dirty {
                assert_eq!(info.conflict, ConflictView::ChangedOnDisk);
                assert!(info.dirty);
                assert_eq!(app.document_text(doc).unwrap_or_default(), "USER EDITS\n");
                assert_eq!(
                    app.save_document(doc).map_err(|e| e.code),
                    Err(ErrorCode::Conflict)
                );
            } else {
                assert_eq!(info.conflict, ConflictView::Clean);
                assert_eq!(app.document_text(doc).unwrap_or_default(), "EXTERNAL v2\n");
            }
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "EXTERNAL v2\n");
        }
    }

    #[test]
    fn w58_01_unpaired_same_batch_backup_keeps_source_clean_and_dirty() {
        for dirty in [false, true] {
            let label = if dirty {
                "unpaired-same-dirty"
            } else {
                "unpaired-same-clean"
            };
            let (app, root, project) = fixture(label);
            let path = root.join("a.txt");
            let backup = root.join("a.txt~");
            std::fs::write(&path, "v1\n").unwrap();
            let doc = app.open_document(project, &path).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            std::fs::rename(&path, &backup).unwrap();
            inject_batch(&app, project, FsEventKind::Removed, &path, None, 1);
            inject_batch(&app, project, FsEventKind::Created, &backup, None, 1);
            let mid = app.document(doc).expect("mid");
            assert_eq!(mid.path, path, "dirty={dirty}");
            assert_eq!(mid.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(mid.dirty, dirty);
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), "v1\n");
            source_rewrite_outcome(&app, project, doc, &path, &backup, dirty);
        }
    }

    #[test]
    fn w58_01_unpaired_cross_batch_backup_keeps_source_clean_and_dirty() {
        for dirty in [false, true] {
            let label = if dirty {
                "unpaired-cross-dirty"
            } else {
                "unpaired-cross-clean"
            };
            let (app, root, project) = fixture(label);
            let path = root.join("a.txt");
            let backup = root.join("a.txt~");
            std::fs::write(&path, "v1\n").unwrap();
            let doc = app.open_document(project, &path).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            std::fs::rename(&path, &backup).unwrap();
            inject_batch(&app, project, FsEventKind::Removed, &path, None, 1);
            inject_batch(&app, project, FsEventKind::Created, &backup, None, 2);
            let mid = app.document(doc).expect("mid");
            assert_eq!(mid.path, path, "dirty={dirty}");
            assert_eq!(mid.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(mid.dirty, dirty);
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), "v1\n");
            source_rewrite_outcome(&app, project, doc, &path, &backup, dirty);
        }
    }

    #[test]
    fn w58_01_find_late_pair_skips_backup_destination_clean_and_dirty() {
        for dirty in [false, true] {
            let label = if dirty {
                "late-pair-dirty"
            } else {
                "late-pair-clean"
            };
            let (app, root, project) = fixture(label);
            let path = root.join("a.txt");
            let backup = root.join("a.txt~");
            std::fs::write(&path, "v1\n").unwrap();
            let doc = app.open_document(project, &path).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            std::fs::rename(&path, &backup).unwrap();
            inject_batch(&app, project, FsEventKind::Modified, &path, None, 1);
            let mid = app.document(doc).expect("mid");
            assert_eq!(mid.path, path, "dirty={dirty}");
            assert_eq!(mid.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(mid.dirty, dirty);
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), "v1\n");
            source_rewrite_outcome(&app, project, doc, &path, &backup, dirty);
        }
    }

    #[test]
    fn w58_02_genuine_rename_to_backup_shape_stays_deleted_at_source_clean_and_dirty() {
        for dirty in [false, true] {
            for name in ["a.txt~", "a.txt.orig"] {
                let label = if dirty {
                    "genuine-backup-dirty"
                } else {
                    "genuine-backup-clean"
                };
                let (app, root, project) = fixture(label);
                let path = root.join("a.txt");
                let backup = root.join(name);
                std::fs::write(&path, "v1\n").unwrap();
                let doc = app.open_document(project, &path).expect("open");
                if dirty {
                    app.document_edited(doc, "USER EDITS\n").unwrap();
                }
                std::fs::rename(&path, &backup).unwrap();
                inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&path), 1);
                let info = app.document(doc).expect("info");
                assert_eq!(info.path, path, "dirty={dirty} name={name}");
                assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
                assert_eq!(info.dirty, dirty);
                assert_eq!(
                    app.document_text(doc).unwrap_or_default(),
                    if dirty { "USER EDITS\n" } else { "v1\n" }
                );
                assert_eq!(std::fs::read_to_string(&backup).unwrap(), "v1\n");
                assert_eq!(
                    app.save_document(doc).map_err(|e| e.code),
                    Err(ErrorCode::Conflict)
                );
                assert_eq!(std::fs::read_to_string(&backup).unwrap(), "v1\n");
                source_rewrite_outcome(&app, project, doc, &path, &backup, dirty);
            }
        }
    }
}

#[cfg(test)]
mod w60_tests {
    use super::*;
    use crate::{App, AppConfig, TrustDecision};
    use scode_proto::ErrorCode;
    use std::path::PathBuf;

    fn fixture(label: &str) -> (App, PathBuf, ProjectHandle) {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"));
        std::fs::create_dir_all(&base).unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = base.join(format!("w60-{label}-{}-{nanos}", std::process::id()));
        let root = dir.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(dir.join("storage")).unwrap();
        let app = App::new(AppConfig::with_storage_root(dir.join("storage"))).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open project");
        (app, root, project)
    }

    fn inject_batch(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
        batch: u64,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, Some(batch), &mut out);
        out
    }

    fn assert_held_then_source_rewrite(
        app: &App,
        project: ProjectHandle,
        doc: DocHandle,
        source: &Path,
        backup: &Path,
        dirty: bool,
    ) {
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, source);
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(info.dirty, dirty);
        assert_eq!(
            app.document_text(doc).unwrap_or_default(),
            if dirty { "USER EDITS\n" } else { "v1\n" }
        );
        assert_eq!(std::fs::read_to_string(backup).unwrap(), "v1\n");
        assert_eq!(
            app.save_document(doc).map_err(|e| e.code),
            Err(ErrorCode::Conflict)
        );
        assert_eq!(std::fs::read_to_string(backup).unwrap(), "v1\n");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(source, "EXTERNAL v2\n").unwrap();
        inject_batch(app, project, FsEventKind::Created, source, None, 2);
        inject_batch(app, project, FsEventKind::Modified, source, None, 2);
        let info = app.document(doc).expect("info after rewrite");
        assert_eq!(info.path, source);
        if dirty {
            assert_eq!(info.conflict, ConflictView::ChangedOnDisk);
            assert!(info.dirty);
            assert_eq!(app.document_text(doc).unwrap_or_default(), "USER EDITS\n");
            assert_eq!(
                app.save_document(doc).map_err(|e| e.code),
                Err(ErrorCode::Conflict)
            );
        } else {
            assert_eq!(info.conflict, ConflictView::Clean);
            assert!(!info.dirty);
            assert_eq!(app.document_text(doc).unwrap_or_default(), "EXTERNAL v2\n");
        }
        assert_eq!(std::fs::read_to_string(source).unwrap(), "EXTERNAL v2\n");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), "v1\n");
    }

    #[test]
    fn w60_01_exact_dir_backup_rename_with_per_file_events_keeps_doc_at_source() {
        for dirty in [false, true] {
            for order in ["dir-first", "file-first"] {
                let (app, root, project) = fixture(&format!("exact-dir-{dirty}-{order}"));
                let dir = root.join("d");
                let backup_dir = root.join("d~");
                let source = dir.join("a.txt");
                let backup_file = backup_dir.join("a.txt");
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(&source, "v1\n").unwrap();
                let doc = app.open_document(project, &source).expect("open");
                if dirty {
                    app.document_edited(doc, "USER EDITS\n").unwrap();
                }
                std::fs::rename(&dir, &backup_dir).unwrap();
                if order == "dir-first" {
                    inject_batch(
                        &app,
                        project,
                        FsEventKind::Renamed,
                        &backup_dir,
                        Some(&dir),
                        1,
                    );
                    inject_batch(
                        &app,
                        project,
                        FsEventKind::Renamed,
                        &backup_file,
                        Some(&source),
                        1,
                    );
                } else {
                    inject_batch(
                        &app,
                        project,
                        FsEventKind::Renamed,
                        &backup_file,
                        Some(&source),
                        1,
                    );
                    inject_batch(
                        &app,
                        project,
                        FsEventKind::Renamed,
                        &backup_dir,
                        Some(&dir),
                        1,
                    );
                }
                assert_held_then_source_rewrite(&app, project, doc, &source, &backup_file, dirty);
            }
        }
    }

    #[test]
    fn w60_01_unpaired_dir_backup_rename_per_file_events_same_batch_keeps_doc_at_source() {
        for dirty in [false, true] {
            let (app, root, project) = fixture(&format!("unpaired-same-{dirty}"));
            let dir = root.join("d");
            let backup_dir = root.join("d~");
            let source = dir.join("a.txt");
            let backup_file = backup_dir.join("a.txt");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&source, "v1\n").unwrap();
            let doc = app.open_document(project, &source).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            std::fs::rename(&dir, &backup_dir).unwrap();
            inject_batch(&app, project, FsEventKind::Removed, &dir, None, 1);
            inject_batch(&app, project, FsEventKind::Created, &backup_dir, None, 1);
            inject_batch(&app, project, FsEventKind::Created, &backup_file, None, 1);
            assert_held_then_source_rewrite(&app, project, doc, &source, &backup_file, dirty);
        }
    }

    #[test]
    fn w60_01_unpaired_dir_backup_rename_per_file_events_cross_batch_keeps_doc_at_source() {
        for dirty in [false, true] {
            let (app, root, project) = fixture(&format!("unpaired-cross-{dirty}"));
            let dir = root.join("d");
            let backup_dir = root.join("d~");
            let source = dir.join("a.txt");
            let backup_file = backup_dir.join("a.txt");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&source, "v1\n").unwrap();
            let doc = app.open_document(project, &source).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            std::fs::rename(&dir, &backup_dir).unwrap();
            inject_batch(&app, project, FsEventKind::Removed, &dir, None, 1);
            inject_batch(&app, project, FsEventKind::Created, &backup_dir, None, 2);
            inject_batch(&app, project, FsEventKind::Created, &backup_file, None, 3);
            assert_held_then_source_rewrite(&app, project, doc, &source, &backup_file, dirty);
        }
    }

    #[test]
    fn w60_01_find_late_pair_dir_backup_rename_skips_backup_clean_and_dirty() {
        for dirty in [false, true] {
            let (app, root, project) = fixture(&format!("late-dir-{dirty}"));
            let dir = root.join("d");
            let backup_dir = root.join("d~");
            let source = dir.join("a.txt");
            let backup_file = backup_dir.join("a.txt");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&source, "v1\n").unwrap();
            let doc = app.open_document(project, &source).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            std::fs::rename(&dir, &backup_dir).unwrap();
            inject_batch(&app, project, FsEventKind::Modified, &source, None, 1);
            assert_held_then_source_rewrite(&app, project, doc, &source, &backup_file, dirty);
        }
    }

    #[test]
    fn w60_01_genuine_dir_rename_to_backup_shape_stays_deleted_at_source() {
        for dirty in [false, true] {
            let (app, root, project) = fixture(&format!("genuine-dir-{dirty}"));
            let dir = root.join("d");
            let backup_dir = root.join("d~");
            let source = dir.join("a.txt");
            let backup_file = backup_dir.join("a.txt");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&source, "v1\n").unwrap();
            let doc = app.open_document(project, &source).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            std::fs::rename(&dir, &backup_dir).unwrap();
            inject_batch(
                &app,
                project,
                FsEventKind::Renamed,
                &backup_dir,
                Some(&dir),
                1,
            );
            let info = app.document(doc).expect("info");
            assert_eq!(info.path, source);
            assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(info.dirty, dirty);
            assert_eq!(
                app.document_text(doc).unwrap_or_default(),
                if dirty { "USER EDITS\n" } else { "v1\n" }
            );
            assert_eq!(std::fs::read_to_string(&backup_file).unwrap(), "v1\n");
            assert_held_then_source_rewrite(&app, project, doc, &source, &backup_file, dirty);
        }
    }

    #[test]
    fn w60_01_cross_directory_backup_shaped_basename_still_follows() {
        let (app, root, project) = fixture("cross-dir-follow");
        let cd = root.join("cd");
        let other = root.join("other");
        std::fs::create_dir_all(&cd).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let source = cd.join("a.txt");
        let dest = other.join("a.txt~");
        std::fs::write(&source, "v1\n").unwrap();
        let doc = app.open_document(project, &source).expect("open");
        std::fs::rename(&source, &dest).unwrap();
        inject_batch(&app, project, FsEventKind::Renamed, &dest, Some(&source), 1);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, dest);
        assert_eq!(info.conflict, ConflictView::Clean);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "v1\n");
    }
}

#[cfg(test)]
mod w62_tests {
    use super::*;
    use crate::types::ConflictResolution;
    use crate::{App, AppConfig, TrustDecision};
    use std::path::PathBuf;

    fn fixture(label: &str) -> (App, PathBuf, ProjectHandle) {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"));
        std::fs::create_dir_all(&base).unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = base.join(format!("w62-{label}-{}-{nanos}", std::process::id()));
        let root = dir.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(dir.join("storage")).unwrap();
        let app = App::new(AppConfig::with_storage_root(dir.join("storage"))).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open project");
        (app, root, project)
    }

    fn inject_batch(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
        batch: u64,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, Some(batch), &mut out);
        out
    }

    fn held_len(app: &App, doc: DocHandle) -> usize {
        app.state
            .lock()
            .docs
            .get(&doc)
            .map(|e| e.held_backups.len())
            .unwrap_or(0)
    }

    #[test]
    fn w62_01_multi_component_backup_ancestor_holds_clean_and_dirty() {
        for dirty in [false, true] {
            let (app, root, project) = fixture(&format!("multi-{dirty}"));
            let old_d = root.join("d");
            std::fs::create_dir_all(old_d.join("sub")).unwrap();
            let source = old_d.join("sub/f.txt");
            std::fs::write(&source, "v1\n").unwrap();
            let doc = app.open_document(project, &source).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            let new_e = root.join("e");
            std::fs::rename(&old_d, &new_e).unwrap();
            let old_sub = new_e.join("sub");
            let new_sub = new_e.join("sub~");
            std::fs::rename(&old_sub, &new_sub).unwrap();
            let dest = new_sub.join("f.txt");
            inject_batch(&app, project, FsEventKind::Renamed, &dest, Some(&source), 1);
            let info = app.document(doc).expect("info");
            assert_eq!(info.path, source, "dirty={dirty}");
            assert_eq!(info.conflict, ConflictView::DeletedOnDisk, "dirty={dirty}");
            assert_eq!(info.dirty, dirty);
            assert_eq!(
                app.document_text(doc).unwrap_or_default(),
                if dirty { "USER EDITS\n" } else { "v1\n" }
            );
            assert_eq!(std::fs::read_to_string(&dest).unwrap(), "v1\n");
        }
    }

    #[test]
    fn w62_02_backup_hold_blocks_later_backup_dir_and_file_renames() {
        for dirty in [false, true] {
            let (app, root, project) = fixture(&format!("hold-dir-{dirty}"));
            let d = root.join("d");
            std::fs::create_dir_all(&d).unwrap();
            let source = d.join("f.txt");
            std::fs::write(&source, "v1\n").unwrap();
            let doc = app.open_document(project, &source).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            let backup_d = root.join("d~");
            std::fs::rename(&d, &backup_d).unwrap();
            inject_batch(&app, project, FsEventKind::Renamed, &backup_d, Some(&d), 1);
            let moved_d = root.join("e");
            std::fs::rename(&backup_d, &moved_d).unwrap();
            inject_batch(
                &app,
                project,
                FsEventKind::Renamed,
                &moved_d,
                Some(&backup_d),
                2,
            );
            let moved_file = moved_d.join("f.txt");
            inject_batch(
                &app,
                project,
                FsEventKind::Renamed,
                &moved_file,
                Some(&backup_d.join("f.txt")),
                2,
            );
            let info = app.document(doc).expect("info");
            assert_eq!(info.path, source, "dirty={dirty}");
            assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(info.dirty, dirty);
            assert_eq!(
                app.document_text(doc).unwrap_or_default(),
                if dirty { "USER EDITS\n" } else { "v1\n" }
            );
            assert_eq!(std::fs::read_to_string(&moved_file).unwrap(), "v1\n");

            let (app, root, project) = fixture(&format!("hold-file-{dirty}"));
            let d = root.join("d");
            std::fs::create_dir_all(&d).unwrap();
            let source = d.join("f.txt");
            std::fs::write(&source, "v1\n").unwrap();
            let doc = app.open_document(project, &source).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            let backup_d = root.join("d~");
            std::fs::rename(&d, &backup_d).unwrap();
            inject_batch(&app, project, FsEventKind::Renamed, &backup_d, Some(&d), 1);
            let other = root.join("other");
            std::fs::create_dir_all(&other).unwrap();
            let backup_file = backup_d.join("f.txt");
            let moved_file = other.join("f.txt");
            std::fs::rename(&backup_file, &moved_file).unwrap();
            inject_batch(
                &app,
                project,
                FsEventKind::Renamed,
                &moved_file,
                Some(&backup_file),
                2,
            );
            let info = app.document(doc).expect("info");
            assert_eq!(info.path, source, "dirty={dirty}");
            assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(info.dirty, dirty);
            assert_eq!(
                app.document_text(doc).unwrap_or_default(),
                if dirty { "USER EDITS\n" } else { "v1\n" }
            );
            assert_eq!(std::fs::read_to_string(&moved_file).unwrap(), "v1\n");
        }
    }

    #[test]
    fn w62_02_hold_clears_on_source_reappearance_reload_and_resolve() {
        let (app, root, project) = fixture("hold-clear-source");
        let d = root.join("d");
        std::fs::create_dir_all(&d).unwrap();
        let source = d.join("f.txt");
        std::fs::write(&source, "v1\n").unwrap();
        let doc = app.open_document(project, &source).expect("open");
        let backup_d = root.join("d~");
        std::fs::rename(&d, &backup_d).unwrap();
        inject_batch(&app, project, FsEventKind::Renamed, &backup_d, Some(&d), 1);
        assert!(held_len(&app, doc) > 0);
        std::fs::create_dir_all(d.parent().unwrap()).unwrap();
        std::fs::rename(&backup_d, &d).unwrap();
        std::fs::write(&source, "v2\n").unwrap();
        inject_batch(&app, project, FsEventKind::Created, &source, None, 2);
        assert_eq!(held_len(&app, doc), 0);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, source);
        assert_eq!(info.conflict, ConflictView::Clean);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "v2\n");

        let (app, root, project) = fixture("hold-clear-reload");
        let d = root.join("d");
        std::fs::create_dir_all(&d).unwrap();
        let source = d.join("f.txt");
        std::fs::write(&source, "v1\n").unwrap();
        let doc = app.open_document(project, &source).expect("open");
        let backup_d = root.join("d~");
        std::fs::rename(&d, &backup_d).unwrap();
        inject_batch(&app, project, FsEventKind::Renamed, &backup_d, Some(&d), 1);
        assert!(held_len(&app, doc) > 0);
        std::fs::rename(&backup_d, &d).unwrap();
        let reloaded = app.reload_document(doc).expect("reload");
        assert_eq!(held_len(&app, reloaded), 0);

        let (app, root, project) = fixture("hold-clear-resolve");
        let d = root.join("d");
        std::fs::create_dir_all(&d).unwrap();
        let source = d.join("f.txt");
        std::fs::write(&source, "v1\n").unwrap();
        let doc = app.open_document(project, &source).expect("open");
        app.document_edited(doc, "USER EDITS\n").unwrap();
        let backup_d = root.join("d~");
        std::fs::rename(&d, &backup_d).unwrap();
        inject_batch(&app, project, FsEventKind::Renamed, &backup_d, Some(&d), 1);
        assert!(held_len(&app, doc) > 0);
        app.resolve_conflict(doc, ConflictResolution::KeepMine)
            .expect("keep mine");
        assert_eq!(held_len(&app, doc), 0);
    }
}

#[cfg(test)]
mod w64_tests {
    use super::*;
    use crate::{App, AppConfig, TrustDecision};
    use std::path::PathBuf;

    fn fixture(label: &str) -> (App, PathBuf, ProjectHandle) {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"));
        std::fs::create_dir_all(&base).unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = base.join(format!("w64-{label}-{}-{nanos}", std::process::id()));
        let root = dir.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(dir.join("storage")).unwrap();
        let app = App::new(AppConfig::with_storage_root(dir.join("storage"))).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open project");
        (app, root, project)
    }

    fn inject_batch(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
        batch: u64,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, Some(batch), &mut out);
        out
    }

    fn held_is_empty(app: &App, doc: DocHandle) -> bool {
        app.state.lock().docs.get(&doc).is_some_and(|entry| {
            entry.held_backups.is_empty() && entry.held_backup_contents.is_empty()
        })
    }

    #[test]
    fn w64_01_inserted_parent_backup_component_holds_clean_and_dirty() {
        for dirty in [false, true] {
            let (app, root, project) = fixture(&format!("inserted-{dirty}"));
            let d = root.join("d");
            std::fs::create_dir_all(d.join("sub")).unwrap();
            let source = d.join("sub/f.txt");
            std::fs::write(
                &source, "v1
",
            )
            .unwrap();
            let doc = app.open_document(project, &source).expect("open");
            if dirty {
                app.document_edited(
                    doc,
                    "USER EDITS
",
                )
                .unwrap();
            }
            let dest_dir = root.join("e/inner/sub~");
            std::fs::create_dir_all(&dest_dir).unwrap();
            let dest = dest_dir.join("f.txt");
            std::fs::rename(&source, &dest).unwrap();
            inject_batch(&app, project, FsEventKind::Renamed, &dest, Some(&source), 1);
            let info = app.document(doc).expect("info");
            assert_eq!(info.path, source, "dirty={dirty}");
            assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(info.dirty, dirty);
            assert_eq!(
                app.document_text(doc).unwrap_or_default(),
                if dirty {
                    "USER EDITS
"
                } else {
                    "v1
"
                }
            );
            assert_eq!(
                std::fs::read_to_string(&dest).unwrap(),
                "v1
"
            );
        }
    }

    #[test]
    fn w64_02_content_identity_hold_blocks_moved_backups_clean_and_dirty() {
        for dirty in [false, true] {
            for (removed_batch, created_batch) in [(2u64, 2u64), (2, 3)] {
                let (app, root, project) = fixture(&format!("hold-dir-{dirty}-{created_batch}"));
                let d = root.join("d");
                std::fs::create_dir_all(&d).unwrap();
                let source = d.join("f.txt");
                std::fs::write(
                    &source, "v1
",
                )
                .unwrap();
                let doc = app.open_document(project, &source).expect("open");
                if dirty {
                    app.document_edited(
                        doc,
                        "USER EDITS
",
                    )
                    .unwrap();
                }
                let backup_dir = root.join("d~");
                std::fs::rename(&d, &backup_dir).unwrap();
                inject_batch(
                    &app,
                    project,
                    FsEventKind::Renamed,
                    &backup_dir,
                    Some(&d),
                    1,
                );
                assert_eq!(
                    app.document(doc).unwrap().conflict,
                    ConflictView::DeletedOnDisk
                );
                let moved_dir = root.join("e");
                std::fs::rename(&backup_dir, &moved_dir).unwrap();
                inject_batch(
                    &app,
                    project,
                    FsEventKind::Removed,
                    &backup_dir,
                    None,
                    removed_batch,
                );
                inject_batch(
                    &app,
                    project,
                    FsEventKind::Created,
                    &moved_dir,
                    None,
                    created_batch,
                );
                inject_batch(
                    &app,
                    project,
                    FsEventKind::Created,
                    &moved_dir.join("f.txt"),
                    None,
                    created_batch,
                );
                let info = app.document(doc).expect("info");
                assert_eq!(info.path, source, "dirty={dirty} batch={created_batch}");
                assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
                assert_eq!(info.dirty, dirty);
                assert_eq!(
                    app.document_text(doc).unwrap_or_default(),
                    if dirty {
                        "USER EDITS
"
                    } else {
                        "v1
"
                    }
                );
                assert_eq!(
                    std::fs::read_to_string(moved_dir.join("f.txt")).unwrap(),
                    "v1
"
                );

                let (app, root, project) = fixture(&format!("hold-file-{dirty}-{created_batch}"));
                let d = root.join("d");
                std::fs::create_dir_all(&d).unwrap();
                let source = d.join("f.txt");
                std::fs::write(
                    &source, "v1
",
                )
                .unwrap();
                let doc = app.open_document(project, &source).expect("open");
                if dirty {
                    app.document_edited(
                        doc,
                        "USER EDITS
",
                    )
                    .unwrap();
                }
                let backup = d.join("f.txt~");
                std::fs::rename(&source, &backup).unwrap();
                inject_batch(
                    &app,
                    project,
                    FsEventKind::Renamed,
                    &backup,
                    Some(&source),
                    1,
                );
                assert_eq!(
                    app.document(doc).unwrap().conflict,
                    ConflictView::DeletedOnDisk
                );
                let other = root.join("other");
                std::fs::create_dir_all(&other).unwrap();
                let moved = other.join("f.txt");
                std::fs::rename(&backup, &moved).unwrap();
                inject_batch(
                    &app,
                    project,
                    FsEventKind::Removed,
                    &backup,
                    None,
                    removed_batch,
                );
                inject_batch(
                    &app,
                    project,
                    FsEventKind::Created,
                    &moved,
                    None,
                    created_batch,
                );
                let info = app.document(doc).expect("info");
                assert_eq!(info.path, source, "dirty={dirty} batch={created_batch}");
                assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
                assert_eq!(info.dirty, dirty);
                assert_eq!(
                    app.document_text(doc).unwrap_or_default(),
                    if dirty {
                        "USER EDITS
"
                    } else {
                        "v1
"
                    }
                );
                assert_eq!(
                    std::fs::read_to_string(&moved).unwrap(),
                    "v1
"
                );
            }

            let (app, root, project) = fixture(&format!("hold-late-{dirty}"));
            let d = root.join("d");
            std::fs::create_dir_all(&d).unwrap();
            let source = d.join("f.txt");
            std::fs::write(
                &source, "v1
",
            )
            .unwrap();
            let doc = app.open_document(project, &source).expect("open");
            if dirty {
                app.document_edited(
                    doc,
                    "USER EDITS
",
                )
                .unwrap();
            }
            let backup_dir = root.join("d~");
            std::fs::rename(&d, &backup_dir).unwrap();
            inject_batch(
                &app,
                project,
                FsEventKind::Renamed,
                &backup_dir,
                Some(&d),
                1,
            );
            let moved_dir = root.join("e");
            std::fs::rename(&backup_dir, &moved_dir).unwrap();
            let out = inject_batch(&app, project, FsEventKind::Modified, &source, None, 2);
            let info = app.document(doc).expect("info");
            assert_eq!(info.path, source, "dirty={dirty}");
            assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(info.dirty, dirty);
            assert_eq!(
                app.document_text(doc).unwrap_or_default(),
                if dirty {
                    "USER EDITS
"
                } else {
                    "v1
"
                }
            );
            assert_eq!(
                std::fs::read_to_string(moved_dir.join("f.txt")).unwrap(),
                "v1
"
            );
            if !dirty {
                assert!(
                    out.iter()
                        .any(|event| matches!(event, AppEvent::RescanNeeded { .. })),
                    "expected RescanNeeded for held late-pair candidate: {out:?}"
                );
            }
        }
    }

    #[test]
    fn w64_02_held_doc_genuine_unpaired_rename_still_follows() {
        let (app, root, project) = fixture("hold-genuine-unpaired");
        let d = root.join("d");
        std::fs::create_dir_all(&d).unwrap();
        let source = d.join("f.txt");
        std::fs::write(
            &source, "v1
",
        )
        .unwrap();
        let doc = app.open_document(project, &source).expect("open");
        let backup = d.join("f.txt~");
        std::fs::rename(&source, &backup).unwrap();
        inject_batch(
            &app,
            project,
            FsEventKind::Renamed,
            &backup,
            Some(&source),
            1,
        );
        assert_eq!(
            app.document(doc).unwrap().conflict,
            ConflictView::DeletedOnDisk
        );
        assert!(!held_is_empty(&app, doc));
        std::fs::rename(&backup, &source).unwrap();
        let moved = root.join("g/f.txt");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::rename(&source, &moved).unwrap();
        inject_batch(&app, project, FsEventKind::Removed, &source, None, 2);
        inject_batch(&app, project, FsEventKind::Created, &moved, None, 2);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, moved);
        assert_eq!(info.conflict, ConflictView::Clean);
        assert_eq!(
            app.document_text(doc).unwrap_or_default(),
            "v1
"
        );
        assert_eq!(
            std::fs::read_to_string(&moved).unwrap(),
            "v1
"
        );
        assert!(held_is_empty(&app, doc));
    }

    #[test]
    fn w64_identity_requires_evidence_and_rescans_when_absent_or_ambiguous() {
        let (app, root, project) = fixture("identity-late-content");
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        std::fs::write(
            &a, "v1
",
        )
        .unwrap();
        let doc = app.open_document(project, &a).expect("open");
        std::fs::rename(&a, &b).unwrap();
        std::fs::write(
            &b, "v2
",
        )
        .unwrap();
        let out = inject_batch(&app, project, FsEventKind::Modified, &a, None, 1);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, a);
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(
            app.document_text(doc).unwrap_or_default(),
            "v1
"
        );
        assert!(
            out.iter()
                .any(|event| matches!(event, AppEvent::RescanNeeded { .. }))
        );

        let (app, root, project) = fixture("identity-late-sibling");
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        std::fs::write(
            &a, "v1
",
        )
        .unwrap();
        let doc = app.open_document(project, &a).expect("open");
        std::fs::remove_file(&a).unwrap();
        std::fs::write(
            &b, "v1
",
        )
        .unwrap();
        let out = inject_batch(&app, project, FsEventKind::Modified, &a, None, 1);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, a);
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(
            app.document_text(doc).unwrap_or_default(),
            "v1
"
        );
        assert!(
            out.iter()
                .any(|event| matches!(event, AppEvent::RescanNeeded { .. }))
        );

        let (app, root, project) = fixture("identity-unpaired-content");
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        std::fs::write(
            &a, "v1
",
        )
        .unwrap();
        let doc = app.open_document(project, &a).expect("open");
        std::fs::rename(&a, &b).unwrap();
        std::fs::write(
            &b, "v2
",
        )
        .unwrap();
        let out = inject_batch(&app, project, FsEventKind::Removed, &a, None, 1);
        let out2 = inject_batch(&app, project, FsEventKind::Created, &b, None, 2);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, a);
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(
            app.document_text(doc).unwrap_or_default(),
            "v1
"
        );
        assert!(
            out.iter()
                .chain(out2.iter())
                .any(|event| matches!(event, AppEvent::RescanNeeded { .. }))
        );

        let (app, root, project) = fixture("identity-unpaired-dir");
        let d = root.join("d");
        std::fs::create_dir_all(&d).unwrap();
        let source = d.join("f.txt");
        std::fs::write(
            &source, "v1
",
        )
        .unwrap();
        let doc = app.open_document(project, &source).expect("open");
        let e = root.join("e");
        std::fs::rename(&d, &e).unwrap();
        std::fs::write(
            e.join("f.txt"),
            "v2
",
        )
        .unwrap();
        let _ = inject_batch(&app, project, FsEventKind::Removed, &d, None, 1);
        let out = inject_batch(&app, project, FsEventKind::Created, &e, None, 2);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, source);
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(
            app.document_text(doc).unwrap_or_default(),
            "v1
"
        );
        assert!(
            out.iter()
                .any(|event| matches!(event, AppEvent::RescanNeeded { .. }))
        );
    }
}
