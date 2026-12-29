//! Project/file/document lifecycle: open/close/delete project,
//! trust, file ops, document open/edit/save/reload.

use crate::state::{
    AppState, DocEntry, DocumentRef, EncodingInfo, ProjectState, SharedDocument, SharedSink,
};
use crate::types::{
    AppEvent, CloseReport, ConflictResolution, DirtyPolicy, DocHandle, DocumentInfo, EditOrigin,
    LargeFileMode, OpenOpts, ProjectHandle, RenameReport, SaveAllReport, SaveReport, TabState,
    TrustDecision,
};
use crate::{
    App, canon, flush_session_locked, lsp_forward_delta, persist_session_locked,
    record_recent_locked, resolve_inside,
};
use scode_doc::ShadowDoc;
use scode_index::StoragePaths as IndexStorage;
use scode_lsp::features::path_to_file_uri;
use scode_proto::{DocDelta, DocumentSource, ErrorCode, ScodeError, ScodeResult, TextEdit};
use scode_workspace::{
    BackupManager, Capabilities, ConflictView, Decoded, DocFileState, FsEventKind, Session,
    Watcher, decode, encode_checked, hash_bytes,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

pub(crate) const MAX_DOC_BYTES: usize = 512 * 1024 * 1024;

fn not_found(what: &str) -> ScodeError {
    ScodeError::new(ErrorCode::NotFound, format!("{what} not found"))
}

pub(crate) fn doc_locked(state: &mut AppState, doc: DocHandle) -> ScodeResult<&mut DocEntry> {
    crate::shared::drain_shared_doc_locked(state, doc);
    state
        .docs
        .get_mut(&doc)
        .ok_or_else(|| not_found("document"))
}

pub(crate) fn project_root(state: &AppState, p: ProjectHandle) -> ScodeResult<PathBuf> {
    state
        .projects
        .get(&p)
        .map(|proj| proj.root.clone())
        .ok_or_else(|| not_found("project"))
}

fn language_for(
    registry: &scode_syntax::Registry,
    path: &Path,
    text: &str,
) -> Option<(scode_syntax::LanguageId, String)> {
    if let Some(id) = registry.by_path(path) {
        let name = registry.name(id).map(|s| s.to_string());
        return name.map(|n| (id, n));
    }
    let first = text.lines().next().unwrap_or("");
    if let Some(id) = registry.by_first_line(first) {
        let name = registry.name(id).map(|s| s.to_string());
        return name.map(|n| (id, n));
    }
    None
}

/// Opens (or reopens) one document inside a project. Caller holds
/// the state lock. `persist=false` during session restore (the
/// caller persists once afterwards).
pub(crate) fn open_document_locked(
    state: &mut AppState,
    project: ProjectHandle,
    path: &Path,
    persist: bool,
) -> ScodeResult<DocHandle> {
    open_document_locked_opts(state, project, path, persist, &OpenOpts::default())
}

pub(crate) fn open_document_locked_opts(
    state: &mut AppState,
    project: ProjectHandle,
    path: &Path,
    persist: bool,
    opts: &OpenOpts,
) -> ScodeResult<DocHandle> {
    open_document_locked_inner(state, project, path, persist, None, opts)
}

fn large_file_policy(
    state: &AppState,
    bytes: usize,
    opts: &OpenOpts,
) -> (LargeFileMode, bool, bool, bool) {
    let config = state.settings_effective.config().document;
    let mode = if bytes > config.readonly_file_bytes {
        LargeFileMode::ReadOnly
    } else if bytes > config.large_file_bytes {
        LargeFileMode::Large
    } else {
        LargeFileMode::Normal
    };
    let syntax_enabled = mode == LargeFileMode::Normal || opts.allow_large_file;
    let lsp_enabled =
        mode == LargeFileMode::Normal || (mode == LargeFileMode::Large && opts.allow_large_file);
    let size_read_only = mode == LargeFileMode::ReadOnly && !opts.force_writable;
    (mode, syntax_enabled, lsp_enabled, size_read_only)
}

/// `open_document_locked` with optionally prefetched bytes
/// (W16-M2: reload builds its replacement from the bytes it
/// already read, so a second-read failure cannot lose the
/// buffer after the old entry was closed).
/// Decodes `bytes` for an entry on reload: with the encoding the
/// user chose explicitly (`EncodingInfo::explicit`), else detection.
pub(crate) fn decode_for_entry(encoding: &EncodingInfo, bytes: &[u8]) -> ScodeResult<Decoded> {
    if encoding.explicit && encoding.encoding != scode_workspace::Encoding::Guessed {
        let (text, bom, eol, dominant_eol) =
            crate::gaps::decode_as_encoding(bytes, encoding.encoding)?;
        return Ok(Decoded {
            text,
            encoding: encoding.encoding,
            lossy: false,
            bom,
            eol,
            dominant_eol,
            guessed_label: None,
        });
    }
    Ok(decode(bytes))
}

/// The one open gate every path into an editor buffer goes through
/// (open, reload, reopen, automatic reload): the router must classify
/// `path` as text and the content must not be binary, unless
/// `allow_binary` was consented. A missing file is left to the read.
pub(crate) fn open_gate(path: &Path, bytes: &[u8], allow_binary: bool) -> ScodeResult<()> {
    classify_gate(path, allow_binary)?;
    binary_gate(path, bytes, allow_binary)
}

/// The header half of [`open_gate`]: runs before any body byte is
/// read, so a refused file costs its first 64 KiB and nothing else.
pub(crate) fn classify_gate(path: &Path, allow_binary: bool) -> ScodeResult<()> {
    match crate::classify::classify_path(path) {
        Ok(resource)
            if !matches!(
                resource.kind,
                crate::classify::ResourceKind::TextSource { .. }
            ) && !allow_binary =>
        {
            return Err(crate::classify::refusal(path, &resource.kind));
        }
        Ok(_) => {}
        Err(e) if e.code == ErrorCode::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(())
}

fn binary_gate(path: &Path, bytes: &[u8], allow_binary: bool) -> ScodeResult<()> {
    if !allow_binary && crate::gaps::is_binary_bytes(bytes) {
        return Err(ScodeError::new(
            ErrorCode::Unsupported,
            format!("{} is a binary file", path.display()),
        ));
    }
    Ok(())
}

fn open_document_locked_inner(
    state: &mut AppState,
    project: ProjectHandle,
    path: &Path,
    persist: bool,
    prefetched: Option<Vec<u8>>,
    opts: &OpenOpts,
) -> ScodeResult<DocHandle> {
    open_document_locked_mode(state, project, path, persist, prefetched, opts, false)
}

/// [`open_document_locked_inner`] with `reopen = true` building a
/// second entry for a path that may already be open (reload): the
/// caller closes the old entry only once the new one exists.
fn open_document_locked_mode(
    state: &mut AppState,
    project: ProjectHandle,
    path: &Path,
    persist: bool,
    prefetched: Option<Vec<u8>>,
    opts: &OpenOpts,
    reopen: bool,
) -> ScodeResult<DocHandle> {
    let root = project_root(state, project)?;
    let resolved = resolve_inside(&root, path)?;
    if !reopen && let Some(existing) = crate::poll::document_at(state, project, &resolved, None) {
        return Ok(existing);
    }
    classify_gate(&resolved, opts.allow_binary)?;
    let raw = match prefetched {
        Some(bytes) => bytes,
        None => state.fs.read(&resolved, MAX_DOC_BYTES)?.as_slice().to_vec(),
    };
    binary_gate(&resolved, &raw, opts.allow_binary)?;
    let doc_config = state.settings_effective.config().document;
    let (large_file_mode, syntax_enabled, lsp_enabled, size_read_only) =
        large_file_policy(state, raw.len(), opts);
    let decoded = decode(&raw);
    let binary = crate::gaps::is_binary_bytes(&raw);
    let (text, encoding) = if binary {
        (
            String::from_utf8_lossy(&raw).into_owned(),
            EncodingInfo {
                encoding: scode_workspace::Encoding::Utf8,
                explicit: false,
                bom: false,
                lossy: std::str::from_utf8(&raw).is_err(),
                eol: decoded.eol,
                dominant_eol: decoded.dominant_eol,
                guessed_label: None,
            },
        )
    } else {
        (decoded.text.clone(), EncodingInfo::from_decoded(&decoded))
    };
    let meta = state.fs.metadata(&resolved).ok();
    let mtime = meta.and_then(|m| m.modified);
    let path_is_symlink = meta.is_some_and(|m| m.is_symlink);
    let lang_found = language_for(&state.registry, &resolved, &text);
    let language_name = lang_found.as_ref().map(|(_, n)| n.clone());
    let syntax_language_id = lang_found.as_ref().map(|(id, _)| *id);
    let syntax = match lang_found {
        Some((id, _)) if syntax_enabled => {
            scode_syntax::Document::open(&state.registry, id, &text).ok()
        }
        _ => None,
    };
    let doc_id_num = state.next_doc_id;
    state.next_doc_id = state.next_doc_id.saturating_add(1);
    let doc_id = scode_proto::DocId::new(doc_id_num);
    let handle = DocHandle::new(state.next_doc_handle);
    state.next_doc_handle = state.next_doc_handle.saturating_add(1);
    let open_seq = state.next_open_seq;
    state.next_open_seq = state.next_open_seq.saturating_add(1);
    let shadow = ShadowDoc::with_config(doc_id, &text, doc_config)
        .unwrap_or_else(|_| ShadowDoc::new(doc_id, &text));
    let mut file_state = DocFileState::from_disk_with_edges(
        resolved.clone(),
        hash_bytes(&raw),
        scode_workspace::edge_hashes(&raw),
        mtime,
    );
    file_state.disk_len = Some(u64::try_from(raw.len()).unwrap_or(u64::MAX));
    let entry = DocEntry {
        handle,
        doc_id,
        project,
        path: resolved.clone(),
        path_is_symlink,
        doc: DocumentRef::Headless(Box::new(shadow)),
        file_state,
        encoding,
        language_name: language_name.clone(),
        syntax,
        syntax_language_id,
        syntax_stale: false,
        folds_cache: None,
        open_seq,
        last_diagnostics: Vec::new(),
        last_diagnostics_generation: 0,
        last_code_actions: Vec::new(),
        last_code_actions_rev: None,
        last_code_actions_consumed: Vec::new(),
        last_code_actions_path: None,
        binary,
        tab_state: TabState::default(),
        backup: None,
        move_prompt: crate::state::MovePrompt::None,
        detached_origin: None,
        read_only: state.readonly_paths.contains(&resolved),
        large_file_mode,
        large_file_features: opts.allow_large_file,
        force_writable: opts.force_writable,
        size_read_only,
    };
    state.docs.insert(handle, entry);
    if large_file_mode != LargeFileMode::Normal {
        state.events.push_back(AppEvent::LargeFileMode {
            doc: handle,
            mode: large_file_mode,
            syntax_disabled: !syntax_enabled,
            lsp_disabled: !lsp_enabled,
        });
    }
    if lsp_enabled && let Some(lang) = &language_name {
        // W16-H1: live-trust gate (revoke may have landed while
        // this project's client was being attached).
        let client = state.live_client(project);
        if let Some(client) = client {
            let uri = path_to_file_uri(&resolved);
            let _ = client.open_document(doc_id, &uri, lang, &text);
        }
    }
    if let Some(proj) = state.projects.get(&project)
        && let Some(index) = &proj.index
    {
        index.record_open(&resolved);
    }
    if persist {
        persist_session_locked(state, project);
    }
    Ok(handle)
}

fn open_document_shared_locked(
    state: &mut AppState,
    project: ProjectHandle,
    path: &Path,
    opts: &OpenOpts,
    source: Arc<dyn DocumentSource>,
    sink: SharedSink,
) -> ScodeResult<DocHandle> {
    let root = project_root(state, project)?;
    let resolved = resolve_inside(&root, path)?;
    if let Some(existing_handle) = crate::poll::document_at(state, project, &resolved, None) {
        let initial = source.snapshot();
        let entry = state
            .docs
            .get_mut(&existing_handle)
            .expect("existing doc present");
        match &entry.doc {
            DocumentRef::Shared(shared) => {
                if shared.source.id() == source.id() {
                    return Ok(existing_handle);
                }
                return Err(ScodeError::new(
                    ErrorCode::Conflict,
                    format!(
                        "{} is already shared with a different editor document",
                        resolved.display()
                    ),
                ));
            }
            DocumentRef::Headless(_) => {
                if initial.text() != entry.doc.text() {
                    return Err(ScodeError::new(
                        ErrorCode::Conflict,
                        format!(
                            "{} open document text does not match the editor snapshot",
                            resolved.display()
                        ),
                    ));
                }
                if entry.doc.is_dirty() && !source.is_dirty() {
                    return Err(ScodeError::new(
                        ErrorCode::Conflict,
                        format!(
                            "{} open document has unsaved changes the editor does not own",
                            resolved.display()
                        ),
                    ));
                }
                entry.doc =
                    DocumentRef::Shared(Box::new(SharedDocument::new(source, sink, initial)));
                return Ok(existing_handle);
            }
        }
    }
    let initial = source.snapshot();
    let text = initial.text().to_string();
    let (raw, existed) = match state.fs.read(&resolved, MAX_DOC_BYTES) {
        Ok(bytes) => (bytes.as_slice().to_vec(), true),
        Err(e) if e.code == ErrorCode::NotFound => (text.as_bytes().to_vec(), false),
        Err(e) => return Err(e),
    };
    if existed {
        open_gate(&resolved, &raw, opts.allow_binary)?;
    }
    let (large_file_mode, syntax_enabled, lsp_enabled, size_read_only) =
        large_file_policy(state, raw.len(), opts);
    let decoded = decode(&raw);
    let binary = crate::gaps::is_binary_bytes(&raw);
    let encoding = if existed {
        if binary {
            EncodingInfo {
                encoding: scode_workspace::Encoding::Utf8,
                explicit: false,
                bom: false,
                lossy: std::str::from_utf8(&raw).is_err(),
                eol: decoded.eol,
                dominant_eol: decoded.dominant_eol,
                guessed_label: None,
            }
        } else {
            EncodingInfo::from_decoded(&decoded)
        }
    } else {
        EncodingInfo {
            encoding: scode_workspace::Encoding::Utf8,
            explicit: false,
            bom: false,
            lossy: false,
            eol: decoded.eol,
            dominant_eol: decoded.dominant_eol,
            guessed_label: None,
        }
    };
    let meta = if existed {
        state.fs.metadata(&resolved).ok()
    } else {
        None
    };
    let mtime = meta.and_then(|m| m.modified);
    let lang_found = language_for(&state.registry, &resolved, &text);
    let language_name = lang_found.as_ref().map(|(_, n)| n.clone());
    let syntax_language_id = lang_found.as_ref().map(|(id, _)| *id);
    let syntax = match lang_found {
        Some((id, _)) if syntax_enabled => {
            scode_syntax::Document::open(&state.registry, id, &text).ok()
        }
        _ => None,
    };
    let adopted = u32::try_from(source.id())
        .ok()
        .filter(|id| state.docs.values().all(|d| d.doc_id.as_u32() != *id));
    let doc_id = match adopted {
        Some(id) => {
            if state.next_doc_id <= id {
                state.next_doc_id = id.saturating_add(1);
            }
            scode_proto::DocId::new(id)
        }
        None => {
            let assigned = scode_proto::DocId::new(state.next_doc_id);
            state.next_doc_id = state.next_doc_id.saturating_add(1);
            assigned
        }
    };
    let handle = DocHandle::new(state.next_doc_handle);
    state.next_doc_handle = state.next_doc_handle.saturating_add(1);
    let open_seq = state.next_open_seq;
    state.next_open_seq = state.next_open_seq.saturating_add(1);
    let disk_hash = hash_bytes(&raw);
    let mut file_state = if existed {
        DocFileState::from_disk_with_edges(
            resolved.clone(),
            disk_hash,
            scode_workspace::edge_hashes(&raw),
            mtime,
        )
    } else {
        DocFileState::never_existed(resolved.clone())
    };
    if existed {
        file_state.disk_len = Some(u64::try_from(raw.len()).unwrap_or(u64::MAX));
    }
    let disk_differs = existed && {
        let disk_text = if binary {
            String::from_utf8_lossy(&raw).into_owned()
        } else {
            decoded.text.clone()
        };
        crate::gaps::normalize_eol_text(&disk_text) != crate::gaps::normalize_eol_text(&text)
    };
    let shared = SharedDocument::new(source, sink, initial);
    let mut entry = DocEntry {
        handle,
        doc_id,
        project,
        path: resolved.clone(),
        path_is_symlink: meta.is_some_and(|m| m.is_symlink),
        doc: DocumentRef::Shared(Box::new(shared)),
        file_state,
        encoding,
        language_name: language_name.clone(),
        syntax,
        syntax_language_id,
        syntax_stale: false,
        folds_cache: None,
        open_seq,
        last_diagnostics: Vec::new(),
        last_diagnostics_generation: 0,
        last_code_actions: Vec::new(),
        last_code_actions_rev: None,
        last_code_actions_consumed: Vec::new(),
        last_code_actions_path: None,
        binary,
        tab_state: TabState::default(),
        backup: None,
        move_prompt: crate::state::MovePrompt::None,
        detached_origin: None,
        read_only: state.readonly_paths.contains(&resolved),
        large_file_mode,
        large_file_features: opts.allow_large_file,
        force_writable: opts.force_writable,
        size_read_only,
    };
    if disk_differs {
        crate::state::external_write_without_reload(
            &mut entry,
            disk_hash,
            Some(u64::try_from(raw.len()).unwrap_or(u64::MAX)),
            scode_workspace::edge_hashes(&raw),
            mtime,
        );
    }
    state.docs.insert(handle, entry);
    if disk_differs {
        state.events.push_back(AppEvent::Conflict {
            doc: handle,
            view: ConflictView::ChangedOnDisk,
        });
    }
    if large_file_mode != LargeFileMode::Normal {
        state.events.push_back(AppEvent::LargeFileMode {
            doc: handle,
            mode: large_file_mode,
            syntax_disabled: !syntax_enabled,
            lsp_disabled: !lsp_enabled,
        });
    }
    if lsp_enabled && let Some(lang) = &language_name {
        let client = state.live_client(project);
        if let Some(client) = client {
            let uri = path_to_file_uri(&resolved);
            let _ = client.open_document(doc_id, &uri, lang, &text);
        }
    }
    if let Some(proj) = state.projects.get(&project)
        && let Some(index) = &proj.index
    {
        index.record_open(&resolved);
    }
    persist_session_locked(state, project);
    Ok(handle)
}

pub(crate) fn close_document_locked(
    state: &mut AppState,
    doc: DocHandle,
    persist_after: bool,
) -> ScodeResult<PathBuf> {
    let entry = state
        .docs
        .remove(&doc)
        .ok_or_else(|| not_found("document"))?;
    if let Some(client) = state.live_client(entry.project) {
        let _ = client.close_document(entry.doc_id);
    }
    let project = entry.project;
    let path = entry.path.clone();
    crate::state::refresh_readonly_path(state, &path);
    if persist_after {
        persist_session_locked(state, project);
    }
    Ok(path)
}

/// Saves one document (090 section 6 flow). Caller holds the lock.
/// `allow_lossy` is the explicit U+FFFD consent for lossy
/// documents (W15 M5); every non-consent call site passes false.
pub(crate) fn save_locked(
    state: &mut AppState,
    doc: DocHandle,
    allow_lossy: bool,
) -> ScodeResult<SaveReport> {
    crate::shared::drain_shared_doc_locked(state, doc);
    let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
    if !entry.doc.is_shared() && entry.doc.pending() {
        return Err(ScodeError::conflict(
            "editor value is ahead of the mirror (pending); drain via document_edited before saving",
        ));
    }
    if entry.is_read_only() {
        return Err(ScodeError::new(
            ErrorCode::Permission,
            format!("{} is read-only", entry.reported_path().display()),
        ));
    }
    if entry.is_detached() {
        let origin = entry.detached_origin.clone().unwrap_or_default();
        return Err(ScodeError::conflict(format!(
            "{} was taken by another document; save the detached document under a new path",
            origin.display()
        )));
    }
    let path = entry.path.clone();
    let opened_symlink = entry.path_is_symlink;
    let snapshot = entry.doc.snapshot();
    let shared_was_pending = entry.doc.is_shared() && entry.doc.pending();
    let text = snapshot.text().to_string();
    let rev = snapshot.revision();
    let is_dirty = entry.doc.is_dirty();
    // Every save, dirty or not: the bytes on disk must still be the
    // ones this document was last synced with (the watcher can miss
    // a change), and the path must not have become a symlink after
    // open (the write would follow it somewhere else).
    let now_symlink = state
        .fs
        .metadata(&path)
        .map(|meta| meta.is_symlink)
        .unwrap_or(false);
    if now_symlink != opened_symlink {
        return Err(ScodeError::conflict(format!(
            "save {}: the path {} a symbolic link since the document was opened; \
             reopen it to save through the link",
            path.display(),
            if now_symlink {
                "became"
            } else {
                "stopped being"
            }
        )));
    }
    let original: Option<scode_workspace::FileBytes> = {
        let entry = state
            .docs
            .get_mut(&doc)
            .ok_or_else(|| not_found("document"))?;
        entry.file_state.verify_disk(state.fs.as_ref())?
    };
    let now_secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if is_dirty && let Some(bytes) = &original {
        let backups = BackupManager::new(state.paths.backups_dir());
        backups.backup_before_first_write(&path, bytes.as_slice(), now_secs)?;
    }
    let template = {
        let e = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        e.encoding.decoded_with(text)
    };
    let save_eol = {
        let e = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        e.encoding.save_eol()
    };
    let encoded: Decoded = template;
    let bytes = encode_checked(&encoded, save_eol, allow_lossy)?;
    let (report, marked, overwrote, consented, doc_id, project) = {
        let entry = state
            .docs
            .get_mut(&doc)
            .ok_or_else(|| not_found("document"))?;
        let report =
            entry
                .file_state
                .save_verified(state.fs.as_ref(), &bytes, original.as_ref())?;
        entry.move_prompt = crate::state::MovePrompt::None;
        let marked = entry.doc.mark_saved_current(rev);
        if allow_lossy {
            // The consented U+FFFD bytes are now validly encoded
            // on disk; later saves need no renewed consent (W15 M5).
            entry.encoding.lossy = false;
        }
        (
            report,
            marked,
            entry.file_state.last_overwrote,
            entry.file_state.last_consented,
            entry.doc_id,
            entry.project,
        )
    };
    if shared_was_pending && !marked {
        crate::shared::drain_shared_doc_locked(state, doc);
    }
    if is_dirty {
        let backups = BackupManager::new(state.paths.backups_dir());
        let _ = backups.mark_saved(&path, now_secs);
    }
    if let Some(client) = state.live_client(project) {
        let _ = client.save_document(doc_id);
    }
    if let Some(proj) = state.projects.get(&project)
        && let Some(index) = &proj.index
    {
        index.record_open(&path);
    }
    Ok(SaveReport {
        path,
        bytes_written: report.bytes_written,
        hash: report.hash,
        revision: rev,
        overwrote_external: overwrote,
        consented,
    })
}

/// Applies programmatic edits to the mirror (caller holds lock).
/// Returns the edits actually applied (ascending, UTF-16).
pub(crate) fn apply_edits_locked(
    state: &mut AppState,
    doc: DocHandle,
    edits: &[TextEdit],
    origin: EditOrigin,
) -> ScodeResult<Vec<TextEdit>> {
    crate::shared::drain_shared_doc_locked(state, doc);
    if state
        .docs
        .get(&doc)
        .is_some_and(|entry| entry.doc.is_shared())
    {
        return crate::shared::apply_edits_shared_locked(state, doc, edits, origin);
    }
    let entry = doc_locked(state, doc)?;
    // W14 task 3: byte edits for the syntax tree are derived
    // from the pre-edit mirror text (apply_local validates the
    // same UTF-16 edits against it).
    let pre_text = if entry.syntax.is_some() {
        entry.doc.text()
    } else {
        String::new()
    };
    let delta = match &mut entry.doc {
        DocumentRef::Headless(shadow) => shadow.apply_local(edits)?,
        DocumentRef::Shared(_) => {
            return Err(ScodeError::conflict(
                "document is editor-shared; edits arrive as batches",
            ));
        }
    };
    let applied: Vec<TextEdit> = delta.edits_slice().to_vec();
    if delta.to != delta.from {
        entry.file_state.type_edit();
        if entry.syntax.is_some()
            && let Ok(ies) = crate::features::input_edits_for_delta(&pre_text, delta.edits_slice())
            && let Some(syntax) = &mut entry.syntax
        {
            syntax.edited(&ies);
        }
        entry.syntax_stale = true;
    }
    let entry_ref = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
    lsp_forward_delta(state, entry_ref, &delta);
    Ok(applied)
}

fn is_dirty_entry(entry: &DocEntry) -> bool {
    entry.is_dirty()
}

fn retry_still_dirty_for_close_locked(
    state: &mut AppState,
    doc: DocHandle,
    action: &str,
) -> ScodeResult<()> {
    save_locked(state, doc, false)?;
    let path = state
        .docs
        .get(&doc)
        .map(DocEntry::reported_path)
        .unwrap_or_default();
    let still_dirty = state.docs.get(&doc).is_some_and(is_dirty_entry);
    let reason = if still_dirty {
        "document is still dirty after saving"
    } else {
        "document changed while saving"
    };
    Err(ScodeError::conflict(format!(
        "{action} {}: {reason}",
        path.display()
    )))
}

fn document_info(e: &DocEntry) -> DocumentInfo {
    DocumentInfo {
        handle: e.handle,
        doc_id: e.doc_id,
        project: e.project,
        path: e.path.clone(),
        revision: e.doc.revision(),
        dirty: e.is_dirty(),
        language: e.language_name.clone(),
        encoding: e.encoding.encoding,
        eol: e.encoding.dominant_eol,
        lossy: e.encoding.lossy,
        bom: e.encoding.bom,
        consented: e.file_state.consented,
        len_bytes: e.doc.len_bytes(),
        len_utf16: e.doc.len_utf16(),
        conflict: e.file_state.conflict(),
        binary: e.binary,
        tab_state: e.tab_state.clone(),
        read_only: e.is_read_only(),
        large_file_mode: e.large_file_mode,
        move_candidates: match &e.move_prompt {
            crate::state::MovePrompt::Offered(candidates) => candidates.clone(),
            _ => Vec::new(),
        },
        detached_origin: e.detached_origin.clone(),
    }
}

fn document_at_or_under(
    state: &AppState,
    project: ProjectHandle,
    target: &Path,
) -> Option<PathBuf> {
    state
        .docs
        .values()
        .find(|entry| entry.project == project && entry.path.starts_with(target))
        .map(|entry| entry.path.clone())
}

fn open_document_refusal(blocking: &Path) -> ScodeError {
    ScodeError::conflict(format!(
        "{} is open in this project; close it before renaming onto it",
        blocking.display()
    ))
}

fn rollback_will_rename(
    state: &mut AppState,
    snapshot: Option<&crate::features::PlanSnapshot>,
    report: &RenameReport,
) {
    if let Some(snapshot) = snapshot {
        crate::features::rollback_plan_locked(state, snapshot, report, EditOrigin::Rename);
    }
}

impl App {
    /// Opens a project: trust check, index, watcher, lazy LSP,
    /// session restore. Emits `SessionRestored` now and
    /// `IndexReady` (partial, then complete) via `poll_events`.
    /// The ignore-engine index is published immediately so
    /// first rows arrive before the best engine finishes
    /// opening; swapping to that engine is atomic for readers
    /// under the state lock and does not re-emit `IndexReady`,
    /// so an `IndexReady` pair may carry the ignore engine
    /// even though later queries run on the swapped engine.
    /// Opening an already-open root is `E_CONFLICT`.
    pub fn open_project(&self, root: &Path, trust: TrustDecision) -> ScodeResult<ProjectHandle> {
        if !root.is_dir() {
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("project root {} is not a directory", root.display()),
            ));
        }
        let root_c = canon(root);
        let (handle, root_for_session, index_storage, recipes) = {
            let mut state = self.state.lock();
            if state
                .projects
                .values()
                .any(|p| p.root == root_c && !p.detached)
            {
                return Err(ScodeError::conflict(format!(
                    "project {} is already open",
                    root.display()
                )));
            }
            let trusted = match trust {
                TrustDecision::Trusted => {
                    state.trust.trust(&root_c);
                    let path = state.paths.trust_file();
                    let _ = state.fs.create_dir_all(state.paths.root());
                    let _ = state.trust.save(state.fs.as_ref(), &path);
                    true
                }
                TrustDecision::Untrusted => {
                    state.trust.revoke(&root_c);
                    let path = state.paths.trust_file();
                    let _ = state.fs.create_dir_all(state.paths.root());
                    let _ = state.trust.save(state.fs.as_ref(), &path);
                    false
                }
                TrustDecision::UseStored => state.trust.is_trusted(&root_c),
            };
            let handle = ProjectHandle::new(state.next_project);
            state.next_project = state.next_project.saturating_add(1);
            // W15 M6: insert a placeholder WITHOUT the index.
            // Pre-fix `open_best` + `index.watch()` (measured
            // 0.84-0.95s at 100k: the watcher-ready wait lags
            // scan completion) ran under this lock, so polls
            // stalled and the first IndexReady was already
            // complete — first-rows <100ms unobservable. The
            // installer thread below opens the index + watches
            // off-lock and fills these fields in.
            let hash = scode_workspace::storage::workspace_hash(&root_c);
            let index_storage = IndexStorage::new(state.paths.root().join("index").join(&hash));
            let placeholder_layers = scode_workspace::SettingsLayers::new();
            let placeholder_effective = placeholder_layers.merge();
            let proj = ProjectState {
                handle,
                root: root_c.clone(),
                trusted,
                index: None,
                engine: scode_index::EngineId::Ignore,
                watcher: None,
                index_watch: None,
                client: None,
                recipes: crate::intel::combined_base_recipes(&state),
                settings_layers: placeholder_layers,
                settings_effective: placeholder_effective,
                lsp_consents: Vec::new(),
                needs_restart: false,
                index_partial_emitted: false,
                index_complete_emitted: false,
                index_is_placeholder: false,
                #[cfg(test)]
                installer_done: false,
                last_status: None,
                pending_fs_events: std::collections::VecDeque::new(),
                fs_batch: None,
                session_last_write: None,
                session_dirty: false,
                window_layout: state
                    .ext_projects
                    .get(&root_c)
                    .and_then(|ext| ext.window_layout.clone()),
                detached: false,
                detached_file: None,
                move_scan_revision: None,
                move_scan_at: None,
                move_scans: 0,
            };
            state.projects.insert(handle, proj);
            state.active_project = Some(handle);
            crate::intel::rescan_user_recipes_locked(&mut state);
            crate::intel::reload_settings_locked(&mut state, false);
            let recipes = state
                .projects
                .get(&handle)
                .map(|p| p.recipes.clone())
                .unwrap_or_else(scode_lsp::router::Recipes::empty);
            (handle, root_c, index_storage, recipes)
        };
        crate::intel::start_project_settings_watcher(self, handle, root_for_session.clone());
        // Background installer: index open + index/workspace
        // watchers, entirely off the app lock (W15 M6/L7).
        // Failures queue `RescanNeeded` instead of the pre-fix
        // silent `.ok()` drops.
        {
            let (handle, root_c2, index_storage) =
                (handle, root_for_session.clone(), index_storage);
            let state_arc = self.state.clone();
            let hub = self.hub.clone();
            scode_proto::thread_names::spawn_named("scode-app-inst", move || {
                let _ = index_storage.ensure();
                let placeholder: Option<Arc<dyn scode_index::FileIndex>> =
                    scode_index::IgnoreIndex::open(&root_c2)
                        .ok()
                        .map(|idx| Arc::new(idx) as Arc<dyn scode_index::FileIndex>);
                if let Some(ph) = &placeholder {
                    let mut st = state_arc.lock();
                    if let Some(proj) = st.projects.get_mut(&handle)
                        && proj.index.is_none()
                    {
                        proj.index = Some(ph.clone());
                        proj.engine = scode_index::EngineId::Ignore;
                        proj.index_is_placeholder = true;
                    }
                    hub.notify_poll();
                }
                // W18-M2: start creating the workspace watcher
                // FIRST, on its own thread, before the scan.
                // Its debouncer queues events on an unbounded
                // channel while `open_best` + `index.watch()`
                // lag, so a rename landing at IndexReady-
                // complete is buffered and re-paths the doc on
                // install — pre-fix the watcher was created
                // after publish, and the Modified-only
                // reconcile missed renames for good (reviewer
                // probe: missed 5/5 at 12k). The registration
                // runs parallel to the scan (a sequential
                // create-before-publish cost ~400ms at 100k,
                // blowing the first-rows budget); the join
                // below happens after publish.
                let root_watch = root_c2.clone();
                let watcher_thread =
                    scode_proto::thread_names::spawn_named("scode-app-watch", move || {
                        Watcher::new(&root_watch, &[])
                    })
                    .expect("spawn project watcher-create thread");
                let opened = scode_index::open_best(&root_c2, &index_storage);
                match opened {
                    Ok((boxed, engine)) => {
                        let index: Arc<dyn scode_index::FileIndex> = Arc::from(boxed);
                        // Publish the index FIRST (off-lock
                        // work above aside, this lock hold is
                        // O(1)) so `poll_events` can emit
                        // partial IndexReady rows while the
                        // slow watcher-ready wait below runs.
                        // Publishing only after `index.watch()`
                        // would delay first rows by ~1s at 100k
                        // (watcher-ready lags scan completion).
                        {
                            let mut st = state_arc.lock();
                            if let Some(proj) = st.projects.get_mut(&handle) {
                                let is_placeholder = placeholder.as_ref().is_some_and(|ph| {
                                    proj.index.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, ph))
                                });
                                if proj.index.is_none() || is_placeholder {
                                    proj.index = Some(index.clone());
                                    proj.engine = engine;
                                    proj.index_is_placeholder = false;
                                }
                            }
                        }
                        drop(placeholder);
                        hub.notify_poll();
                        let index_watch = index.watch();
                        // W18-M2: join the parallel watcher
                        // creation now (after publish); events
                        // buffered during registration drain
                        // below, before the Modified replay.
                        let watcher = watcher_thread.join().unwrap_or_else(|_| {
                            Err(scode_proto::ScodeError::new(
                                scode_proto::ErrorCode::Io,
                                "watcher creation thread panicked",
                            ))
                        });
                        let failed = index_watch.is_err() || watcher.is_err();
                        let mut st = state_arc.lock();
                        let doc_paths: Vec<PathBuf> = st
                            .docs
                            .values()
                            .filter(|d| d.project == handle)
                            .map(|d| d.path.clone())
                            .collect();
                        if let Some(proj) = st.projects.get_mut(&handle) {
                            if proj.index_watch.is_none() {
                                proj.index_watch = index_watch.ok();
                            }
                            if proj.watcher.is_none() {
                                proj.watcher = watcher.ok();
                            }
                        }
                        if failed {
                            st.events.push_back(crate::types::AppEvent::RescanNeeded {
                                project: handle,
                                root: root_c2.clone(),
                            });
                        }
                        if let Some(idx) = st.projects.get(&handle).and_then(|p| p.index.clone()) {
                            for path in &doc_paths {
                                idx.record_open(path);
                            }
                        }
                        // W18-M2 (ordering): drain the events
                        // the early watcher buffered during the
                        // scan BEFORE the Modified replay below,
                        // so window renames re-path first and the
                        // replay then reads CURRENT paths.
                        // Replay-first would mark a renamed file
                        // DeletedOnDisk from its stale snapshot
                        // path, and that banner stuck even after
                        // the buffered rename re-pathed the doc.
                        let mut buffered: Vec<scode_workspace::FsEvent> = Vec::new();
                        let mut buffered_rescan = false;
                        {
                            let mut drained: Vec<Vec<scode_workspace::FsEvent>> = Vec::new();
                            let installed = st
                                .projects
                                .get_mut(&handle)
                                .and_then(|p| p.watcher.as_mut());
                            if let Some(w) = installed {
                                for _ in 0..64 {
                                    match w.poll() {
                                        Ok(Some(scode_workspace::WatchEvent::Batch(events))) => {
                                            drained.push(events);
                                        }
                                        Ok(Some(scode_workspace::WatchEvent::RescanNeeded)) => {
                                            buffered_rescan = true;
                                        }
                                        _ => break,
                                    }
                                }
                            }
                            for events in drained {
                                buffered.extend(events);
                            }
                        }
                        // W16-L3: reconcile open docs against disk
                        // now that the watcher is installed. Writes
                        // between index publish (IndexReady may
                        // already have fired) and watcher install
                        // were permanently missed pre-fix (probe
                        // P11: write at complete+0ms lost 10/10);
                        // replaying each open path through the same
                        // Modified handling as a watcher event
                        // resyncs clean docs and surfaces conflicts
                        // for dirty ones. Writes after Watcher::new
                        // are captured by the watcher itself.
                        // W18-M2: renames in this window are now
                        // buffered by the early watcher (above) and
                        // drained just above; this replay stays as
                        // belt-and-braces for writes in the
                        // spawn-to-watch gap.
                        let mut reconcile_events: Vec<crate::types::AppEvent> = Vec::new();
                        crate::poll::process_fs_batch(
                            &mut st,
                            handle,
                            &buffered,
                            &mut reconcile_events,
                        );
                        crate::poll::surface_missing_docs(&mut st, handle, &mut reconcile_events);
                        if buffered_rescan {
                            reconcile_events.push(crate::types::AppEvent::RescanNeeded {
                                project: handle,
                                root: root_c2.clone(),
                            });
                        }
                        let replay: Vec<scode_workspace::FsEvent> = st
                            .docs
                            .values()
                            .filter(|d| d.project == handle)
                            .map(|d| scode_workspace::FsEvent {
                                kind: FsEventKind::Modified,
                                path: d.path.clone(),
                                old_path: None,
                                cookie: None,
                            })
                            .collect();
                        crate::poll::process_fs_batch(
                            &mut st,
                            handle,
                            &replay,
                            &mut reconcile_events,
                        );
                        st.events.extend(reconcile_events);
                        hub.notify_poll();
                    }
                    Err(_) => {
                        // why: the placeholder stays installed in the project so quick-open and search keep working when the best engine fails to open.
                        drop(placeholder);
                        let watcher = watcher_thread.join().unwrap_or_else(|_| {
                            Err(scode_proto::ScodeError::new(
                                scode_proto::ErrorCode::Io,
                                "watcher creation thread panicked",
                            ))
                        });
                        let mut st = state_arc.lock();
                        if let Some(proj) = st.projects.get_mut(&handle) {
                            proj.index_is_placeholder = false;
                            if proj.watcher.is_none() {
                                proj.watcher = watcher.ok();
                            }
                        }
                        st.events.push_back(crate::types::AppEvent::RescanNeeded {
                            project: handle,
                            root: root_c2.clone(),
                        });
                        hub.notify_poll();
                    }
                }
                #[cfg(test)]
                {
                    let mut st = state_arc.lock();
                    if let Some(proj) = st.projects.get_mut(&handle) {
                        proj.installer_done = true;
                    }
                }
            })
            .expect("spawn project installer thread");
        }
        // Client creation outside the first lock (Client::start
        // only reads config; still, keep the critical section
        // small) then attach + open docs under the lock.
        let is_trusted = {
            let st = self.state.lock();
            st.project_live_trusted(handle)
        };
        let lsp_enabled = self.state.lock().settings.lsp_enabled;
        let client = if is_trusted && lsp_enabled {
            self.make_client(&root_for_session, &recipes).ok()
        } else {
            None
        };
        if let Some(client) = &client {
            // W16-H1 attach race (probe: 8/40 trials sent
            // didOpen/didChange after revoke): recheck live
            // trust under the lock at attach time; a client
            // built while a revocation landed in between must
            // be shut down, never attached.
            let attached = {
                let mut state = self.state.lock();
                let live = state.project_live_trusted(handle);
                match state.projects.get_mut(&handle) {
                    Some(proj) if live && proj.client.is_none() => {
                        proj.client = Some(client.clone());
                        proj.trusted = true;
                        true
                    }
                    Some(proj) => {
                        proj.trusted = live;
                        false
                    }
                    None => false,
                }
            };
            if !attached {
                self.shutdown_client_blocking(client);
            }
        }
        // Session restore: load, reopen the tabs that still exist and still classify as text
        // (the router refuses a tab that became a binary, image, PDF or archive since).
        let recovered: bool;
        let mut tabs: Vec<PathBuf> = Vec::new();
        let mut tab_states: Vec<TabState> = Vec::new();
        let mut notice: Option<String> = None;
        {
            let mut state = self.state.lock();
            if state.projects.get(&handle).is_some_and(|p| p.session_dirty) {
                flush_session_locked(&mut state, handle);
            }
            let session_path = state.paths.session_file(&root_for_session);
            match Session::load(state.fs.as_ref(), &session_path) {
                Ok(loaded) => {
                    notice = loaded.notice.clone();
                    recovered = loaded.notice.is_none();
                    for tab in &loaded.session.window.open_tabs {
                        if let Ok(h) = open_document_locked_opts(
                            &mut state,
                            handle,
                            &tab.path,
                            false,
                            &OpenOpts::default(),
                        ) {
                            let mut restored = state
                                .ext_projects
                                .get(&root_for_session)
                                .and_then(|ext| {
                                    ext.tabs
                                        .iter()
                                        .find(|(path, _)| canon(path) == canon(&tab.path))
                                        .map(|(_, tab_state)| tab_state.clone())
                                })
                                .unwrap_or_else(|| TabState {
                                    cursor: (tab.cursor_line > 0 || tab.cursor_col > 0).then(
                                        || {
                                            scode_proto::LineCol::new(
                                                tab.cursor_line,
                                                tab.cursor_col,
                                            )
                                        },
                                    ),
                                    anchor: None,
                                    scroll_top: (tab.scroll_line > 0)
                                        .then_some(tab.scroll_line as f32),
                                    language_override: tab.language_override.clone(),
                                    preview: tab.preview,
                                });
                            if let Some(override_lang) = restored.language_override.as_deref()
                                && !crate::intel::known_language(&state, handle, override_lang)
                            {
                                restored.language_override = None;
                            }
                            if let Some(e) = state.docs.get_mut(&h) {
                                e.tab_state = restored.clone();
                                tabs.push(e.path.clone());
                            }
                            if let Some(override_lang) = restored.language_override.as_deref() {
                                let _ = crate::intel::apply_language_override_locked(
                                    &mut state,
                                    h,
                                    Some(override_lang),
                                );
                            }
                            tab_states.push(restored);
                        }
                    }
                }
                Err(_) => {
                    recovered = false;
                }
            }
            if !tabs.is_empty() {
                persist_session_locked(&mut state, handle);
            }
            state
                .events
                .push_back(crate::types::AppEvent::SessionRestored {
                    project: handle,
                    root: root_for_session.clone(),
                    recovered,
                    tabs: tabs.clone(),
                    notice: notice.clone(),
                    tab_states: tab_states.clone(),
                });
            // Offer crash backups newer than their documents; drop
            // the ones their superseding save left 24 h behind.
            let backups = BackupManager::new(state.paths.backups_dir());
            let now_secs = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let _ = backups.cleanup_expired(now_secs);
            if let Ok(infos) = backups.find_newer_backups() {
                for info in infos {
                    if info.doc_path.starts_with(&root_for_session) {
                        if let Some(entry) = state
                            .docs
                            .values_mut()
                            .find(|d| d.project == handle && d.path == info.doc_path)
                        {
                            entry.backup = Some(info.backup_path.clone());
                        }
                        state
                            .events
                            .push_back(crate::types::AppEvent::BackupOffered {
                                path: info.doc_path,
                                backup: info.backup_path,
                            });
                    }
                }
            }
        }
        self.hub.notify_poll();
        record_recent_locked(&mut self.state.lock(), &root_for_session);
        let _ = recovered;
        Ok(handle)
    }

    /// Closes a project. `Prompt` with dirty docs returns a
    /// report with `closed=false` and changes nothing.
    pub fn close_project(
        &self,
        handle: ProjectHandle,
        dirty: DirtyPolicy,
    ) -> ScodeResult<CloseReport> {
        let root = {
            let state = self.state.lock();
            project_root(&state, handle)?
        };
        // Policy handling, extraction and document closes under one
        // lock hold: an edit landing between two holds would be
        // dropped without a dirty check.
        let mut saved: Vec<PathBuf> = Vec::new();
        let mut discarded: Vec<PathBuf> = Vec::new();
        let (client, closed_docs) = {
            let mut state = self.state.lock();
            let dirty_docs: Vec<(DocHandle, PathBuf)> = state
                .docs
                .values()
                .filter(|d| d.project == handle && is_dirty_entry(d))
                .map(|d| (d.handle, d.reported_path()))
                .collect();
            if dirty == DirtyPolicy::Prompt && !dirty_docs.is_empty() {
                return Ok(CloseReport {
                    root,
                    closed: false,
                    closed_docs: Vec::new(),
                    saved: Vec::new(),
                    discarded: Vec::new(),
                    dirty_blocked: dirty_docs.into_iter().map(|(_, p)| p).collect(),
                });
            }
            for (doc, path) in &dirty_docs {
                match dirty {
                    DirtyPolicy::SaveAll => {
                        save_locked(&mut state, *doc, false)?;
                    }
                    DirtyPolicy::Discard => discarded.push(path.clone()),
                    DirtyPolicy::Prompt => {}
                }
            }
            if dirty == DirtyPolicy::SaveAll {
                let project_docs: Vec<DocHandle> = state
                    .docs
                    .values()
                    .filter(|d| d.project == handle)
                    .map(|d| d.handle)
                    .collect();
                for doc in project_docs {
                    if state.docs.get(&doc).is_some_and(is_dirty_entry) {
                        retry_still_dirty_for_close_locked(&mut state, doc, "close_project")?;
                    }
                }
                saved.extend(dirty_docs.iter().map(|(_, p)| p.clone()));
            }
            flush_session_locked(&mut state, handle);
            let doc_handles: Vec<DocHandle> = state
                .docs
                .values()
                .filter(|d| d.project == handle)
                .map(|d| d.handle)
                .collect();
            let mut closed_paths = Vec::new();
            let mut client_arc = None;
            for doc in doc_handles {
                if let Some(entry) = state.docs.get(&doc) {
                    closed_paths.push(entry.reported_path());
                }
                close_document_locked(&mut state, doc, false)?;
            }
            for stream in state
                .searches
                .values()
                .filter(|stream| stream.project == handle)
            {
                stream.token.cancel();
            }
            if let Some(mut proj) = state.projects.remove(&handle) {
                if let Some(index) = proj.index.take() {
                    drop(index);
                }
                proj.watcher.take();
                proj.index_watch.take();
                client_arc = proj.client.take();
            }
            if state.active_project == Some(handle) {
                state.active_project = state.projects.keys().copied().min_by_key(|h| h.as_u64());
                crate::intel::reload_settings_locked(&mut state, false);
            }
            (client_arc, closed_paths)
        };
        self.hub.notify_poll();
        if let Some(client) = &client {
            let runtime = self.runtime();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                runtime.block_on(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(3), client.shutdown()).await;
                });
            }));
        }
        Ok(CloseReport {
            root,
            closed: true,
            closed_docs,
            saved,
            discarded,
            dirty_blocked: Vec::new(),
        })
    }

    /// Deletes a whole project folder to trash. Requires
    /// `confirm=true` (the project root itself). Closes the
    /// project first, discarding unsaved changes.
    pub fn delete_project(&self, handle: ProjectHandle, confirm: bool) -> ScodeResult<()> {
        if !confirm {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                "delete_project requires confirm=true for the project root",
            ));
        }
        let root = {
            let state = self.state.lock();
            project_root(&state, handle)?
        };
        let report = self.close_project(handle, DirtyPolicy::Discard)?;
        if !report.closed {
            return Err(ScodeError::conflict("project close blocked"));
        }
        let state = self.state.lock();
        scode_workspace::ops::delete_folder(state.fs.as_ref(), &root, &root, true)
    }

    /// Grants trust at `root` (or at its parent when
    /// `trust_parent`), persisted. Every open project that is
    /// live-trusted afterwards and has no client gains one
    /// (docs are opened on it): the exact root, nested projects
    /// covered by the grant, and any project left clientless by
    /// an earlier failed attach. Attach rechecks live trust
    /// under the lock (W16-H1); a client built while a
    /// revocation landed in between is shut down, not attached
    /// (pre-fix `trusted=true` was unconditional).
    pub fn trust(&self, root: &Path, trust_parent: bool) -> ScodeResult<()> {
        let target = canon(root);
        {
            let mut state = self.state.lock();
            if trust_parent {
                let _ = state.trust.trust_parent_of(&target);
            } else {
                state.trust.trust(&target);
            }
            let _ = state.fs.create_dir_all(state.paths.root());
            state
                .trust
                .save(state.fs.as_ref(), &state.paths.trust_file())?;
            crate::intel::reload_settings_locked(&mut state, false);
        }
        self.attach_clients_to_live_trusted();
        Ok(())
    }

    pub(crate) fn attach_clients_to_live_trusted(&self) {
        let candidates: Vec<(ProjectHandle, PathBuf, scode_lsp::router::Recipes)> = {
            let state = self.state.lock();
            state
                .projects
                .values()
                .filter(|p| {
                    p.client.is_none()
                        && !p.detached
                        && state.settings.lsp_enabled
                        && state.trust.is_trusted(&p.root)
                })
                .map(|p| (p.handle, p.root.clone(), p.recipes.clone()))
                .collect()
        };
        for (handle, proj_root, recipes) in candidates {
            let Ok(client) = self.make_client(&proj_root, &recipes) else {
                continue;
            };
            let (attached, docs) = {
                let mut state = self.state.lock();
                let live = state.project_live_trusted(handle);
                let attached = match state.projects.get_mut(&handle) {
                    Some(proj) if live && proj.client.is_none() => {
                        proj.client = Some(client.clone());
                        proj.trusted = true;
                        true
                    }
                    Some(proj) => {
                        proj.trusted = live;
                        false
                    }
                    None => false,
                };
                if attached {
                    for entry in state.docs.values_mut().filter(|d| d.project == handle) {
                        entry.last_diagnostics_generation = 0;
                    }
                }
                let docs: Vec<(scode_proto::DocId, PathBuf, String, String)> = if attached {
                    state
                        .docs
                        .values()
                        .filter(|d| d.project == handle && !d.is_detached())
                        .filter_map(|d| {
                            d.language_name
                                .as_ref()
                                .map(|l| (d.doc_id, d.path.clone(), l.clone(), d.doc.text()))
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                (attached, docs)
            };
            if !attached {
                self.shutdown_client_blocking(&client);
                continue;
            }
            for (doc_id, path, lang, text) in docs {
                let _ = client.open_document(doc_id, &path_to_file_uri(&path), &lang, &text);
            }
        }
        self.hub.notify_poll();
    }

    /// Revokes trust at `root`, effective immediately (PRD 090
    /// section 11, W15 H1): every open project that is no
    /// longer live-trusted afterwards loses its LSP client
    /// (pending requests for its documents are cancelled, then
    /// the client is shut down), so `completion()` etc. fail
    /// with `E_PERMISSION` from this call on. W16-H1: the
    /// cascade is by live trust, not exact root — a nested
    /// project trusted only via a parent grant loses its
    /// client when the parent is revoked (pre-fix it kept
    /// serving), while a nested project with its own longer
    /// trusted decision keeps working. All taken clients are
    /// shut down (pre-fix only the last one was).
    pub fn revoke_trust(&self, root: &Path) -> ScodeResult<()> {
        let target = canon(root);
        let (clients, docs, write_error) = {
            let mut state = self.state.lock();
            state.trust.revoke(&target);
            let _ = state.fs.create_dir_all(state.paths.root());
            let write_error = state
                .trust
                .save(state.fs.as_ref(), &state.paths.trust_file())
                .err();
            crate::intel::reload_settings_locked(&mut state, false);
            let roots: Vec<(ProjectHandle, PathBuf)> = state
                .projects
                .values()
                .map(|p| (p.handle, p.root.clone()))
                .collect();
            let mut clients: Vec<std::sync::Arc<scode_lsp::client::Client>> = Vec::new();
            let mut affected: Vec<ProjectHandle> = Vec::new();
            for (handle, proj_root) in &roots {
                let live = state.trust.is_trusted(proj_root);
                if let Some(proj) = state.projects.get_mut(handle) {
                    proj.trusted = live;
                    if !live {
                        affected.push(*handle);
                        if let Some(client) = proj.client.take() {
                            clients.push(client);
                        }
                    }
                }
            }
            let docs: Vec<DocHandle> = state
                .docs
                .values()
                .filter(|d| affected.contains(&d.project))
                .map(|d| d.handle)
                .collect();
            // W18-M1: stored code-action offers die with the
            // revocation (the live-trust gate in
            // `apply_code_action` is the enforcement; this
            // keeps no stale menu around for a later re-trust).
            for doc in &docs {
                if let Some(entry) = state.docs.get_mut(doc) {
                    entry.clear_code_actions();
                }
            }
            (clients, docs, write_error)
        };
        if !docs.is_empty() {
            self.hub.cancel_for_docs(&docs);
        }
        for client in &clients {
            self.shutdown_client_blocking(client);
        }
        self.hub.notify_poll();
        match write_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Capabilities for `root` (090 section 11): all false
    /// when untrusted. For an open project the live state
    /// wins (W15 H1/L7): `lsp` is true only when the project
    /// is trusted AND a client is actually running (revoked
    /// or never-started clients report false, never a stale
    /// trust-store snapshot).
    #[must_use]
    pub fn capabilities(&self, root: &Path) -> Capabilities {
        let state = self.state.lock();
        let mut caps = state.trust.capabilities(root);
        let target = canon(root);
        if let Some(proj) = state.projects.values().find(|p| p.root == target) {
            // W16-H1: live store trust, not the cached flag.
            let live = state.trust.is_trusted(&proj.root);
            caps.lsp = live && proj.client.is_some();
            if !live {
                caps = Capabilities::none();
            }
        }
        caps
    }

    /// Creates a file exclusively on disk and opens it.
    /// Existing target is `E_CONFLICT`.
    pub fn new_file(&self, p: ProjectHandle, path: &Path, content: &str) -> ScodeResult<DocHandle> {
        let root = project_root(&self.state.lock(), p)?;
        let resolved = resolve_inside(&root, path)?;
        if let Some(name) = resolved.file_name() {
            scode_workspace::validate_name(&name.to_string_lossy())?;
        }
        let settings = self.state.lock().settings.clone();
        let bytes = {
            let encoding = crate::intel::encoding_from_label(&settings.files_encoding)
                .unwrap_or(scode_workspace::Encoding::Utf8);
            let eol = crate::intel::eol_from_label(&settings.default_eol);
            let template = Decoded {
                text: content.to_string(),
                encoding,
                lossy: false,
                bom: matches!(
                    encoding,
                    scode_workspace::Encoding::Utf8Bom
                        | scode_workspace::Encoding::Utf16Le
                        | scode_workspace::Encoding::Utf16Be
                ),
                eol,
                dominant_eol: eol,
                guessed_label: None,
            };
            encode_checked(&template, eol, false)?
        };
        {
            let state = self.state.lock();
            state
                .fs
                .create_new(&resolved, &bytes, scode_workspace::WriteOptions::default())?;
        }
        let handle = {
            let mut state = self.state.lock();
            match open_document_locked(&mut state, p, &resolved, true) {
                Ok(handle) => handle,
                Err(e) => {
                    let _ = state.fs.remove(&resolved, false);
                    return Err(e);
                }
            }
        };
        // W15 L2: didCreateFiles (best-effort to Ready servers;
        // the doc open above lazily starts the server, so a
        // just-started server may miss this one event).
        {
            let state = self.state.lock();
            if let Some(client) = state.live_client(p) {
                let _ = client.did_create_files(&[path_to_file_uri(&resolved).as_str()]);
            }
        }
        Ok(handle)
    }

    /// Creates a folder (and parents) inside the project.
    pub fn create_folder(&self, p: ProjectHandle, path: &Path) -> ScodeResult<()> {
        let root = project_root(&self.state.lock(), p)?;
        let resolved = resolve_inside(&root, path)?;
        if let Some(name) = resolved.file_name() {
            scode_workspace::validate_name(&name.to_string_lossy())?;
        }
        self.state.lock().fs.create_dir_all(&resolved)?;
        // W15 L2: notify workspace servers of the creation.
        let state = self.state.lock();
        if let Some(client) = state.live_client(p) {
            let _ = client.did_create_files(&[path_to_file_uri(&resolved).as_str()]);
        }
        Ok(())
    }

    /// Renames a file or folder inside the project: validates,
    /// asks the server (`willRenameFiles`) when supported,
    /// moves on disk, re-paths open documents, and notifies
    /// (`didRenameFiles`, else didClose/didOpen fallback). An open
    /// document of the project at or under the target refuses the
    /// rename with `E_CONFLICT`, naming it — before the server is
    /// asked and, should one appear there during the server round
    /// trip, again before anything moves (an applied plan is rolled
    /// back). A document the rename carries keeps an answered move
    /// prompt while its file stays deleted.
    pub fn rename_file(
        &self,
        p: ProjectHandle,
        from: &Path,
        to: &Path,
    ) -> ScodeResult<RenameReport> {
        let root = project_root(&self.state.lock(), p)?;
        let from_resolved = resolve_inside(&root, from)?;
        let target = scode_workspace::validate_rename_target(&root, &from_resolved, to)?;
        if let Some(blocking) = document_at_or_under(&self.state.lock(), p, &target) {
            return Err(open_document_refusal(&blocking));
        }
        let mut plan: Option<scode_lsp::features::ApplyPlan> = None;
        {
            let state = self.state.lock();
            let client_lang: Option<(Arc<scode_lsp::client::Client>, String)> =
                state.live_client(p).zip(
                    language_for(&state.registry, &target, "")
                        .map(|(_, n)| n)
                        .or_else(|| {
                            state
                                .docs
                                .values()
                                .find(|d| {
                                    d.project == p
                                        && (d.path == from_resolved
                                            || d.path.starts_with(&from_resolved))
                                })
                                .and_then(|d| d.language_name.clone())
                        }),
                );
            if let Some((client, lang)) = client_lang {
                drop(state);
                let old_uri = path_to_file_uri(&from_resolved);
                let new_uri = path_to_file_uri(&target);
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.runtime().block_on(async move {
                        tokio::time::timeout(
                            Duration::from_secs(3),
                            client.will_rename_files(&lang, &old_uri, &new_uri),
                        )
                        .await
                    })
                }));
                match result {
                    Ok(Ok(Ok(asked))) => plan = asked,
                    Ok(Ok(Err(e))) if e.code != ErrorCode::Unsupported => return Err(e),
                    _ => {}
                }
            }
        }
        let mut state = self.state.lock();
        let mut will_report = RenameReport::default();
        let mut will_snapshot: Option<crate::features::PlanSnapshot> = None;
        let mut will_ops = 0usize;
        if let Some(plan) = &plan {
            will_snapshot = Some(crate::features::snapshot_plan_locked(&state, p, plan));
            will_report =
                crate::features::apply_plan_locked(&mut state, p, plan, EditOrigin::Rename)?;
            will_ops = will_report.edits_applied;
        }
        if let Some(blocking) = document_at_or_under(&state, p, &target) {
            rollback_will_rename(&mut state, will_snapshot.as_ref(), &will_report);
            return Err(open_document_refusal(&blocking));
        }
        let moved_to = match scode_workspace::rename_checked(
            state.fs.as_ref(),
            &root,
            &from_resolved,
            &target,
        ) {
            Ok(moved_to) => moved_to,
            Err(e) => {
                rollback_will_rename(&mut state, will_snapshot.as_ref(), &will_report);
                return Err(e);
            }
        };
        if let Some(blocking) = document_at_or_under(&state, p, &moved_to) {
            let moved_back = state.fs.rename(&moved_to, &from_resolved);
            rollback_will_rename(&mut state, will_snapshot.as_ref(), &will_report);
            return match moved_back {
                Ok(()) => Err(open_document_refusal(&blocking)),
                Err(e) => Err(e),
            };
        }
        let mut report = RenameReport {
            from: Some(from_resolved.clone()),
            to: Some(moved_to.clone()),
            will_rename_ops: will_ops,
            files_edited: will_report.files_edited.clone(),
            open_edits: will_report.open_edits.clone(),
            edits_applied: will_report.edits_applied,
            ..RenameReport::default()
        };
        let affected: Vec<(DocHandle, PathBuf, PathBuf)> = state
            .docs
            .values()
            .filter(|d| {
                d.project == p && (d.path == from_resolved || d.path.starts_with(&from_resolved))
            })
            .map(|d| {
                let suffix = d.path.strip_prefix(&from_resolved).unwrap_or(Path::new(""));
                // why: `Path::join("")` appends a trailing `/`, so the renamed path itself takes the target as is.
                let new_path = if suffix.as_os_str().is_empty() {
                    moved_to.clone()
                } else {
                    moved_to.join(suffix)
                };
                (d.handle, d.path.clone(), new_path)
            })
            .collect();
        let client = state.live_client(p);
        let mut notified = false;
        if affected.is_empty()
            && let Some(client) = &client
        {
            let old_uri = path_to_file_uri(&from_resolved);
            let new_uri = path_to_file_uri(&moved_to);
            notified = client.did_rename_files(&old_uri, &new_uri).unwrap_or(false);
        }
        for (doc, old_path, new_path) in affected {
            let (lang, text, doc_id, rev, len16) = {
                let e = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
                (
                    e.language_name.clone(),
                    e.doc.text(),
                    e.doc_id,
                    e.doc.revision(),
                    e.doc.len_utf16(),
                )
            };
            let doc_notified = match &client {
                Some(c) => {
                    let old_uri = path_to_file_uri(&old_path);
                    let new_uri = path_to_file_uri(&new_path);
                    c.did_rename_files(&old_uri, &new_uri).unwrap_or(false)
                }
                None => false,
            };
            notified |= doc_notified;
            let new_is_symlink = state
                .fs
                .metadata(&new_path)
                .is_ok_and(|meta| meta.is_symlink);
            if let Some(entry) = state.docs.get_mut(&doc) {
                entry.path = new_path.clone();
                entry.path_is_symlink = new_is_symlink;
                entry.file_state.path = new_path.clone();
                entry.clear_code_actions();
                entry.backup = None;
                if !entry.file_state.deleted {
                    entry.move_prompt = crate::state::MovePrompt::None;
                }
            }
            crate::state::refresh_readonly_path(&mut state, &old_path);
            crate::state::refresh_readonly_path(&mut state, &new_path);
            if !doc_notified && let Some(client) = &client {
                let _ = client.close_document(doc_id);
                if let Some(lang) = lang {
                    let _ =
                        client.open_document(doc_id, &path_to_file_uri(&new_path), &lang, &text);
                    let realign = DocDelta::new(
                        doc_id,
                        scode_proto::Revision::ZERO,
                        rev,
                        scode_proto::ChangeOrigin::Resync,
                        scode_proto::EditList::new(),
                        len16,
                    );
                    let _ = client.did_change(&realign);
                }
            }
        }
        report.did_rename_notified = notified;
        persist_session_locked(&mut state, p);
        Ok(report)
    }

    /// Deletes a file (or folder tree) to trash, closing open
    /// documents at/under the path first (dirty handled by
    /// `dirty` policy). Notifies LSP (`didClose` for open docs,
    /// `didDeleteFiles` for the target and every closed doc —
    /// W15 H3/L2; pre-fix closed files were silent and folder
    /// deletes left descendant docs open at stale paths).
    pub fn delete_file(
        &self,
        p: ProjectHandle,
        path: &Path,
        dirty: DirtyPolicy,
    ) -> ScodeResult<()> {
        let root = project_root(&self.state.lock(), p)?;
        let resolved = resolve_inside(&root, path)?;
        let mut state = self.state.lock();
        let mut affected: Vec<DocHandle> = state
            .docs
            .values()
            .filter(|d| d.project == p && (d.path == resolved || d.path.starts_with(&resolved)))
            .map(|d| d.handle)
            .collect();
        affected.sort_by_key(|h| state.docs.get(h).map(|d| d.open_seq).unwrap_or(u64::MAX));
        // W26-L2: pre-scan for Prompt+dirty before closing any
        // doc (mirroring close_project). Pre-fix the loop closed
        // each clean doc in open order and only refused when it
        // reached a dirty one, so a refused delete still mutated
        // the tab list.
        if dirty == DirtyPolicy::Prompt
            && affected
                .iter()
                .any(|doc| state.docs.get(doc).is_some_and(is_dirty_entry))
        {
            return Err(ScodeError::conflict(format!(
                "delete_file {}: document is dirty (Prompt policy)",
                resolved.display()
            )));
        }
        if dirty == DirtyPolicy::SaveAll {
            for doc in &affected {
                if state.docs.get(doc).is_some_and(is_dirty_entry) {
                    save_locked(&mut state, *doc, false)?;
                }
            }
            for doc in &affected {
                if state.docs.get(doc).is_some_and(is_dirty_entry) {
                    retry_still_dirty_for_close_locked(&mut state, *doc, "delete_file")?;
                }
            }
        }
        let mut uris_to_notify: Vec<String> = vec![path_to_file_uri(&resolved)];
        let client = state.live_client(p);
        state.fs.remove(&resolved, true)?;
        for doc in affected {
            if let Some(e) = state.docs.get(&doc) {
                let uri = path_to_file_uri(&e.path);
                if !uris_to_notify.contains(&uri) {
                    uris_to_notify.push(uri);
                }
            }
            close_document_locked(&mut state, doc, false)?;
        }
        persist_session_locked(&mut state, p);
        if let Some(client) = &client {
            let refs: Vec<&str> = uris_to_notify.iter().map(String::as_str).collect();
            let _ = client.did_delete_files(&refs);
        }
        Ok(())
    }

    /// Opens a document: read+decode, mirror, LSP open when
    /// trusted+language, index record, session tab. Re-opening an
    /// already-open path returns the existing handle.
    pub fn open_document(&self, p: ProjectHandle, path: &Path) -> ScodeResult<DocHandle> {
        let mut state = self.state.lock();
        open_document_locked(&mut state, p, path, true)
    }

    /// Opens a document backed by a shared editor document (ADR-0013):
    /// text and revisions come from `source` snapshots, batches
    /// arrive through the subscription, and programmatic edits go
    /// through `sink`. The sink arrives mutex-wrapped because
    /// `DocumentSink::edit` takes `&mut self` and cannot be invoked
    /// through `Arc<dyn DocumentSink>`.
    pub fn open_document_shared(
        &self,
        p: ProjectHandle,
        path: &Path,
        opts: &OpenOpts,
        source: Arc<dyn DocumentSource>,
        sink: SharedSink,
    ) -> ScodeResult<DocHandle> {
        let mut state = self.state.lock();
        open_document_shared_locked(&mut state, p, path, opts, source, sink)
    }

    /// Closes a document under the dirty policy.
    pub fn close_document(
        &self,
        p: ProjectHandle,
        doc: DocHandle,
        dirty: DirtyPolicy,
    ) -> ScodeResult<()> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let (dirty_flag, path) = {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            if entry.project != p {
                return Err(not_found("document in project"));
            }
            (is_dirty_entry(entry), entry.reported_path())
        };
        if dirty_flag {
            match dirty {
                DirtyPolicy::Prompt => {
                    return Err(ScodeError::conflict(format!(
                        "close_document {}: document is dirty (Prompt policy)",
                        path.display()
                    )));
                }
                DirtyPolicy::SaveAll => {
                    save_locked(&mut state, doc, false)?;
                    if state.docs.get(&doc).is_some_and(is_dirty_entry) {
                        retry_still_dirty_for_close_locked(&mut state, doc, "close_document")?;
                    }
                }
                DirtyPolicy::Discard => {}
            }
        }
        close_document_locked(&mut state, doc, true)?;
        Ok(())
    }

    /// Editor echo: diffs `value` against the mirror, returns
    /// the delta (`None` for a no-op or a recognised
    /// programmatic-echo), and enqueues the LSP didChange.
    pub fn document_edited(&self, doc: DocHandle, value: &str) -> ScodeResult<Option<DocDelta>> {
        let mut state = self.state.lock();
        let entry = doc_locked(&mut state, doc)?;
        // W14 task 3: capture the pre-edit text so the delta
        // can be converted to record-only syntax `edited()`
        // calls (O(edit)); the reparse happens on the next
        // highlight/folds/bracket query.
        let pre_text = if entry.syntax.is_some() {
            entry.doc.text()
        } else {
            String::new()
        };
        let delta = entry.doc.observe(value)?;
        if let Some(d) = &delta {
            if entry.syntax.is_some()
                && let Ok(ies) = crate::features::input_edits_for_delta(&pre_text, d.edits_slice())
                && let Some(syntax) = &mut entry.syntax
            {
                syntax.edited(&ies);
            }
            entry.file_state.type_edit();
            entry.syntax_stale = true;
        }
        if let Some(d) = &delta {
            let entry_ref = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            lsp_forward_delta(&state, entry_ref, d);
        }
        Ok(delta)
    }

    /// Applies programmatic edits to the mirror via
    /// `ShadowDoc::apply_local` and returns them (UTF-16) for
    /// the Editor to apply. The next `document_edited` echo
    /// reconciles with no second delta. Undo stays the Editor's.
    /// On an editor-shared document the edits go through the
    /// document sink instead and the returned list is empty: the
    /// editor view updates itself from the shared buffer.
    pub fn apply_edits(
        &self,
        doc: DocHandle,
        edits: &[TextEdit],
        origin: EditOrigin,
    ) -> ScodeResult<Vec<TextEdit>> {
        let mut state = self.state.lock();
        let shared = state
            .docs
            .get(&doc)
            .is_some_and(|entry| entry.doc.is_shared());
        let applied = apply_edits_locked(&mut state, doc, edits, origin)?;
        Ok(if shared { Vec::new() } else { applied })
    }

    /// Saves one document (090 section 6): pending-mirror gate,
    /// pre-write backup, encoding/EOL-preserving atomic write,
    /// LSP didSave, index record. Conflicts refuse until
    /// `resolve_conflict`.
    pub fn save_document(&self, doc: DocHandle) -> ScodeResult<SaveReport> {
        let mut state = self.state.lock();
        save_locked(&mut state, doc, false)
    }

    /// Saves one document with explicit lossy consent (W15
    /// M5): a document whose open-time decode was lossy
    /// (`DocumentInfo::lossy`) refuses `save_document` with
    /// `E_ENCODING`; pass `allow_lossy=true` only after the
    /// user consents to writing U+FFFD replacements. After a
    /// consented save the document is no longer lossy.
    pub fn save_document_allow_lossy(
        &self,
        doc: DocHandle,
        allow_lossy: bool,
    ) -> ScodeResult<SaveReport> {
        let mut state = self.state.lock();
        save_locked(&mut state, doc, allow_lossy)
    }

    /// Saves one document as UTF-8 (no BOM, EOL style kept) after
    /// `save_document` refused with `E_ENCODING` because the
    /// document's encoding cannot hold some of its characters; the
    /// document's encoding becomes UTF-8 for later saves.
    pub fn save_document_as_utf8(&self, doc: DocHandle) -> ScodeResult<SaveReport> {
        let mut state = self.state.lock();
        {
            let entry = state
                .docs
                .get_mut(&doc)
                .ok_or_else(|| not_found("document"))?;
            let template = entry.encoding.decoded_with(String::new());
            entry.encoding = EncodingInfo::from_decoded(&scode_workspace::as_utf8(&template));
        }
        save_locked(&mut state, doc, false)
    }

    /// Saves every dirty document in the project (W15 L3:
    /// clean documents are not rewritten); failures are
    /// collected, not fatal.
    pub fn save_all(&self, p: ProjectHandle) -> ScodeResult<SaveAllReport> {
        let _ = project_root(&self.state.lock(), p)?;
        let mut state = self.state.lock();
        let handles: Vec<DocHandle> = {
            let mut v: Vec<&DocEntry> = state
                .docs
                .values()
                .filter(|d| d.project == p && is_dirty_entry(d))
                .collect();
            v.sort_by_key(|d| d.open_seq);
            v.iter().map(|d| d.handle).collect()
        };
        let mut report = SaveAllReport::default();
        for doc in handles {
            let path = state
                .docs
                .get(&doc)
                .map(DocEntry::reported_path)
                .unwrap_or_default();
            match save_locked(&mut state, doc, false) {
                Ok(rep) => {
                    if !state.docs.get(&doc).is_some_and(is_dirty_entry) {
                        report.saved.push(rep);
                        continue;
                    }
                    match save_locked(&mut state, doc, false) {
                        Ok(retry_rep) => {
                            if state.docs.get(&doc).is_some_and(is_dirty_entry) {
                                report.failed.push((
                                    path.clone(),
                                    format!(
                                        "document {} is still dirty after saving",
                                        path.display()
                                    ),
                                ));
                            } else {
                                report.saved.push(retry_rep);
                            }
                        }
                        Err(e) => report.failed.push((path, e.message)),
                    }
                }
                Err(e) => report.failed.push((path, e.message)),
            }
        }
        Ok(report)
    }

    /// Reloads from disk: every check runs before anything changes,
    /// so a refusal (missing, binary, undecodable) leaves the
    /// document, its tab and its text exactly as they were. A
    /// headless mirror is recreated (the old handle becomes invalid
    /// and a new one is returned); an editor-shared document is
    /// resynced through its sink under the same handle, so the
    /// editor buffer stays attached.
    pub fn reload_document(&self, doc: DocHandle) -> ScodeResult<DocHandle> {
        let mut state = self.state.lock();
        let (project, path, opts, detached, shared, carried) = {
            let e = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            let opts = OpenOpts {
                allow_binary: e.binary,
                allow_large_file: e.large_file_features,
                force_writable: e.force_writable,
            };
            (
                e.project,
                e.path.clone(),
                opts,
                e.is_detached(),
                e.doc.is_shared(),
                (e.tab_state.clone(), e.backup.clone(), e.read_only),
            )
        };
        if detached {
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                "document has no file to reload from".to_string(),
            ));
        }
        let bytes = state.fs.read(&path, MAX_DOC_BYTES)?.as_slice().to_vec();
        open_gate(&path, &bytes, opts.allow_binary)?;
        let mtime = state.fs.metadata(&path).ok().and_then(|m| m.modified);
        let hash = hash_bytes(&bytes);
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let edges = scode_workspace::edge_hashes(&bytes);
        if shared {
            let entry = state
                .docs
                .get_mut(&doc)
                .ok_or_else(|| not_found("document"))?;
            let decoded = decode_for_entry(&entry.encoding, &bytes)?;
            let pre_text = if entry.syntax.is_some() {
                entry.doc.text()
            } else {
                String::new()
            };
            let resync_text = entry.resync_text(&decoded.text, decoded.dominant_eol);
            let delta = entry.doc.resync_forced(
                entry.doc_id,
                &resync_text,
                scode_proto::ChangeOrigin::ExternalReload,
            )?;
            let rev = delta.to;
            if entry.syntax.is_some()
                && let Ok(ies) =
                    crate::features::input_edits_for_delta(&pre_text, delta.edits_slice())
                && let Some(syntax) = &mut entry.syntax
            {
                syntax.edited(&ies);
            }
            entry.syntax_stale = true;
            let explicit = entry.encoding.explicit;
            entry.encoding = EncodingInfo::from_decoded(&decoded);
            entry.encoding.explicit = explicit;
            entry.binary = crate::gaps::is_binary_bytes(&bytes);
            entry.file_state.reload();
            entry.file_state.disk_hash = hash;
            entry.file_state.disk_len = Some(len);
            entry.file_state.disk_edges = edges;
            entry.file_state.disk_mtime = mtime;
            entry.file_state.never_existed = false;
            entry.move_prompt = crate::state::MovePrompt::None;
            entry.doc.mark_saved_current(rev);
            let entry_ref = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            lsp_forward_delta(&state, entry_ref, &delta);
            state
                .events
                .push_back(AppEvent::DocumentReloaded { doc, rev });
            persist_session_locked(&mut state, project);
            return Ok(doc);
        }
        let reloaded =
            open_document_locked_mode(&mut state, project, &path, true, Some(bytes), &opts, true)?;
        if let Some(new) = state.docs.get_mut(&reloaded) {
            new.tab_state = carried.0;
            new.backup = carried.1;
            new.read_only = carried.2;
        }
        close_document_locked(&mut state, doc, false)?;
        crate::state::refresh_readonly_path(&mut state, &path);
        Ok(reloaded)
    }

    /// Reverts to the on-disk text (same recreation as reload).
    pub fn revert_document(&self, doc: DocHandle) -> ScodeResult<DocHandle> {
        self.reload_document(doc)
    }

    /// Resolves a disk conflict: `KeepMine` records overwrite
    /// consent (the next save is the consented overwrite),
    /// `Reload` recreates the mirror from disk.
    pub fn resolve_conflict(
        &self,
        doc: DocHandle,
        how: ConflictResolution,
    ) -> ScodeResult<DocHandle> {
        match how {
            ConflictResolution::KeepMine => {
                let mut state = self.state.lock();
                let entry = doc_locked(&mut state, doc)?;
                entry.file_state.keep_mine();
                if entry.file_state.deleted {
                    entry.move_prompt = crate::state::MovePrompt::Dismissed;
                }
                Ok(doc)
            }
            ConflictResolution::Reload => self.reload_document(doc),
        }
    }

    /// Snapshot of one document.
    pub fn document(&self, doc: DocHandle) -> ScodeResult<DocumentInfo> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let e = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        Ok(document_info(e))
    }

    /// All open documents of a project, in tab order.
    /// An invalid project handle yields an empty list.
    #[must_use]
    pub fn documents(&self, p: ProjectHandle) -> Vec<DocumentInfo> {
        let mut state = self.state.lock();
        crate::shared::drain_all_shared_locked(&mut state);
        let mut entries: Vec<&DocEntry> = state.docs.values().filter(|d| d.project == p).collect();
        entries.sort_by_key(|d| d.open_seq);
        entries.iter().map(|e| document_info(e)).collect()
    }

    /// Mirror text (headless tests and save path).
    pub fn document_text(&self, doc: DocHandle) -> ScodeResult<String> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let e = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        Ok(e.doc.text())
    }

    /// Undo boundary marker for the future bridge: undo is the
    /// Editor's (040 section 9), so this is a validated no-op.
    pub fn undo_boundary(&self, doc: DocHandle) -> ScodeResult<()> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let _ = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        Ok(())
    }
}

#[cfg(test)]
mod w81_tests {
    use super::*;
    use crate::AppConfig;
    use crate::state::MovePrompt;
    use scode_lsp::mock_server::{mock_args, mock_exe, read_record, wait_for_record};
    use scode_lsp::router::{Recipe, Recipes};
    use scode_workspace::FsEvent;
    use std::collections::HashSet;
    use std::sync::mpsc;
    use std::time::Instant;

    type Ev = (FsEventKind, PathBuf, Option<PathBuf>);

    fn renamed(from: &Path, to: &Path) -> Ev {
        (
            FsEventKind::Renamed,
            to.to_path_buf(),
            Some(from.to_path_buf()),
        )
    }

    fn removed(path: &Path) -> Ev {
        (FsEventKind::Removed, path.to_path_buf(), None)
    }

    fn inject(app: &App, project: ProjectHandle, events: &[Ev]) -> Vec<AppEvent> {
        let batch: Vec<FsEvent> = events
            .iter()
            .map(|(kind, path, old)| FsEvent {
                kind: *kind,
                path: path.clone(),
                old_path: old.clone(),
                cookie: None,
            })
            .collect();
        let mut state = app.state.lock();
        let mut out = Vec::new();
        crate::poll::process_fs_batch(&mut state, project, &batch, &mut out);
        out
    }

    fn tmp_base() -> PathBuf {
        std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"))
    }

    fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    pub(super) fn scratch_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = tmp_base().join(format!("w81-{label}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(super) fn fixture(files: &[(&str, &str)]) -> (App, PathBuf, ProjectHandle) {
        let dir = scratch_dir("fx");
        let root = dir.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let app = App::new(AppConfig::with_storage_root(dir.join("storage"))).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open project");
        let deadline = Instant::now() + Duration::from_secs(30);
        while app
            .state
            .lock()
            .projects
            .get(&project)
            .is_none_or(|proj| proj.watcher.is_none())
        {
            let _ = app.poll_events(Duration::from_millis(5));
            assert!(
                Instant::now() < deadline,
                "installer never installed the watcher"
            );
        }
        for (rel, text) in files {
            write(&root, rel, text);
        }
        let _ = app.poll_events(Duration::from_millis(20));
        app.state
            .lock()
            .projects
            .get_mut(&project)
            .unwrap()
            .watcher
            .take();
        (app, root, project)
    }

    fn open(app: &App, project: ProjectHandle, path: &Path, edit: Option<&str>) -> DocHandle {
        let doc = app.open_document(project, path).expect("open doc");
        if let Some(text) = edit {
            app.document_edited(doc, text).unwrap();
        }
        doc
    }

    fn prompt(app: &App, doc: DocHandle) -> String {
        let state = app.state.lock();
        match &state.docs.get(&doc).unwrap().move_prompt {
            MovePrompt::None => "none".to_string(),
            MovePrompt::Dismissed => "dismissed".to_string(),
            MovePrompt::Held => "held".to_string(),
            MovePrompt::Offered(list) => format!(
                "offered([{}])",
                list.iter()
                    .map(|c| {
                        c.path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    fn file_flags(app: &App, doc: DocHandle) -> (bool, bool) {
        let state = app.state.lock();
        let entry = state.docs.get(&doc).unwrap();
        (entry.file_state.deleted, entry.file_state.consented)
    }

    fn offers(out: &[AppEvent], doc: DocHandle) -> Vec<Vec<String>> {
        out.iter()
            .filter_map(|e| match e {
                AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => Some(
                    candidates
                        .iter()
                        .map(|c| {
                            c.path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned()
                        })
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    }

    fn rescans(out: &[AppEvent]) -> usize {
        out.iter()
            .filter(|e| matches!(e, AppEvent::RescanNeeded { .. }))
            .count()
    }

    fn views(out: &[AppEvent], doc: DocHandle) -> Vec<ConflictView> {
        out.iter()
            .filter_map(|e| match e {
                AppEvent::Conflict { doc: d, view } if *d == doc => Some(*view),
                _ => None,
            })
            .collect()
    }

    fn docs_at(app: &App, project: ProjectHandle, path: &Path) -> Vec<DocHandle> {
        let mut docs: Vec<DocHandle> = app
            .state
            .lock()
            .docs
            .values()
            .filter(|entry| entry.project == project && entry.path == path)
            .map(|entry| entry.handle)
            .collect();
        docs.sort_by_key(|handle| handle.as_u64());
        docs
    }

    fn shared_path(app: &App, project: ProjectHandle) -> Option<PathBuf> {
        let state = app.state.lock();
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut shared: Vec<PathBuf> = state
            .docs
            .values()
            .filter(|entry| entry.project == project && !seen.insert(entry.path.clone()))
            .map(|entry| entry.path.clone())
            .collect();
        shared.sort();
        shared.into_iter().next()
    }

    fn disk(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    fn expect(
        app: &App,
        doc: DocHandle,
        path: &Path,
        view: ConflictView,
        text: &str,
        dirty: bool,
        what: &str,
    ) {
        let info = app.document(doc).expect("info");
        assert_eq!(
            (info.path.as_path(), info.conflict, info.dirty),
            (path, view, dirty),
            "{what}: {info:?}"
        );
        assert_eq!(app.document_text(doc).unwrap(), text, "{what}");
    }

    #[test]
    fn w81_rename_file_of_a_folder_keeps_the_answered_prompt_of_the_deleted_document_it_carries() {
        for answer in ["keepmine", "dismiss"] {
            let (app, root, project) = fixture(&[
                ("sub/a.txt", "OLD\n"),
                ("copy.txt", "OLD\n"),
                ("b.txt", "B\n"),
            ]);
            let (sub, sub2, sub3) = (root.join("sub"), root.join("sub2"), root.join("sub3"));
            let a = sub.join("a.txt");
            let keepmine = answer == "keepmine";
            let doc = open(&app, project, &a, keepmine.then_some("USER\n"));
            let other = open(&app, project, &root.join("b.txt"), None);
            std::fs::remove_file(&a).unwrap();
            let first = inject(&app, project, &[removed(&a)]);
            assert_eq!(offers(&first, doc), vec![vec!["copy.txt".to_string()]]);
            let view = if keepmine {
                app.resolve_conflict(doc, ConflictResolution::KeepMine)
                    .expect("keep mine");
                ConflictView::Clean
            } else {
                app.dismiss_move_candidates(doc).expect("dismiss");
                ConflictView::DeletedOnDisk
            };
            assert_eq!(prompt(&app, doc), "dismissed", "{answer}: answered");
            let text = if keepmine { "USER\n" } else { "OLD\n" };
            let report = app
                .rename_file(project, &sub, &sub2)
                .expect("the folder rename");
            assert_eq!(report.to.as_deref(), Some(sub2.as_path()), "{answer}");
            expect(
                &app,
                doc,
                &sub2.join("a.txt"),
                view,
                text,
                keepmine,
                &format!("{answer}: carried by rename_file"),
            );
            assert_eq!(
                prompt(&app, doc),
                "dismissed",
                "{answer}: W80-02: rename_file reset the answered prompt of the deleted document it carried"
            );
            assert_eq!(file_flags(&app, doc), (true, keepmine), "{answer}");
            let echo = inject(&app, project, &[renamed(&sub, &sub2)]);
            assert_eq!(
                offers(&echo, doc),
                Vec::<Vec<String>>::new(),
                "{answer}: the watcher's echo offers the answered removal again: {echo:?}"
            );
            assert_eq!(rescans(&echo), 0, "{answer}: {echo:?}");
            assert!(
                views(&echo, doc).iter().all(|v| *v == view),
                "{answer}: {echo:?}"
            );
            assert_eq!(prompt(&app, doc), "dismissed", "{answer}: after the echo");
            std::fs::rename(&sub2, &sub3).unwrap();
            let carried = inject(&app, project, &[renamed(&sub2, &sub3)]);
            expect(
                &app,
                doc,
                &sub3.join("a.txt"),
                view,
                text,
                keepmine,
                &format!("{answer}: carried by a watcher folder rename"),
            );
            assert_eq!(
                offers(&carried, doc),
                Vec::<Vec<String>>::new(),
                "{answer}: {carried:?}"
            );
            assert_eq!(rescans(&carried), 0, "{answer}: {carried:?}");
            assert_eq!(prompt(&app, doc), "dismissed", "{answer}: after the carry");
            assert_eq!(shared_path(&app, project), None, "{answer}");
            let _ = other;
            let save = app.save_document(doc).map(|r| r.path).map_err(|e| e.code);
            if keepmine {
                assert_eq!(save, Ok(sub3.join("a.txt")), "{answer}: the consent stands");
                assert_eq!(disk(&sub3.join("a.txt")), "USER\n", "{answer}");
            } else {
                assert_eq!(save, Err(ErrorCode::Conflict), "{answer}");
                assert!(!sub3.join("a.txt").exists(), "{answer}");
            }
            let _ = app.close_project(project, DirtyPolicy::Discard);
        }
    }

    #[test]
    fn w81_rename_file_of_a_folder_keeps_a_live_offer_and_a_held_prompt_of_the_deleted_document_it_carries()
     {
        for held in [false, true] {
            let files: Vec<(&str, &str)> = if held {
                vec![
                    ("sub/a.txt", "OLD\n"),
                    ("sub/a.txt~", "OLD\n"),
                    ("b.txt", "B\n"),
                ]
            } else {
                vec![
                    ("sub/a.txt", "OLD\n"),
                    ("copy.txt", "OLD\n"),
                    ("b.txt", "B\n"),
                ]
            };
            let (app, root, project) = fixture(&files);
            let (sub, sub2, sub3) = (root.join("sub"), root.join("sub2"), root.join("sub3"));
            let a = sub.join("a.txt");
            let doc = open(&app, project, &a, None);
            let _other = open(&app, project, &root.join("b.txt"), None);
            let first = if held {
                let backup = sub.join("a.txt~");
                std::fs::rename(&a, &backup).unwrap();
                inject(&app, project, &[renamed(&a, &backup)])
            } else {
                std::fs::remove_file(&a).unwrap();
                inject(&app, project, &[removed(&a)])
            };
            let before = if held {
                assert_eq!(offers(&first, doc), Vec::<Vec<String>>::new());
                "held"
            } else {
                assert_eq!(offers(&first, doc), vec![vec!["copy.txt".to_string()]]);
                "offered([copy.txt])"
            };
            assert_eq!(prompt(&app, doc), before);
            app.rename_file(project, &sub, &sub2)
                .expect("the folder rename");
            expect(
                &app,
                doc,
                &sub2.join("a.txt"),
                ConflictView::DeletedOnDisk,
                "OLD\n",
                false,
                "carried by rename_file",
            );
            assert_eq!(
                prompt(&app, doc),
                before,
                "held={held}: W80-02: rename_file reset the prompt of the deleted document it carried"
            );
            assert_eq!(file_flags(&app, doc), (true, false), "held={held}");
            let echo = inject(&app, project, &[renamed(&sub, &sub2)]);
            assert_eq!(
                offers(&echo, doc),
                Vec::<Vec<String>>::new(),
                "held={held}: the watcher's echo offers again: {echo:?}"
            );
            assert_eq!(rescans(&echo), 1, "held={held}: {echo:?}");
            let after_echo = if held { "offered([])" } else { before };
            assert_eq!(prompt(&app, doc), after_echo, "held={held}: after the echo");
            std::fs::rename(&sub2, &sub3).unwrap();
            let carried = inject(&app, project, &[renamed(&sub2, &sub3)]);
            expect(
                &app,
                doc,
                &sub3.join("a.txt"),
                ConflictView::DeletedOnDisk,
                "OLD\n",
                false,
                "carried by a watcher folder rename",
            );
            assert_eq!(
                offers(&carried, doc),
                Vec::<Vec<String>>::new(),
                "held={held}: {carried:?}"
            );
            assert_eq!(rescans(&carried), 1, "held={held}: {carried:?}");
            assert_eq!(
                prompt(&app, doc),
                after_echo,
                "held={held}: after the carry"
            );
            assert_eq!(shared_path(&app, project), None, "held={held}");
            let _ = app.close_project(project, DirtyPolicy::Discard);
        }
    }

    #[test]
    fn w81_a_watcher_folder_rename_that_carries_a_live_offer_or_a_held_prompt_reobserves_it_with_one_rescan()
     {
        for held in [false, true] {
            let files: Vec<(&str, &str)> = if held {
                vec![
                    ("sub/a.txt", "OLD\n"),
                    ("sub/a.txt~", "OLD\n"),
                    ("b.txt", "B\n"),
                ]
            } else {
                vec![
                    ("sub/a.txt", "OLD\n"),
                    ("copy.txt", "OLD\n"),
                    ("b.txt", "B\n"),
                ]
            };
            let (app, root, project) = fixture(&files);
            let (sub, sub2, sub3) = (root.join("sub"), root.join("sub2"), root.join("sub3"));
            let a = sub.join("a.txt");
            let doc = open(&app, project, &a, None);
            let _other = open(&app, project, &root.join("b.txt"), None);
            if held {
                let backup = sub.join("a.txt~");
                std::fs::rename(&a, &backup).unwrap();
                inject(&app, project, &[renamed(&a, &backup)]);
            } else {
                std::fs::remove_file(&a).unwrap();
                inject(&app, project, &[removed(&a)]);
            }
            let after_prompt = if held {
                "offered([])"
            } else {
                "offered([copy.txt])"
            };
            std::fs::rename(&sub, &sub2).unwrap();
            let out = inject(&app, project, &[renamed(&sub, &sub2)]);
            assert_eq!(app.document(doc).unwrap().path, sub2.join("a.txt"));
            assert_eq!(
                offers(&out, doc),
                Vec::<Vec<String>>::new(),
                "held={held}: {out:?}"
            );
            assert_eq!(rescans(&out), 1, "held={held}: {out:?}");
            assert_eq!(prompt(&app, doc), after_prompt, "held={held}");
            std::fs::rename(&sub2, &sub3).unwrap();
            let out = inject(&app, project, &[renamed(&sub2, &sub3)]);
            assert_eq!(app.document(doc).unwrap().path, sub3.join("a.txt"));
            assert_eq!(
                offers(&out, doc),
                Vec::<Vec<String>>::new(),
                "held={held}: {out:?}"
            );
            assert_eq!(rescans(&out), 1, "held={held}: {out:?}");
            assert_eq!(prompt(&app, doc), after_prompt, "held={held}");
            let _ = app.close_project(project, DirtyPolicy::Discard);
        }
    }

    struct Mock {
        app: Arc<App>,
        root: PathBuf,
        record: PathBuf,
    }

    fn mock_fixture(label: &str, script: &str, dirs: &[&str], files: &[(&str, &str)]) -> Mock {
        let dir = scratch_dir(label);
        let root = dir.join("proj");
        let storage = dir.join("storage");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        for rel in dirs {
            std::fs::create_dir_all(root.join(rel)).unwrap();
        }
        for (rel, text) in files {
            write(&root, rel, text);
        }
        let record = dir.join("record.txt");
        let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
        recipe.args = mock_args();
        recipe.env.insert("SCODE_MOCK_LSP".into(), script.into());
        recipe.env.insert(
            "SCODE_MOCK_RECORD".into(),
            record.to_string_lossy().into_owned().into(),
        );
        recipe
            .env
            .insert("SCODE_MOCK_WILLRENAME_MS".into(), "1500".into());
        let mut recipes = Recipes::empty();
        recipes.upsert(recipe);
        let app = Arc::new(
            App::new(AppConfig::with_storage_root(storage).with_recipes(recipes)).expect("app"),
        );
        Mock { app, root, record }
    }

    fn wait_ready(app: &App, doc: DocHandle) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.diagnostics(doc).is_empty() {
            assert!(Instant::now() < deadline, "diagnostics never arrived");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    struct Opened {
        result: Result<DocHandle, ErrorCode>,
        at: Instant,
    }

    fn open_inside_the_window(
        app: &Arc<App>,
        project: ProjectHandle,
        record: &Path,
        target: &Path,
        content: Option<&'static str>,
    ) -> mpsc::Receiver<Opened> {
        let (tx, rx) = mpsc::channel();
        let app = Arc::clone(app);
        let record = record.to_path_buf();
        let target = target.to_path_buf();
        std::thread::spawn(move || {
            assert!(
                wait_for_record(&record, "method=willRenameFiles", Duration::from_secs(10)),
                "the mock never saw willRenameFiles"
            );
            if let Some(content) = content {
                std::fs::create_dir_all(target.parent().unwrap()).unwrap();
                std::fs::write(&target, content).unwrap();
            }
            let result = app.open_document(project, &target).map_err(|e| e.code);
            let _ = tx.send(Opened {
                result,
                at: Instant::now(),
            });
        });
        rx
    }

    fn refuse_name(
        refused: &Result<RenameReport, (ErrorCode, String)>,
        returned: Instant,
        opened: &Opened,
        name: &str,
    ) -> DocHandle {
        assert!(
            opened.at < returned,
            "{name}: the target was not opened inside the willRenameFiles window"
        );
        assert_eq!(
            refused.as_ref().err().map(|(code, _)| *code),
            Some(ErrorCode::Conflict),
            "{name}: W80-03: a document opened at the rename target inside the willRenameFiles window must refuse the rename: {refused:?}"
        );
        assert!(
            refused
                .as_ref()
                .err()
                .is_some_and(|(_, message)| message.contains(name)),
            "{name}: the refusal names the blocking document: {refused:?}"
        );
        opened.result.expect("the target opened")
    }

    fn nothing_moved(record: &Path) {
        let record = read_record(record);
        assert!(record.contains("method=willRenameFiles"), "{record}");
        assert!(
            !record.contains("method=didRenameFiles"),
            "a refused rename notifies no server: {record}"
        );
    }

    #[test]
    fn w81_rename_file_refuses_when_a_document_is_opened_at_the_target_inside_the_willrename_window()
     {
        let m = mock_fixture(
            "window",
            "default",
            &[],
            &[("main.rs", "fn main() {}\n"), ("lib.rs", "fn lib() {}\n")],
        );
        let (main, lib) = (m.root.join("main.rs"), m.root.join("lib.rs"));
        let project = m
            .app
            .open_project(&m.root, TrustDecision::Trusted)
            .expect("open trusted");
        let main_doc = m.app.open_document(project, &main).expect("open main");
        wait_ready(&m.app, main_doc);
        let opener = open_inside_the_window(&m.app, project, &m.record, &lib, None);
        let started = Instant::now();
        let refused = m
            .app
            .rename_file(project, &main, &lib)
            .map_err(|e| (e.code, e.message.clone()));
        let returned = Instant::now();
        assert!(
            returned.duration_since(started) >= Duration::from_millis(1400),
            "the server round trip was not the slow one: {refused:?}"
        );
        let lib_doc = refuse_name(
            &refused,
            returned,
            &opener.recv().expect("the opener reports"),
            "lib.rs",
        );
        assert_eq!(
            (disk(&main), disk(&lib)),
            ("fn main() {}\n".to_string(), "fn lib() {}\n".to_string()),
            "nothing moves on refusal"
        );
        nothing_moved(&m.record);
        expect(
            &m.app,
            main_doc,
            &main,
            ConflictView::Clean,
            "fn main() {}\n",
            false,
            "the source",
        );
        expect(
            &m.app,
            lib_doc,
            &lib,
            ConflictView::Clean,
            "fn lib() {}\n",
            false,
            "the document opened inside the window",
        );
        assert_eq!(docs_at(&m.app, project, &main), vec![main_doc]);
        assert_eq!(docs_at(&m.app, project, &lib), vec![lib_doc]);
        assert_eq!(shared_path(&m.app, project), None);
        let saved = m
            .app
            .save_document(lib_doc)
            .map(|r| r.path)
            .map_err(|e| e.code);
        assert_eq!(saved, Ok(lib.clone()));
        assert_eq!(
            disk(&lib),
            "fn lib() {}\n",
            "no stale bytes over the moved file"
        );
        let _ = m.app.close_project(project, DirtyPolicy::Discard);
    }

    #[test]
    fn w81_rename_file_rolls_the_willrename_plan_back_when_it_refuses_the_target_opened_in_the_window()
     {
        let m = mock_fixture(
            "plan",
            "will_rename_edit",
            &[],
            &[("main.rs", "fn main() {}\n"), ("lib.rs", "fn lib() {}\n")],
        );
        let (main, lib) = (m.root.join("main.rs"), m.root.join("lib.rs"));
        let project = m
            .app
            .open_project(&m.root, TrustDecision::Trusted)
            .expect("open trusted");
        let main_doc = m.app.open_document(project, &main).expect("open main");
        wait_ready(&m.app, main_doc);
        let opener = open_inside_the_window(&m.app, project, &m.record, &lib, None);
        let started = Instant::now();
        let refused = m
            .app
            .rename_file(project, &main, &lib)
            .map_err(|e| (e.code, e.message.clone()));
        let returned = Instant::now();
        assert!(
            returned.duration_since(started) >= Duration::from_millis(1400),
            "the server round trip was not the slow one: {refused:?}"
        );
        let lib_doc = refuse_name(
            &refused,
            returned,
            &opener.recv().expect("the opener reports"),
            "lib.rs",
        );
        assert_eq!(
            (disk(&main), disk(&lib)),
            ("fn main() {}\n".to_string(), "fn lib() {}\n".to_string()),
            "nothing moves on refusal"
        );
        nothing_moved(&m.record);
        expect(
            &m.app,
            main_doc,
            &main,
            ConflictView::Clean,
            "fn main() {}\n",
            false,
            "the source mirror: the applied plan is rolled back",
        );
        expect(
            &m.app,
            lib_doc,
            &lib,
            ConflictView::Clean,
            "fn lib() {}\n",
            false,
            "the document opened inside the window: the applied plan is rolled back",
        );
        assert_eq!(shared_path(&m.app, project), None);
        let _ = m.app.close_project(project, DirtyPolicy::Discard);
    }

    #[test]
    fn w81_rename_file_of_a_folder_refuses_when_a_document_is_opened_under_the_target_inside_the_willrename_window()
     {
        let m = mock_fixture(
            "folder",
            "default",
            &["sub2"],
            &[("sub/main.rs", "fn main() {}\n")],
        );
        let (sub, sub2) = (m.root.join("sub"), m.root.join("sub2"));
        let lib = sub2.join("lib.rs");
        let project = m
            .app
            .open_project(&m.root, TrustDecision::Trusted)
            .expect("open trusted");
        let main_doc = m
            .app
            .open_document(project, &sub.join("main.rs"))
            .expect("open main");
        wait_ready(&m.app, main_doc);
        let opener =
            open_inside_the_window(&m.app, project, &m.record, &lib, Some("fn lib() {}\n"));
        let refused = m
            .app
            .rename_file(project, &sub, &sub2)
            .map_err(|e| (e.code, e.message.clone()));
        let returned = Instant::now();
        let lib_doc = refuse_name(
            &refused,
            returned,
            &opener.recv().expect("the opener reports"),
            "lib.rs",
        );
        assert!(sub.is_dir(), "the folder stays");
        assert_eq!(
            (disk(&sub.join("main.rs")), disk(&lib)),
            ("fn main() {}\n".to_string(), "fn lib() {}\n".to_string()),
            "nothing moves on refusal"
        );
        nothing_moved(&m.record);
        expect(
            &m.app,
            main_doc,
            &sub.join("main.rs"),
            ConflictView::Clean,
            "fn main() {}\n",
            false,
            "the source",
        );
        expect(
            &m.app,
            lib_doc,
            &lib,
            ConflictView::Clean,
            "fn lib() {}\n",
            false,
            "the document opened under the target inside the window",
        );
        assert_eq!(shared_path(&m.app, project), None);
        let _ = m.app.close_project(project, DirtyPolicy::Discard);
    }

    #[test]
    #[ignore = "timing: cargo test -p scode-app --lib w81_perf -- --ignored --nocapture"]
    fn w81_perf_rename_file_of_a_folder_with_500_open_documents() {
        let names: Vec<String> = (0..500).map(|i| format!("{i:04}.txt")).collect();
        let files: Vec<(String, &str)> = names
            .iter()
            .map(|name| (format!("sub/{name}"), "X\n"))
            .collect();
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(rel, text)| (rel.as_str(), *text))
            .collect();
        let (app, root, project) = fixture(&files);
        let (sub, sub2) = (root.join("sub"), root.join("sub2"));
        let docs: Vec<DocHandle> = names
            .iter()
            .map(|name| open(&app, project, &sub.join(name), None))
            .collect();
        let started = Instant::now();
        let report = app
            .rename_file(project, &sub, &sub2)
            .expect("the folder rename");
        let took = started.elapsed();
        println!("rename_file of a folder carrying 500 open documents: {took:?}");
        assert_eq!(report.to.as_deref(), Some(sub2.as_path()));
        assert!(
            docs.iter()
                .zip(&names)
                .all(|(doc, name)| app.document(*doc).unwrap().path == sub2.join(name))
        );
        let _ = app.close_project(project, DirtyPolicy::Discard);
    }

    #[test]
    fn w81_rename_file_with_a_slow_willrename_and_nothing_opened_at_the_target_completes() {
        let m = mock_fixture(
            "slow",
            "default",
            &[],
            &[("main.rs", "fn main() {}\n"), ("lib.rs", "fn lib() {}\n")],
        );
        let (main, lib) = (m.root.join("main.rs"), m.root.join("lib.rs"));
        let project = m
            .app
            .open_project(&m.root, TrustDecision::Trusted)
            .expect("open trusted");
        let main_doc = m.app.open_document(project, &main).expect("open main");
        wait_ready(&m.app, main_doc);
        let started = Instant::now();
        let report = m
            .app
            .rename_file(project, &main, &lib)
            .expect("the rename completes");
        assert!(
            started.elapsed() >= Duration::from_millis(1400),
            "the server round trip was not the slow one"
        );
        assert_eq!(report.to.as_deref(), Some(lib.as_path()));
        assert!(!main.exists());
        assert_eq!(disk(&lib), "fn main() {}\n");
        expect(
            &m.app,
            main_doc,
            &lib,
            ConflictView::Clean,
            "fn main() {}\n",
            false,
            "the renamed document",
        );
        assert_eq!(docs_at(&m.app, project, &lib), vec![main_doc]);
        assert_eq!(shared_path(&m.app, project), None);
        assert!(read_record(&m.record).contains("method=didRenameFiles"));
        let _ = m.app.close_project(project, DirtyPolicy::Discard);
    }
}

#[cfg(test)]
mod w87_tests {
    use super::*;
    use crate::AppConfig;
    use scode_lsp::mock_server::{mock_args, mock_exe, read_record};
    use scode_lsp::router::{Recipe, Recipes};
    use scode_workspace::Encoding;
    use std::time::Instant;

    const MAIN: &str = "fn main() {}\n";
    const LIB: &str = "fn lib() {}\n";

    type State = (
        PathBuf,
        scode_proto::Revision,
        bool,
        ConflictView,
        Option<PathBuf>,
        String,
    );

    struct Fixture {
        app: Arc<App>,
        root: PathBuf,
        project: ProjectHandle,
        record: PathBuf,
        main: PathBuf,
        lib: PathBuf,
        detached: DocHandle,
        keeper: DocHandle,
    }

    #[derive(Debug)]
    struct ServerTrace {
        initializers: usize,
        opens: Vec<String>,
    }

    impl ServerTrace {
        fn read(record: &Path) -> Self {
            let record = read_record(record);
            Self {
                initializers: record
                    .lines()
                    .filter(|line| *line == "frame method=initialize")
                    .count(),
                opens: record
                    .lines()
                    .filter_map(|line| line.strip_prefix("frame method=didOpen"))
                    .filter_map(|rest| rest.split_once(" uri="))
                    .map(|(_, uri)| uri.to_string())
                    .collect(),
            }
        }
    }

    pub(super) fn scratch_dir(label: &str) -> PathBuf {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"));
        let nanos = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = base.join(format!("w87-{label}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mock_recipes(record: &Path) -> Recipes {
        let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
        recipe.args = mock_args();
        recipe.env.insert("SCODE_MOCK_LSP".into(), "default".into());
        recipe.env.insert(
            "SCODE_MOCK_RECORD".into(),
            record.to_string_lossy().into_owned().into(),
        );
        let mut recipes = Recipes::empty();
        recipes.upsert(recipe);
        recipes
    }

    fn detach_like_the_batch_end_release(f: &Fixture) {
        std::fs::rename(&f.lib, &f.main).unwrap();
        let mut state = f.app.state.lock();
        let keeper = state
            .docs
            .get_mut(&f.keeper)
            .expect("the keeper stays open");
        keeper.path = f.main.clone();
        keeper.file_state.path = f.main.clone();
        let loser = state
            .docs
            .get_mut(&f.detached)
            .expect("the loser stays open");
        loser.detached_origin = Some(std::mem::take(&mut loser.path));
        loser.file_state.path = PathBuf::new();
        let (doc_id, project) = (loser.doc_id, loser.project);
        if let Some(client) = state.live_client(project) {
            let _ = client.close_document(doc_id);
        }
    }

    fn detached_fixture(label: &str, trusted: bool, mock: bool, main_read_only: bool) -> Fixture {
        let dir = scratch_dir(label);
        let (root, record) = (dir.join("proj"), dir.join("record.txt"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("main.rs"), MAIN).unwrap();
        std::fs::write(root.join("lib.rs"), LIB).unwrap();
        let config = AppConfig::with_storage_root(dir.join("storage"));
        let config = if mock {
            config.with_recipes(mock_recipes(&record))
        } else {
            config
        };
        let app = Arc::new(App::new(config).expect("app"));
        let decision = if trusted {
            TrustDecision::Trusted
        } else {
            TrustDecision::Untrusted
        };
        let project = app.open_project(&root, decision).expect("open project");
        let deadline = Instant::now() + Duration::from_secs(30);
        while app
            .state
            .lock()
            .projects
            .get(&project)
            .is_none_or(|proj| !proj.installer_done)
        {
            let _ = app.poll_events(Duration::from_millis(5));
            assert!(Instant::now() < deadline, "the installer never finished");
        }
        app.state
            .lock()
            .projects
            .get_mut(&project)
            .unwrap()
            .watcher
            .take();
        let (main, lib) = (root.join("main.rs"), root.join("lib.rs"));
        let detached = if main_read_only {
            app.open_document_read_only(&main)
                .expect("open main.rs read-only")
        } else {
            app.open_document(project, &main).expect("open main.rs")
        };
        let keeper = app.open_document(project, &lib).expect("open lib.rs");
        let f = Fixture {
            app,
            root,
            project,
            record,
            main,
            lib,
            detached,
            keeper,
        };
        detach_like_the_batch_end_release(&f);
        let info = f.app.document(f.detached).expect("the loser stays open");
        assert!(
            info.path.as_os_str().is_empty()
                && info.detached_origin.as_deref() == Some(f.main.as_path())
                && info.dirty
                && info.conflict == ConflictView::Clean
                && f.app.document_text(f.detached).unwrap() == MAIN,
            "fixture: the document of main.rs is detached: {info:?}"
        );
        f
    }

    fn wait_server(app: &App, record: &Path, ready: impl Fn(&ServerTrace) -> bool) -> ServerTrace {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let _ = app.poll_events(Duration::from_millis(20));
            let trace = ServerTrace::read(record);
            if ready(&trace) {
                std::thread::sleep(Duration::from_millis(300));
                let _ = app.poll_events(Duration::from_millis(20));
                return ServerTrace::read(record);
            }
            assert!(
                Instant::now() < deadline,
                "the mock server never got there: {trace:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn state_of(app: &App, doc: DocHandle) -> State {
        let info = app.document(doc).expect("the document stays open");
        (
            info.path,
            info.revision,
            info.dirty,
            info.conflict,
            info.detached_origin,
            app.document_text(doc).expect("text"),
        )
    }

    fn refusal(result: ScodeResult<impl std::fmt::Debug>) -> ScodeError {
        result.expect_err("refused")
    }

    fn names_the_former_path(err: &ScodeError, former: &str) -> bool {
        err.message.contains(former)
    }

    #[test]
    fn w87_an_lsp_restart_opens_the_projects_documents_in_the_fresh_server_and_never_the_detached_document()
     {
        let f = detached_fixture("restart", true, true, false);
        let before = wait_server(&f.app, &f.record, |trace| {
            trace.initializers >= 1 && trace.opens.len() >= 2
        });
        f.app
            .restart_lsp(f.project)
            .expect("restart the trusted project's server");
        let after = wait_server(&f.app, &f.record, |trace| {
            trace.initializers > before.initializers && trace.opens.len() > before.opens.len()
        });
        let opened: Vec<String> = after.opens[before.opens.len()..].to_vec();
        assert_eq!(
            opened,
            [path_to_file_uri(&f.main)],
            "the fresh server opens the project's live documents only: {after:?}"
        );
        let _ = f.app.close_project(f.project, DirtyPolicy::Discard);
    }

    #[test]
    fn w87_a_trust_change_opens_the_projects_documents_in_the_new_server_and_never_the_detached_document()
     {
        let f = detached_fixture("trust", false, true, false);
        let before = ServerTrace::read(&f.record);
        assert!(
            before.initializers == 0 && before.opens.is_empty(),
            "no server before the grant: {before:?}"
        );
        f.app.trust(&f.root, false).expect("grant trust");
        let after = wait_server(&f.app, &f.record, |trace| {
            trace.initializers >= 1 && !trace.opens.is_empty()
        });
        assert_eq!(
            after.opens,
            [path_to_file_uri(&f.main)],
            "the new server opens the project's live documents only: {after:?}"
        );
        let _ = f.app.close_project(f.project, DirtyPolicy::Discard);
    }

    #[test]
    fn w87_close_of_a_detached_document_refuses_under_prompt_and_save_all_naming_the_former_path_and_closes_under_discard()
     {
        let f = detached_fixture("close", false, false, false);
        let former = f.main.display().to_string();
        let (before, keeper) = (state_of(&f.app, f.detached), state_of(&f.app, f.keeper));
        for (policy, err) in [
            (
                DirtyPolicy::Prompt,
                refusal(
                    f.app
                        .close_document(f.project, f.detached, DirtyPolicy::Prompt),
                ),
            ),
            (
                DirtyPolicy::SaveAll,
                refusal(
                    f.app
                        .close_document(f.project, f.detached, DirtyPolicy::SaveAll),
                ),
            ),
        ] {
            assert_eq!(err.code, ErrorCode::Conflict, "{policy:?}: {err:?}");
            assert!(names_the_former_path(&err, &former), "{policy:?}: {err:?}");
        }
        assert_eq!(
            state_of(&f.app, f.detached),
            before,
            "the refusals change nothing"
        );
        f.app
            .close_document(f.project, f.detached, DirtyPolicy::Discard)
            .expect("discard closes it");
        assert!(f.app.document(f.detached).is_err());
        assert_eq!(state_of(&f.app, f.keeper), keeper);
    }

    #[test]
    fn w87_the_read_only_refusals_of_a_detached_read_only_document_name_its_former_path() {
        let f = detached_fixture("read-only", false, false, true);
        let former = f.main.display().to_string();
        for (what, err) in [
            ("save_document", refusal(f.app.save_document(f.detached))),
            (
                "save_as",
                refusal(
                    f.app
                        .save_as(f.project, f.detached, &f.root.join("new.rs"), false),
                ),
            ),
            (
                "close_document under SaveAll",
                refusal(
                    f.app
                        .close_document(f.project, f.detached, DirtyPolicy::SaveAll),
                ),
            ),
        ] {
            assert_eq!(err.code, ErrorCode::Permission, "{what}: {err:?}");
            assert!(names_the_former_path(&err, &former), "{what}: {err:?}");
        }
        assert!(!f.root.join("new.rs").exists());
    }

    #[test]
    fn w87_the_file_backed_features_refuse_a_detached_document_naming_its_former_path_and_leave_it_alone()
     {
        let f = detached_fixture("features", false, false, false);
        let former = f.main.display().to_string();
        let before = state_of(&f.app, f.detached);
        for (what, err) in [
            (
                "reopen_with_encoding",
                refusal(
                    f.app
                        .reopen_with_encoding(f.project, f.detached, Encoding::Utf8),
                ),
            ),
            (
                "restore_backup",
                refusal(f.app.restore_backup(f.project, f.detached)),
            ),
            (
                "discard_backup",
                refusal(f.app.discard_backup(f.project, f.detached)),
            ),
        ] {
            assert_eq!(err.code, ErrorCode::Conflict, "{what}: {err:?}");
            assert!(names_the_former_path(&err, &former), "{what}: {err:?}");
        }
        let disk = refusal(f.app.disk_text(f.project, f.detached));
        assert_eq!(disk.code, ErrorCode::NotFound, "disk_text: {disk:?}");
        assert!(names_the_former_path(&disk, &former), "disk_text: {disk:?}");
        assert_eq!(
            state_of(&f.app, f.detached),
            before,
            "the refusals change nothing"
        );
        let reopened = f
            .app
            .reopen_with_encoding(f.project, f.keeper, Encoding::Utf8)
            .expect("the keeper re-decodes from its file");
        assert_eq!(reopened, f.keeper);
        let info = f.app.document(f.keeper).expect("the keeper stays open");
        assert!(
            info.path == f.main && !info.dirty && f.app.document_text(f.keeper).unwrap() == LIB,
            "the control: {info:?}"
        );
    }
}

#[cfg(test)]
mod audit_v3_tests {
    use super::*;
    use crate::AppConfig;

    #[test]
    fn h2_save_as_utf8_rewrites_a_latin1_document_with_unmappable_characters() {
        let (app, root, project) = super::w81_tests::fixture(&[("latin1.txt", "caf\u{e9}\n")]);
        let path = root.join("latin1.txt");
        std::fs::write(&path, b"caf\xe9\n").unwrap();
        let doc = app.open_document(project, &path).unwrap();
        assert_eq!(
            app.document(doc).unwrap().encoding,
            scode_workspace::Encoding::Latin1
        );
        app.document_edited(doc, "caf\u{e9} \u{1F600}\n").unwrap();
        let refused = app.save_document(doc).unwrap_err();
        assert_eq!(refused.code, ErrorCode::Encoding);
        assert_eq!(std::fs::read(&path).unwrap(), b"caf\xe9\n");
        app.save_document_as_utf8(doc).unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            "caf\u{e9} \u{1F600}\n".as_bytes()
        );
        let info = app.document(doc).unwrap();
        assert_eq!(info.encoding, scode_workspace::Encoding::Utf8);
        assert!(!info.dirty);
    }

    #[test]
    fn low_revoke_trust_stops_language_servers_even_when_the_store_write_fails() {
        let dir = super::w81_tests::scratch_dir("revoke-write");
        let root = dir.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let fs = scode_workspace::FaultInjectingFs::failing(
            scode_workspace::LocalFs::with_trash_root(dir.join("trash")),
            scode_workspace::FaultStep::BeforeWrite,
        );
        let mut config = AppConfig::with_storage_root(dir.join("storage"));
        config.fs = Some(Arc::new(fs));
        let app = App::new(config).unwrap();
        let project = app.open_project(&root, TrustDecision::Trusted).unwrap();
        let state = app.state.lock();
        assert!(
            state.projects.get(&project).unwrap().trusted,
            "in-memory grant"
        );
        drop(state);
        let err = app.revoke_trust(&root).unwrap_err();
        assert_eq!(err.code, ErrorCode::Io, "{err}");
        assert!(!app.capabilities(&root).lsp);
        let state = app.state.lock();
        assert!(!state.projects.get(&project).unwrap().trusted);
    }
}
