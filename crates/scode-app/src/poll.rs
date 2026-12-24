//! `poll_events`: drains completed LSP requests (stale-checked),
//! queued lifecycle events, index readiness, watcher batches
//! (silent reload / conflict), diagnostics and LSP status.
//! One coalesced batch per call; never blocks past `timeout`.

use crate::state::{
    AppState, DocEntry, EncodingInfo, MovePrompt, SearchStreamMsg, external_write_without_reload,
};
use crate::types::{AppEvent, DocHandle, MoveCandidate, ProjectHandle, SearchHandle};
use crate::{App, canon, lsp_forward_delta};
use scode_index::IndexEventKind;
use scode_proto::{ChangeOrigin, ScodeError, ScodeResult};
use scode_workspace::{
    ConflictView, FileSystem, FsEvent, FsEventKind, IgnoreSet, WatchEvent, edge_hashes, hash_bytes,
};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use unicode_normalization::UnicodeNormalization;

/// Directory entries examined at most, per bounded move scan (W71 P-2).
pub(crate) const MOVE_SCAN_MAX_ENTRIES: usize = 2_000;
/// Levels below the project root descended at most, per bounded move scan.
pub(crate) const MOVE_SCAN_MAX_DEPTH: usize = 4;
pub(crate) const MOVE_SCAN_BUDGET: Duration = Duration::from_millis(50);

/// The three bounds of a bounded move scan (W71 P-2): whichever comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MoveScanBounds {
    pub entries: usize,
    pub depth: usize,
    pub budget: Duration,
}

/// The shipped bounds: 2 000 entries, 4 levels, 50 ms.
pub(crate) const MOVE_SCAN_BOUNDS: MoveScanBounds = MoveScanBounds {
    entries: MOVE_SCAN_MAX_ENTRIES,
    depth: MOVE_SCAN_MAX_DEPTH,
    budget: MOVE_SCAN_BUDGET,
};

const BARE_JETBRAINS_BACKUP_COMPONENTS: [&str; 4] =
    [".jb_old", ".jb_tmp", "___jb_old___", "___jb_tmp___"];

fn doc_info_conflict(entry: &DocEntry) -> ConflictView {
    entry.file_state.conflict()
}

fn mark_deleted_on_disk(entry: &mut DocEntry) {
    let was_deleted = entry.file_state.deleted;
    entry.file_state.deleted_on_disk();
    if !was_deleted {
        entry.file_state.consented = false;
    }
}

fn read_doc_bytes(state: &AppState, path: &Path) -> Option<Vec<u8>> {
    match state.fs.read(path, crate::project::MAX_DOC_BYTES) {
        Ok(b) => Some(b.as_slice().to_vec()),
        Err(_) => None,
    }
}

fn project_root(state: &AppState, project: ProjectHandle) -> PathBuf {
    state
        .projects
        .get(&project)
        .map(|project| project.root.clone())
        .unwrap_or_default()
}

fn path_within(path: &Path, ancestor: &Path) -> bool {
    path == ancestor || path.starts_with(ancestor)
}

fn default_ignored(root: &Path, path: &Path) -> bool {
    IgnoreSet::new(&[]).relative_to(root).is_ignored(path)
}

fn is_timestamp_suffix(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.bytes().all(|b| {
            b.is_ascii_digit()
                || matches!(
                    b,
                    b'-' | b'_' | b'.' | b':' | b'T' | b'Z' | b'+' | b't' | b'z'
                )
        })
        && text.bytes().filter(|b| b.is_ascii_digit()).count() >= 6
}

fn normalized_component(name: &str) -> String {
    name.nfc().flat_map(char::to_lowercase).collect()
}

fn backup_name_matches(source: &str, dest: &str) -> bool {
    if source.is_empty() || dest.is_empty() || source == dest {
        return false;
    }
    for marker in ["swp", "swo", "swoz", "swx"] {
        if dest == format!(".{source}.{marker}") {
            return true;
        }
    }
    if dest == format!(".#{source}#") || dest == format!("#{source}#") {
        return true;
    }
    if dest == format!("~{source}") {
        return true;
    }
    if ["___jb_old___", "___jb_tmp___"]
        .iter()
        .any(|marker| dest == format!("{source}{marker}"))
    {
        return true;
    }
    // why: JetBrains IDEs save by renaming the file to <name>___jb_old___ and the new file from <name>___jb_tmp___ (directories .jb_old*/.jb_tmp*), so following either parks the document on the stale copy.
    if [".jb_old", ".jb_tmp"].iter().any(|marker| {
        dest.strip_prefix(marker)
            .is_some_and(|rest| rest == source || rest.strip_prefix("___") == Some(source))
    }) {
        return true;
    }
    let Some(rest) = dest.strip_prefix(source) else {
        return false;
    };
    if matches!(
        rest,
        "~" | "~~" | ".swp" | ".swo" | ".swoz" | ".swx" | ".bak" | ".orig" | ".bak~"
    ) {
        return true;
    }
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if let Some(nums) = rest.strip_prefix(".~").and_then(|r| r.strip_suffix('~'))
        && digits(nums)
    {
        return true;
    }
    if let Some(nums) = rest.strip_prefix('.').and_then(|r| r.strip_suffix('~'))
        && digits(nums)
    {
        return true;
    }
    for marker in [".bak", ".orig"] {
        if let Some(tail) = rest.strip_prefix(marker) {
            if tail.is_empty() {
                return true;
            }
            if let Some(ts) = tail.strip_prefix(['.', '~', '-', '_'])
                && (is_timestamp_suffix(ts) || digits(ts))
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

fn relative_components<'a>(root: &Path, path: &'a Path) -> impl Iterator<Item = &'a OsStr> + 'a {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|component| component.as_os_str())
}

// why: Emacs backup-by-copying:nil and Vim backupcopy=auto save by renaming the original to a backup and writing a new file at the original name.
fn backup_destination(root: &Path, source: &Path, dest: &Path) -> bool {
    let source_names: Vec<String> = relative_components(root, source)
        .filter_map(|component| component.to_str())
        .map(normalized_component)
        .collect();
    relative_components(root, dest).any(|component| {
        let Some(name) = component.to_str() else {
            return false;
        };
        let name = normalized_component(name);
        if source_names.contains(&name) {
            return false;
        }
        if BARE_JETBRAINS_BACKUP_COMPONENTS.contains(&name.as_str()) {
            return true;
        }
        source_names
            .iter()
            .any(|source_name| backup_name_matches(source_name, &name))
            || emacs_backup_directory_component(&source_names, &name)
    })
}

// why: Emacs `backup-directory-alist` names a backup after the file's whole path with `!` for every `/` (`!home!u!p!f.txt~`), so that component does not start with the source name.
fn emacs_backup_directory_component(source_names: &[String], name: &str) -> bool {
    name.rsplit_once('!').is_some_and(|(_, tail)| {
        source_names
            .iter()
            .any(|source_name| backup_name_matches(source_name, tail))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ContentKey {
    pub hash: u64,
    pub len: Option<u64>,
    pub head: u64,
    pub tail: u64,
}

impl ContentKey {
    fn matches(&self, hash: u64, len: u64) -> bool {
        self.hash == hash && self.len.is_none_or(|known| known == len)
    }

    fn may_match(&self, len: u64) -> bool {
        self.len.is_none_or(|known| known == len)
    }

    fn edges_known(&self) -> bool {
        self.head != 0 || self.tail != 0
    }

    fn edges_match(&self, head: u64, tail: u64) -> bool {
        self.head == head && self.tail == tail
    }
}

impl ContentKey {
    fn of_entry(entry: &DocEntry) -> Self {
        Self {
            hash: entry.file_state.disk_hash,
            len: entry.file_state.disk_len,
            head: entry.file_state.disk_edges.0,
            tail: entry.file_state.disk_edges.1,
        }
    }
}

/// Outcome of one bounded move scan: for every requested content key
/// (by index) the paths carrying it, plus the bounds that were hit.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct MoveScan {
    pub matches: Vec<(usize, PathBuf)>,
    pub entries_visited: usize,
    pub truncated: bool,
    pub depth_limited: bool,
}

enum CandidateRead {
    Hash(u64),
    Different,
    Expired,
}

fn read_candidate(
    fs: &dyn FileSystem,
    path: &Path,
    len: u64,
    keys: &[ContentKey],
    deadline: Instant,
) -> CandidateRead {
    if len > crate::project::MAX_DOC_BYTES as u64 {
        return CandidateRead::Different;
    }
    let edge = len.min(scode_workspace::IDENTITY_EDGE_BYTES as u64);
    let Ok(edge_len) = usize::try_from(edge) else {
        return CandidateRead::Different;
    };
    let Ok(head) = fs.read_range(path, 0, edge_len) else {
        return CandidateRead::Different;
    };
    if head.len() != edge_len {
        return CandidateRead::Different;
    }
    let head_hash = hash_bytes(&head);
    if edge == len {
        return if keys.iter().any(|key| key.matches(head_hash, len)) {
            CandidateRead::Hash(head_hash)
        } else {
            CandidateRead::Different
        };
    }
    let tail_start = len - edge;
    let Ok(tail) = fs.read_range(path, tail_start, edge_len) else {
        return CandidateRead::Different;
    };
    if tail.len() != edge_len {
        return CandidateRead::Different;
    }
    let tail_hash = hash_bytes(&tail);
    let keys_needing_full_read: Vec<&ContentKey> =
        keys.iter().filter(|key| key.may_match(len)).collect();
    let unknown_edges = keys_needing_full_read.iter().any(|key| !key.edges_known());
    if !unknown_edges
        && !keys_needing_full_read
            .iter()
            .any(|key| key.edges_match(head_hash, tail_hash))
    {
        return CandidateRead::Different;
    }
    let mut hasher = scode_workspace::Fnv1a64::new();
    let mut offset = 0u64;
    while offset < len {
        if Instant::now() >= deadline {
            return CandidateRead::Expired;
        }
        let want = usize::try_from((len - offset).min(scode_workspace::READ_CHUNK_BYTES as u64))
            .unwrap_or(scode_workspace::READ_CHUNK_BYTES);
        let Ok(chunk) = fs.read_range(path, offset, want) else {
            return CandidateRead::Different;
        };
        if chunk.is_empty() {
            break;
        }
        offset += chunk.len() as u64;
        hasher.write(&chunk);
    }
    if offset != len {
        return CandidateRead::Different;
    }
    let hash = hasher.finish();
    if keys.iter().any(|key| key.matches(hash, len)) {
        CandidateRead::Hash(hash)
    } else {
        CandidateRead::Different
    }
}

pub(crate) fn scan_move_candidates(
    fs: &dyn FileSystem,
    root: &Path,
    prefer: &[PathBuf],
    keys: &[ContentKey],
    ignore: &IgnoreSet,
    bounds: MoveScanBounds,
) -> MoveScan {
    let MoveScanBounds {
        entries: max_entries,
        depth: max_depth,
        budget,
    } = bounds;
    let mut scan = MoveScan::default();
    if keys.is_empty() {
        return scan;
    }
    let deadline = Instant::now() + budget;
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for dir in prefer {
        let Ok(rel) = dir.strip_prefix(root) else {
            continue;
        };
        let depth = rel.components().count();
        if depth >= max_depth {
            scan.depth_limited = true;
            continue;
        }
        if seen.insert(dir.clone()) {
            queue.push_back((dir.clone(), depth));
        }
    }
    let root = root.to_path_buf();
    if seen.insert(root.clone()) {
        queue.push_back((root, 0usize));
    }
    while let Some((dir, depth)) = queue.pop_front() {
        if depth >= max_depth {
            scan.depth_limited = true;
            continue;
        }
        let remaining = max_entries.saturating_sub(scan.entries_visited);
        if remaining == 0 {
            scan.truncated = true;
            break;
        }
        let Ok(listing) = fs.read_dir_bounded(&dir, remaining) else {
            continue;
        };
        for entry in &listing.entries {
            if scan.entries_visited >= max_entries {
                scan.truncated = true;
                break;
            }
            if Instant::now() >= deadline {
                scan.truncated = true;
                break;
            }
            scan.entries_visited += 1;
            if entry.is_symlink || ignore.is_ignored(&entry.path) {
                continue;
            }
            if entry.is_dir {
                if seen.insert(entry.path.clone()) {
                    queue.push_back((entry.path.clone(), depth + 1));
                }
                continue;
            }
            if !entry.is_file {
                continue;
            }
            let Ok(meta) = fs.metadata(&entry.path) else {
                continue;
            };
            if !keys.iter().any(|key| key.may_match(meta.len)) {
                continue;
            }
            match read_candidate(fs, &entry.path, meta.len, keys, deadline) {
                CandidateRead::Hash(hash) => {
                    for (index, key) in keys.iter().enumerate() {
                        if key.matches(hash, meta.len) {
                            scan.matches.push((index, entry.path.clone()));
                        }
                    }
                }
                CandidateRead::Different => {}
                CandidateRead::Expired => {
                    scan.truncated = true;
                    return scan;
                }
            }
        }
        if listing.truncated && scan.entries_visited >= max_entries {
            scan.truncated = true;
        }
    }
    scan
}

fn sort_move_candidates(candidates: &mut [MoveCandidate]) {
    candidates.sort_by(|a, b| {
        b.is_dir_parent_same
            .cmp(&a.is_dir_parent_same)
            .then_with(|| a.path.cmp(&b.path))
    });
}

#[derive(Clone, Debug)]
pub(crate) struct ScanDoc {
    pub doc: DocHandle,
    pub path: PathBuf,
    pub key: ContentKey,
}

#[derive(Clone, Debug)]
struct ScanSnapshot {
    project: ProjectHandle,
    root: PathBuf,
    revision: Option<u64>,
}

impl ScanSnapshot {
    fn take(state: &AppState, project: ProjectHandle) -> Self {
        Self {
            project,
            root: project_root(state, project),
            revision: state
                .projects
                .get(&project)
                .and_then(|proj| proj.watcher.as_ref())
                .map(|watcher| watcher.revision()),
        }
    }
}

fn scan_docs(fs: &dyn FileSystem, snapshot: &ScanSnapshot, docs: &[ScanDoc]) -> ScanResult {
    if docs.is_empty() {
        return ScanResult::default();
    }
    let prefer: Vec<PathBuf> = docs
        .iter()
        .filter_map(|doc| doc.path.parent().map(Path::to_path_buf))
        .collect();
    let keys: Vec<ContentKey> = docs.iter().map(|doc| doc.key).collect();
    let scan = scan_move_candidates(
        fs,
        &snapshot.root,
        &prefer,
        &keys,
        &IgnoreSet::new(&[]),
        MOVE_SCAN_BOUNDS,
    );
    let mut per_doc: HashMap<DocHandle, Vec<MoveCandidate>> = HashMap::new();
    for (index, path) in scan.matches {
        let doc = &docs[index];
        if path == doc.path || backup_destination(&snapshot.root, &doc.path, &path) {
            continue;
        }
        per_doc.entry(doc.doc).or_default().push(MoveCandidate {
            is_dir_parent_same: path.parent() == doc.path.parent(),
            path,
        });
    }
    let candidates: Vec<(DocHandle, Vec<MoveCandidate>)> = docs
        .iter()
        .map(|doc| {
            let mut list = per_doc.remove(&doc.doc).unwrap_or_default();
            sort_move_candidates(&mut list);
            (doc.doc, list)
        })
        .collect();
    ScanResult {
        candidates,
        scanned: true,
    }
}

#[derive(Debug, Default)]
struct ScanResult {
    candidates: Vec<(DocHandle, Vec<MoveCandidate>)>,
    scanned: bool,
}

impl ScanResult {
    fn list(&self, doc: DocHandle) -> Option<&[MoveCandidate]> {
        self.candidates
            .iter()
            .find(|(handle, _)| *handle == doc)
            .map(|(_, list)| list.as_slice())
    }
}

fn record_scan(state: &mut AppState, project: ProjectHandle, revision: Option<u64>) {
    if let Some(proj) = state.projects.get_mut(&project) {
        proj.move_scans = proj.move_scans.saturating_add(1);
        proj.move_scan_revision = revision;
        proj.move_scan_at = Some(Instant::now());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Touch {
    Observe,
    Remove,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DocStamp {
    path: PathBuf,
    mirror_rev: u64,
    saved_rev: u64,
    disk_rev: u64,
    disk_hash: u64,
    deleted: bool,
    consented: bool,
}

impl DocStamp {
    fn of_entry(entry: &DocEntry) -> Self {
        Self {
            path: entry.path.clone(),
            mirror_rev: entry.file_state.mirror_rev,
            saved_rev: entry.file_state.saved_rev,
            disk_rev: entry.file_state.disk_rev,
            disk_hash: entry.file_state.disk_hash,
            deleted: entry.file_state.deleted,
            consented: entry.file_state.consented,
        }
    }
}

#[derive(Clone, Debug)]
struct TouchedDoc {
    doc: DocHandle,
    path: PathBuf,
    stamp: DocStamp,
    key: ContentKey,
    touch: Touch,
    first: bool,
    live: bool,
    held: bool,
}

pub(crate) struct FsBatchWork {
    snapshot: ScanSnapshot,
    fs: std::sync::Arc<dyn FileSystem>,
    touched: Vec<TouchedDoc>,
    reoffer: Vec<ScanDoc>,
    removed_events: Vec<(PathBuf, Vec<DocHandle>)>,
    tails: Vec<(DocHandle, PathBuf, PathBuf)>,
    repathed_any: bool,
}

impl FsBatchWork {
    fn plan(
        state: &mut AppState,
        project: ProjectHandle,
        touched: &[(DocHandle, Touch)],
        reoffer: &[DocHandle],
        removed_events: Vec<(PathBuf, Vec<DocHandle>)>,
        tails: Vec<(DocHandle, PathBuf, PathBuf)>,
        repathed_any: bool,
    ) -> Option<Self> {
        let snapshot = ScanSnapshot::take(state, project);
        let fs = state.fs.clone();
        let touched: Vec<TouchedDoc> = touched
            .iter()
            .filter_map(|(doc, touch)| {
                let entry = state.docs.get(doc)?;
                Some(TouchedDoc {
                    doc: *doc,
                    path: entry.path.clone(),
                    stamp: DocStamp::of_entry(entry),
                    key: ContentKey::of_entry(entry),
                    touch: *touch,
                    first: matches!(entry.move_prompt, MovePrompt::None),
                    live: live_offer(entry),
                    held: matches!(entry.move_prompt, MovePrompt::Held),
                })
            })
            .collect();
        let reoffer: Vec<ScanDoc> = reoffer
            .iter()
            .filter_map(|doc| {
                let entry = state.docs.get(doc)?;
                Some(ScanDoc {
                    doc: *doc,
                    path: entry.path.clone(),
                    key: ContentKey::of_entry(entry),
                })
            })
            .collect();
        if touched.is_empty() && reoffer.is_empty() && tails.is_empty() {
            return None;
        }
        Some(Self {
            snapshot,
            fs,
            touched,
            reoffer,
            removed_events,
            tails,
            repathed_any,
        })
    }

    fn resolve(self) -> FsBatchResolved {
        let mut present: Vec<(TouchedDoc, Vec<u8>)> = Vec::new();
        let mut missing: Vec<TouchedDoc> = Vec::new();
        for doc in self.touched {
            match self.fs.read(&doc.path, crate::project::MAX_DOC_BYTES) {
                Ok(bytes) => present.push((doc, bytes.as_slice().to_vec())),
                Err(_) => missing.push(doc),
            }
        }
        let mut scan_set: Vec<ScanDoc> = Vec::new();
        let mut scanned: HashSet<DocHandle> = HashSet::new();
        for doc in self.reoffer.iter().cloned().chain(
            missing
                .iter()
                .filter(|doc| doc.first || doc.live || doc.held)
                .map(|doc| ScanDoc {
                    doc: doc.doc,
                    path: doc.path.clone(),
                    key: doc.key,
                }),
        ) {
            if scanned.insert(doc.doc) {
                scan_set.push(doc);
            }
        }
        let scan = scan_docs(self.fs.as_ref(), &self.snapshot, &scan_set);
        FsBatchResolved {
            snapshot: self.snapshot,
            present,
            missing,
            reoffer: self.reoffer,
            removed_events: self.removed_events,
            tails: self.tails,
            repathed_any: self.repathed_any,
            scan,
        }
    }
}

pub(crate) struct FsBatchResolved {
    snapshot: ScanSnapshot,
    present: Vec<(TouchedDoc, Vec<u8>)>,
    missing: Vec<TouchedDoc>,
    reoffer: Vec<ScanDoc>,
    removed_events: Vec<(PathBuf, Vec<DocHandle>)>,
    tails: Vec<(DocHandle, PathBuf, PathBuf)>,
    repathed_any: bool,
    scan: ScanResult,
}

impl FsBatchResolved {
    fn apply(mut self, state: &mut AppState, out: &mut Vec<AppEvent>) -> usize {
        let project = self.snapshot.project;
        let root = self.snapshot.root.clone();
        let mut changed = 0usize;
        let mut present_docs: HashSet<DocHandle> = HashSet::new();
        let mut missing = std::mem::take(&mut self.missing);
        for (doc, bytes) in std::mem::take(&mut self.present) {
            let current = state
                .docs
                .get(&doc.doc)
                .filter(|entry| entry.path == doc.path)
                .map(DocStamp::of_entry);
            let Some(current) = current else {
                continue;
            };
            let bytes = if current == doc.stamp {
                Some(bytes)
            } else {
                read_doc_bytes(state, &doc.path)
            };
            match bytes {
                Some(bytes) => {
                    present_docs.insert(doc.doc);
                    observe_disk_bytes(state, doc.doc, &doc.path, bytes, out);
                }
                None => missing.push(doc),
            }
        }
        for (path, docs) in std::mem::take(&mut self.removed_events) {
            let all_present = docs.iter().all(|doc| {
                state
                    .docs
                    .get(doc)
                    .is_none_or(|entry| entry.is_detached() || present_docs.contains(doc))
            });
            if all_present {
                out.push(AppEvent::FileChanged {
                    project,
                    path: path.clone(),
                });
            }
        }
        if self.scan.scanned {
            record_scan(state, project, self.snapshot.revision);
        }
        let rescan_root = root.clone();
        for doc in missing {
            let current = state
                .docs
                .get(&doc.doc)
                .filter(|entry| entry.path == doc.path && !entry.is_detached())
                .map(|entry| (DocStamp::of_entry(entry), ContentKey::of_entry(entry)));
            let Some((current, key)) = current else {
                continue;
            };
            let key_current = key == doc.key;
            if current != doc.stamp
                && let Some(bytes) = read_doc_bytes(state, &doc.path)
            {
                observe_disk_bytes(state, doc.doc, &doc.path, bytes, out);
                continue;
            }
            crate::shared::drain_shared_doc_locked(state, doc.doc);
            let Some(entry) = state.docs.get_mut(&doc.doc) else {
                continue;
            };
            mark_deleted_on_disk(entry);
            let first = matches!(entry.move_prompt, MovePrompt::None);
            let held = matches!(entry.move_prompt, MovePrompt::Held);
            let live = live_offer(entry);
            let view = doc_info_conflict(entry);
            out.push(AppEvent::Conflict { doc: doc.doc, view });
            let list = if key_current {
                self.scan.list(doc.doc)
            } else {
                None
            };
            if first {
                let candidates = list.map(<[MoveCandidate]>::to_vec).unwrap_or_default();
                entry.move_prompt = MovePrompt::Offered(candidates.clone());
                out.push(AppEvent::MoveCandidates {
                    doc: doc.doc,
                    candidates,
                });
                changed += 1;
                out.push(AppEvent::RescanNeeded {
                    project,
                    root: rescan_root.clone(),
                });
            } else if held || live {
                let observe = doc.touch == Touch::Observe;
                reoffer(entry, list, &mut |event| out.push(event), &mut changed);
                if held || (live && observe) || !key_current {
                    out.push(AppEvent::RescanNeeded {
                        project,
                        root: rescan_root.clone(),
                    });
                }
            }
        }
        for doc in std::mem::take(&mut self.reoffer) {
            let Some(entry) = state.docs.get_mut(&doc.doc) else {
                continue;
            };
            if !entry.file_state.deleted
                || entry.path != doc.path
                || entry.file_state.consented
                || ContentKey::of_entry(entry) != doc.key
                || matches!(entry.move_prompt, MovePrompt::None | MovePrompt::Dismissed)
            {
                continue;
            }
            let held = matches!(entry.move_prompt, MovePrompt::Held);
            reoffer(
                entry,
                self.scan.list(doc.doc),
                &mut |event| out.push(event),
                &mut changed,
            );
            if held {
                out.push(AppEvent::RescanNeeded {
                    project,
                    root: rescan_root.clone(),
                });
            }
        }
        for (doc, old_path, new_path) in std::mem::take(&mut self.tails) {
            if state
                .docs
                .get(&doc)
                .is_some_and(|entry| entry.path == new_path)
            {
                repath_doc_tail(state, project, doc, &old_path, &new_path, out);
            }
        }
        if self.repathed_any {
            crate::persist_session_locked(state, project);
        }
        changed
    }
}

fn observe_disk_bytes(
    state: &mut AppState,
    doc: DocHandle,
    path: &Path,
    bytes: Vec<u8>,
    out: &mut Vec<AppEvent>,
) {
    let hash = hash_bytes(&bytes);
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let edges = edge_hashes(&bytes);
    let mtime = state.fs.metadata(path).ok().and_then(|m| m.modified);
    {
        let Some(entry) = state.docs.get_mut(&doc) else {
            return;
        };
        if hash == entry.file_state.disk_hash {
            if !entry.file_state.deleted {
                if entry.move_prompt != MovePrompt::None {
                    entry.move_prompt = MovePrompt::None;
                }
                return;
            }
            entry.file_state.deleted = false;
            entry.file_state.disk_mtime = mtime;
            entry.file_state.conflict = entry.file_state.disk_rev != entry.file_state.base_rev;
            entry.move_prompt = MovePrompt::None;
            let view = doc_info_conflict(entry);
            out.push(AppEvent::Conflict { doc, view });
            return;
        }
    }
    crate::shared::drain_shared_doc_locked(state, doc);
    let Some(entry) = state.docs.get_mut(&doc) else {
        return;
    };
    if entry.doc.is_dirty() {
        entry
            .file_state
            .external_write_observed_with_identity(hash, Some(len), edges, mtime);
        entry.file_state.deleted = false;
        entry.move_prompt = MovePrompt::None;
        out.push(AppEvent::Conflict {
            doc,
            view: ConflictView::ChangedOnDisk,
        });
        return;
    }
    // Same gate as open (M4): a clean file replaced by a binary or
    // something the router refuses is a conflict, never a reload.
    // An explicit encoding choice keeps decoding the new bytes.
    let gated = crate::project::open_gate(path, &bytes, entry.binary)
        .and_then(|()| crate::project::decode_for_entry(&entry.encoding, &bytes));
    let decoded = match gated {
        Ok(decoded) => decoded,
        Err(_) => {
            external_write_without_reload(entry, hash, Some(len), edges, mtime);
            entry.file_state.deleted = false;
            entry.move_prompt = MovePrompt::None;
            out.push(AppEvent::Conflict {
                doc,
                view: ConflictView::ChangedOnDisk,
            });
            return;
        }
    };
    let explicit = entry.encoding.explicit;
    entry.encoding = EncodingInfo::from_decoded(&decoded);
    entry.encoding.explicit = explicit;
    let pre_text = if entry.syntax.is_some() {
        entry.doc.text()
    } else {
        String::new()
    };
    let resync_text = entry.resync_text(&decoded.text, decoded.dominant_eol);
    let resync_result = entry
        .doc
        .resync(entry.doc_id, &resync_text, ChangeOrigin::ExternalReload);
    match resync_result {
        Ok(delta) => {
            if entry.syntax.is_some()
                && let Ok(ies) =
                    crate::features::input_edits_for_delta(&pre_text, delta.edits_slice())
                && let Some(syntax) = &mut entry.syntax
            {
                syntax.edited(&ies);
            }
            entry.syntax_stale = true;
            entry
                .file_state
                .external_write_observed_with_identity(hash, Some(len), edges, mtime);
            entry.file_state.deleted = false;
            entry.move_prompt = MovePrompt::None;
            entry.doc.mark_saved_current(delta.to);
            let rev = delta.to;
            let entry_ref = state.docs.get(&doc).expect("doc present");
            lsp_forward_delta(state, entry_ref, &delta);
            out.push(AppEvent::DocumentReloaded { doc, rev });
        }
        Err(_) => {
            external_write_without_reload(entry, hash, Some(len), edges, mtime);
            entry.file_state.deleted = false;
            entry.move_prompt = MovePrompt::None;
            out.push(AppEvent::Conflict {
                doc,
                view: ConflictView::ChangedOnDisk,
            });
        }
    }
}

fn unexplained_removals(
    state: &mut AppState,
    project: ProjectHandle,
    docs: &[DocHandle],
    out: &mut Vec<AppEvent>,
) -> bool {
    if docs.is_empty() {
        return false;
    }
    let touched: Vec<(DocHandle, Touch)> = docs.iter().map(|doc| (*doc, Touch::Remove)).collect();
    let Some(work) =
        FsBatchWork::plan(state, project, &touched, &[], Vec::new(), Vec::new(), false)
    else {
        return false;
    };
    let mut events = Vec::new();
    let changed = work.resolve().apply(state, &mut events);
    out.extend(events);
    changed > 0
}

fn doc_content_observed(
    state: &mut AppState,
    project: ProjectHandle,
    doc: DocHandle,
    path_c: &Path,
    out: &mut Vec<AppEvent>,
) {
    let Some(bytes) = read_doc_bytes(state, path_c) else {
        if unexplained_removals(state, project, &[doc], out) {
            out.push(AppEvent::RescanNeeded {
                project,
                root: project_root(state, project),
            });
        }
        return;
    };
    observe_disk_bytes(state, doc, path_c, bytes, out);
}

fn repath_doc_state(
    state: &mut AppState,
    project: ProjectHandle,
    doc: DocHandle,
    old_doc_path: &Path,
    new_doc_path: &Path,
) {
    if let Some(e) = state.docs.get_mut(&doc) {
        e.path = new_doc_path.to_path_buf();
        e.path_is_symlink = state
            .fs
            .metadata(new_doc_path)
            .is_ok_and(|meta| meta.is_symlink);
        e.file_state.path = new_doc_path.to_path_buf();
        e.clear_code_actions();
        e.backup = None;
        if !e.file_state.deleted {
            e.move_prompt = MovePrompt::None;
        }
    }
    if let Some(proj) = state.projects.get_mut(&project) {
        if proj
            .watcher
            .as_mut()
            .is_some_and(|w| w.only().is_some_and(|only| only != new_doc_path))
            && let Some(watcher) = proj.watcher.as_mut()
        {
            watcher.set_only(new_doc_path);
        }
        if proj.detached {
            proj.detached_file = Some(new_doc_path.to_path_buf());
        }
    }
    crate::state::refresh_readonly_path(state, old_doc_path);
    crate::state::refresh_readonly_path(state, new_doc_path);
}

fn repath_doc_tail(
    state: &mut AppState,
    project: ProjectHandle,
    doc: DocHandle,
    old_doc_path: &Path,
    new_doc_path: &Path,
    out: &mut Vec<AppEvent>,
) {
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

#[derive(Clone, Debug)]
struct BatchRename {
    from: PathBuf,
    to: PathBuf,
    group: usize,
    pending: bool,
    blocked: bool,
    announced: bool,
    cookie: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Carry {
    doc: DocHandle,
    pre_path: PathBuf,
    new_path: PathBuf,
    occupant: Option<DocHandle>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Backup,
    Outside,
    DeletedAtSource,
    Carry(Carry),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Planned {
    doc: DocHandle,
    pre_path: PathBuf,
    step: Step,
}

#[derive(Default)]
struct Admission {
    only: Vec<DocHandle>,
    trust: Vec<(DocHandle, DocHandle)>,
}

pub(crate) struct FsBatch {
    project: ProjectHandle,
    snapshot: Vec<(DocHandle, PathBuf)>,
    repathed: HashSet<DocHandle>,
    carried: HashMap<DocHandle, PathBuf>,
    renames: Vec<BatchRename>,
    arrivals: Vec<DocHandle>,
    touched: Vec<(DocHandle, Touch)>,
    touched_set: HashSet<DocHandle>,
    reoffer: Vec<DocHandle>,
    removed_events: Vec<(PathBuf, Vec<DocHandle>)>,
    tails: Vec<(DocHandle, PathBuf, PathBuf)>,
    repathed_any: bool,
    chunk_renames: HashMap<(PathBuf, PathBuf), (PathBuf, PathBuf)>,
    chunk_cookies: HashMap<(PathBuf, PathBuf), Option<u64>>,
    contested: HashSet<(PathBuf, PathBuf)>,
    group_at: HashMap<(PathBuf, PathBuf), (usize, usize)>,
    chunk_base: usize,
    chunk_seen: usize,
    carried_by: HashMap<DocHandle, usize>,
    rotated: bool,
    carried_over: bool,
    held_since: Option<Instant>,
}

#[derive(Default)]
struct Components {
    parent: Vec<usize>,
}

impl Components {
    fn find(&mut self, mut item: usize) -> usize {
        while self.parent[item] != item {
            let grandparent = self.parent[self.parent[item]];
            self.parent[item] = grandparent;
            item = grandparent;
        }
        item
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.parent[rb] = ra;
        }
    }
}

fn contested_renames(renames: &[(PathBuf, PathBuf)]) -> HashSet<(PathBuf, PathBuf)> {
    let mut named: HashMap<&Path, usize> = HashMap::new();
    for (from, to) in renames {
        *named.entry(from).or_default() += 1;
        *named.entry(to).or_default() += 1;
    }
    renames
        .iter()
        .filter(|(from, to)| {
            named.get(from.as_path()).is_some_and(|count| *count > 1)
                || named.get(to.as_path()).is_some_and(|count| *count > 1)
        })
        .cloned()
        .collect()
}

fn contest_groups(renames: &[(PathBuf, PathBuf)]) -> HashMap<(PathBuf, PathBuf), (usize, usize)> {
    let mut components = Components {
        parent: (0..renames.len()).collect(),
    };
    let mut first_named: HashMap<&Path, usize> = HashMap::new();
    for (index, (from, to)) in renames.iter().enumerate() {
        for path in [from, to] {
            match first_named.get(path.as_path()) {
                Some(other) => components.union(index, *other),
                None => {
                    first_named.insert(path, index);
                }
            }
        }
    }
    let mut span: Vec<(usize, usize)> = vec![(usize::MAX, 0); renames.len()];
    for index in 0..renames.len() {
        let root = components.find(index);
        span[root].0 = span[root].0.min(index);
        span[root].1 = span[root].1.max(index);
    }
    let last: HashMap<(PathBuf, PathBuf), (usize, usize)> = renames
        .iter()
        .enumerate()
        .map(|(index, pair)| {
            let root = components.find(index);
            (pair.clone(), span[root])
        })
        .collect();
    last
}

impl FsBatch {
    fn new(state: &AppState, project: ProjectHandle) -> Self {
        Self {
            project,
            snapshot: state
                .docs
                .values()
                .filter(|entry| entry.project == project)
                .map(|entry| (entry.handle, entry.path.clone()))
                .collect(),
            repathed: HashSet::new(),
            carried: HashMap::new(),
            renames: Vec::new(),
            arrivals: Vec::new(),
            touched: Vec::new(),
            touched_set: HashSet::new(),
            reoffer: Vec::new(),
            removed_events: Vec::new(),
            tails: Vec::new(),
            repathed_any: false,
            chunk_renames: HashMap::new(),
            chunk_cookies: HashMap::new(),
            contested: HashSet::new(),
            group_at: HashMap::new(),
            chunk_base: 0,
            chunk_seen: 0,
            carried_by: HashMap::new(),
            rotated: false,
            carried_over: false,
            held_since: None,
        }
    }

    fn enter_chunk(&mut self, events: &[FsEvent]) {
        self.chunk_renames.clear();
        self.chunk_cookies.clear();
        let mut renames = Vec::new();
        for event in events
            .iter()
            .filter(|event| event.kind == FsEventKind::Renamed)
        {
            let Some(old) = event.old_path.as_deref() else {
                continue;
            };
            let canonical = (canon(old), canon(&event.path));
            let key = (old.to_path_buf(), event.path.clone());
            self.chunk_renames.insert(key.clone(), canonical.clone());
            self.chunk_cookies.insert(key, event.cookie);
            renames.push(canonical);
        }
        self.contested = contested_renames(&renames);
        self.group_at = contest_groups(&renames);
        self.chunk_base = self.renames.len();
        self.chunk_seen = 0;
    }

    fn canonical_rename(&self, old: &Path, path: &Path) -> (PathBuf, PathBuf) {
        self.chunk_renames
            .get(&(old.to_path_buf(), path.to_path_buf()))
            .cloned()
            .unwrap_or_else(|| (canon(old), canon(path)))
    }

    fn carries_a_document(&self, state: &AppState, index: usize) -> bool {
        self.plan_rename(state, index).is_some_and(|plan| {
            plan.iter()
                .any(|planned| matches!(planned.step, Step::Carry(_)))
        })
    }

    fn touch(&mut self, doc: DocHandle, how: Touch) {
        if self.touched_set.insert(doc) {
            self.touched.push((doc, how));
        } else if how == Touch::Observe {
            for entry in self.touched.iter_mut() {
                if entry.0 == doc {
                    entry.1 = Touch::Observe;
                }
            }
        }
    }

    fn touch_as(&mut self, doc: DocHandle, how: Touch) {
        match self.touched.iter_mut().find(|(handle, _)| *handle == doc) {
            Some(entry) => entry.1 = how,
            None => {
                self.touched.push((doc, how));
                self.touched_set.insert(doc);
            }
        }
    }

    fn touch_remove(&mut self, doc: DocHandle) {
        self.touch_as(doc, Touch::Remove);
    }

    fn touches(&self, doc: DocHandle) -> bool {
        self.touched_set.contains(&doc)
            || self.repathed.contains(&doc)
            || self.reoffer.contains(&doc)
    }

    fn in_progress(state: &AppState, project: ProjectHandle) -> Option<&Self> {
        state.projects.get(&project)?.fs_batch.as_ref()
    }

    fn docs_at_or_under(state: &AppState, project: ProjectHandle, path: &Path) -> Vec<DocHandle> {
        let mut docs: Vec<(PathBuf, DocHandle)> = state
            .docs
            .values()
            .filter(|entry| {
                entry.project == project
                    && !entry.is_detached()
                    && (entry.path == path || entry.path.starts_with(path))
            })
            .map(|entry| (entry.path.clone(), entry.handle))
            .collect();
        docs.sort_by(|a, b| a.0.cmp(&b.0));
        docs.into_iter().map(|(_, doc)| doc).collect()
    }

    fn process(
        &mut self,
        state: &mut AppState,
        kind: FsEventKind,
        path: &Path,
        old_path: Option<&Path>,
        out: &mut Vec<AppEvent>,
    ) {
        let project = self.project;
        if kind == FsEventKind::Renamed {
            let Some(old) = old_path else {
                out.push(AppEvent::FileChanged {
                    project,
                    path: canon(path),
                });
                return;
            };
            let (from, path_c) = self.canonical_rename(old, path);
            self.admit_pending_chains(state, out);
            let index = self.renames.len();
            let deferred = self.contested.contains(&(from.clone(), path_c.clone()));
            let span = self.group_at.get(&(from.clone(), path_c.clone())).copied();
            let group = span.map_or(index, |(first, _)| self.chunk_base + first);
            let position = self.chunk_seen;
            self.chunk_seen += 1;
            let group_settled =
                span.is_some_and(|(first, last)| first < position && last == position);
            let cookie = self
                .chunk_cookies
                .get(&(old.to_path_buf(), path.to_path_buf()))
                .copied()
                .flatten();
            self.renames.push(BatchRename {
                from,
                to: path_c,
                group,
                pending: true,
                blocked: false,
                announced: false,
                cookie,
            });
            self.rotated = self.rotated || self.closes_rotation(index);
            if deferred && self.carries_a_document(state, index) {
                if group_settled {
                    self.settle_renames(state, out);
                }
                return;
            }
            self.renames[index].announced = true;
            if self.apply_rename(state, index, true, None, &[], out) {
                self.renames[index].pending = false;
            }
            if group_settled {
                self.settle_renames(state, out);
            }
            return;
        }
        let path_c = canon(path);
        let docs = docs_at_path(state, project, &path_c);
        match (kind, docs.is_empty()) {
            (FsEventKind::Created | FsEventKind::Modified, false) => {
                for doc in docs {
                    self.touch(doc, Touch::Observe);
                }
            }
            (FsEventKind::Created | FsEventKind::Modified, true) => {
                out.push(AppEvent::FileChanged {
                    project,
                    path: path_c,
                });
            }
            (FsEventKind::Removed, false) => {
                for doc in &docs {
                    self.touch(*doc, Touch::Remove);
                }
                self.removed_events.push((path_c, docs));
            }
            (FsEventKind::Removed, true) => {
                let descendants = Self::docs_at_or_under(state, project, &path_c);
                if descendants.is_empty() {
                    out.push(AppEvent::FileChanged {
                        project,
                        path: path_c,
                    });
                } else {
                    for doc in &descendants {
                        self.touch(*doc, Touch::Remove);
                    }
                    self.removed_events.push((path_c, descendants));
                }
            }
            (FsEventKind::Renamed, _) => {}
        }
    }

    fn rename_candidates(&self, state: &AppState, from: &Path) -> Vec<(DocHandle, PathBuf)> {
        let mut selected: Vec<(DocHandle, PathBuf)> = Vec::new();
        for (doc, pre_path) in &self.snapshot {
            if self.repathed.contains(doc) || !(pre_path == from || pre_path.starts_with(from)) {
                continue;
            }
            if let Some(entry) = state.docs.get(doc)
                && entry.path == *pre_path
                && !entry.is_detached()
            {
                selected.push((*doc, pre_path.clone()));
            }
        }
        for entry in state
            .docs
            .values()
            .filter(|entry| entry.project == self.project && self.repathed.contains(&entry.handle))
        {
            let Some(carried_on) = self.carried.get(&entry.handle) else {
                continue;
            };
            if entry.path.starts_with(from) && from != carried_on {
                selected.push((entry.handle, entry.path.clone()));
            }
        }
        selected.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.as_u64().cmp(&b.0.as_u64())));
        selected
    }

    fn plan_rename(&self, state: &AppState, index: usize) -> Option<Vec<Planned>> {
        let project = self.project;
        let BatchRename {
            from: old_c, to, ..
        } = &self.renames[index];
        let root = project_root(state, project);
        if root == *old_c || root.starts_with(old_c) {
            return None;
        }
        let refilled = self
            .renames
            .iter()
            .any(|rename| path_within(old_c, &rename.to));
        let mut plan = Vec::new();
        for (doc, pre_path) in self.rename_candidates(state, old_c) {
            let Some(entry) = state.docs.get(&doc) else {
                continue;
            };
            if entry.path != pre_path {
                continue;
            }
            let suffix = pre_path.strip_prefix(old_c).unwrap_or(Path::new(""));
            let new_path = if suffix.as_os_str().is_empty() {
                to.clone()
            } else {
                to.join(suffix)
            };
            if self.repathed.contains(&doc)
                && !self.continued_on_evidence(state, index, entry, &new_path, refilled)
            {
                continue;
            }
            let step = if backup_destination(&root, old_c, to)
                || backup_destination(&root, &pre_path, &new_path)
            {
                Step::Backup
            } else if !path_within(&new_path, &root) || default_ignored(&root, &new_path) {
                Step::Outside
            } else if entry.file_state.deleted && pre_path == *old_c {
                Step::DeletedAtSource
            } else {
                Step::Carry(Carry {
                    doc,
                    occupant: occupant_at(state, project, &new_path, doc),
                    pre_path: pre_path.clone(),
                    new_path,
                })
            };
            plan.push(Planned {
                doc,
                pre_path,
                step,
            });
        }
        if plan.is_empty()
            && let Some(planned) = self.moved_on_document(state, index)
        {
            plan.push(planned);
        }
        Some(plan)
    }

    // why: the debouncer orders a batch by kernel time, so a rename listed before the one that carried a document continues it only on the disk's evidence.
    fn continued_on_evidence(
        &self,
        state: &AppState,
        index: usize,
        entry: &DocEntry,
        new_path: &Path,
        refilled: bool,
    ) -> bool {
        let identity_of_entry =
            || identity_at(state.fs.as_ref(), new_path, &ContentKey::of_entry(entry));
        if self
            .carried_by
            .get(&entry.handle)
            .is_some_and(|by| *by > index)
        {
            return state.fs.metadata(&entry.path).is_err()
                && identity_of_entry() == Identity::Match;
        }
        if !refilled || state.fs.metadata(&entry.path).is_err() {
            return true;
        }
        !destination_holds_other_bytes(identity_of_entry())
    }

    fn moved_on_document(&self, state: &AppState, index: usize) -> Option<Planned> {
        let rename = &self.renames[index];
        let new_path = rename.to.clone();
        let root = project_root(state, self.project);
        if !self.rotated || !state.fs.metadata(&new_path).is_ok_and(|meta| meta.is_file) {
            return None;
        }
        let same_kernel_rename =
            |entry: &DocEntry| match (self.carried_by.get(&entry.handle), rename.cookie) {
                (Some(by), Some(cookie)) => self.renames[*by].cookie == Some(cookie),
                _ => false,
            };
        let moved: Vec<DocHandle> = state
            .docs
            .values()
            .filter(|entry| entry.project == self.project && !entry.is_detached())
            .filter(|entry| {
                self.carried_by
                    .get(&entry.handle)
                    .is_some_and(|by| *by < index)
                    && self
                        .carried
                        .get(&entry.handle)
                        .is_some_and(|carried_on| *carried_on != entry.path)
                    && !same_kernel_rename(entry)
                    && state.fs.metadata(&entry.path).is_err()
                    && identity_at(state.fs.as_ref(), &new_path, &ContentKey::of_entry(entry))
                        == Identity::Match
            })
            .map(|entry| entry.handle)
            .collect();
        let [doc] = moved.as_slice() else {
            return None;
        };
        let pre_path = state.docs.get(doc).map(|entry| entry.path.clone())?;
        let step = if backup_destination(&root, &pre_path, &new_path) {
            Step::Backup
        } else if !path_within(&new_path, &root) || default_ignored(&root, &new_path) {
            Step::Outside
        } else {
            Step::Carry(Carry {
                doc: *doc,
                occupant: occupant_at(state, self.project, &new_path, *doc),
                pre_path: pre_path.clone(),
                new_path,
            })
        };
        Some(Planned {
            doc: *doc,
            pre_path,
            step,
        })
    }

    fn closes_rotation(&self, start: usize) -> bool {
        let origin = &self.renames[start].from;
        let mut stack = vec![self.renames[start].to.clone()];
        let mut seen: HashSet<PathBuf> = HashSet::new();
        while let Some(at) = stack.pop() {
            if at == *origin {
                return true;
            }
            if seen.insert(at.clone()) {
                stack.extend(
                    self.renames
                        .iter()
                        .filter(|rename| rename.from == at)
                        .map(|rename| rename.to.clone()),
                );
            }
        }
        false
    }

    fn lone_rename(&self, index: usize) -> bool {
        let rename = &self.renames[index];
        self.renames.iter().enumerate().all(|(other, rename2)| {
            other == index
                || (rename2.from != rename.from
                    && rename2.from != rename.to
                    && rename2.to != rename.from
                    && rename2.to != rename.to)
        })
    }

    // why: notify-debouncer-full emits per queue deadline, so the two renames of one swap can arrive in consecutive emissions.
    fn carry_over(&mut self, state: &AppState) -> Option<Self> {
        if self.carried_over {
            return None;
        }
        let mut renames = Vec::new();
        let mut held: Vec<Option<DocHandle>> = Vec::new();
        for (index, rename) in self.renames.iter().enumerate() {
            if !rename.pending || !rename.blocked || !self.lone_rename(index) {
                continue;
            }
            let blocked: Vec<Carry> = self
                .plan_rename(state, index)
                .into_iter()
                .flatten()
                .filter_map(|planned| match planned.step {
                    Step::Carry(carry) if carry.occupant.is_some() => Some(carry),
                    _ => None,
                })
                .collect();
            if blocked.is_empty()
                || blocked
                    .iter()
                    .any(|carry| state.fs.metadata(&carry.pre_path).is_err())
            {
                continue;
            }
            renames.push(BatchRename {
                group: 0,
                ..rename.clone()
            });
            held.extend(
                blocked
                    .into_iter()
                    .flat_map(|carry| [Some(carry.doc), carry.occupant]),
            );
        }
        if renames.is_empty() {
            return None;
        }
        held.sort_by_key(|doc| doc.map_or(u64::MAX, DocHandle::as_u64));
        held.dedup();
        let mut over = Self::new(state, self.project);
        over.carried_over = true;
        over.held_since = Some(Instant::now());
        over.chunk_base = renames.len();
        over.renames = renames;
        for doc in held.into_iter().flatten() {
            if let Some(at) = self.touched.iter().position(|(touched, _)| *touched == doc) {
                over.touched.push(self.touched.remove(at));
                over.touched_set.insert(doc);
                self.touched_set.remove(&doc);
            }
        }
        Some(over)
    }

    fn held_past_window(&self) -> bool {
        self.carried_over
            && self
                .held_since
                .is_some_and(|since| since.elapsed() >= scode_workspace::watch::DEFAULT_DEBOUNCE)
    }

    fn apply_rename(
        &mut self,
        state: &mut AppState,
        index: usize,
        announce: bool,
        only: Option<&[DocHandle]>,
        trust: &[(DocHandle, DocHandle)],
        out: &mut Vec<AppEvent>,
    ) -> bool {
        let project = self.project;
        let BatchRename {
            from: old_c, to, ..
        } = self.renames[index].clone();
        let root = project_root(state, project);
        if root == old_c || root.starts_with(&old_c) {
            if announce {
                let docs: Vec<DocHandle> = state
                    .docs
                    .values()
                    .filter(|entry| entry.project == project)
                    .map(|entry| entry.handle)
                    .collect();
                for doc in docs {
                    self.touch(doc, Touch::Remove);
                }
                out.push(AppEvent::RescanNeeded {
                    project,
                    root: root.clone(),
                });
            }
            return true;
        }
        let path_c = to;
        let plan = self.plan_rename(state, index).unwrap_or_default();
        let nothing_selected = plan.is_empty();
        let mut repathed_here = 0usize;
        let mut blocked: Vec<PathBuf> = Vec::new();
        let mut deferred = false;
        for Planned {
            doc,
            pre_path,
            step,
        } in plan
        {
            if let Some(only) = only
                && !only.contains(&doc)
            {
                deferred = true;
                continue;
            }
            match step {
                Step::Backup => {
                    let source_present = state.fs.metadata(&pre_path).is_ok();
                    if source_present {
                        self.touch(doc, Touch::Observe);
                    } else if let Some(e) = state.docs.get_mut(&doc) {
                        let was_deleted = e.file_state.deleted;
                        mark_deleted_on_disk(e);
                        if !was_deleted && matches!(e.move_prompt, MovePrompt::None) {
                            e.move_prompt = MovePrompt::Held;
                        }
                        let view = doc_info_conflict(e);
                        out.push(AppEvent::Conflict { doc, view });
                    }
                    if let Some(proj) = state.projects.get_mut(&project)
                        && let Some(watcher) = proj.watcher.as_mut()
                        && watcher
                            .only()
                            .is_some_and(|only| only != pre_path.as_path())
                    {
                        watcher.set_only(&pre_path);
                    }
                    repathed_here += 1;
                }
                Step::Outside => {
                    self.repathed.insert(doc);
                    self.touch(doc, Touch::Remove);
                }
                Step::DeletedAtSource => {
                    if state
                        .docs
                        .get(&doc)
                        .is_some_and(|entry| live_offer(entry) || held(entry))
                    {
                        self.reoffer.push(doc);
                    }
                }
                Step::Carry(Carry { new_path, .. }) => {
                    if let Some(occupant) = occupant_at(state, project, &new_path, doc)
                        && !trust
                            .iter()
                            .any(|(carried, leaves)| *carried == doc && *leaves == occupant)
                    {
                        self.touch_remove(doc);
                        blocked.push(new_path);
                        continue;
                    }
                    repath_doc_state(state, project, doc, &pre_path, &new_path);
                    self.repathed.insert(doc);
                    self.carried.insert(doc, path_c.clone());
                    self.carried_by.insert(doc, index);
                    self.arrivals.push(doc);
                    self.repathed_any = true;
                    self.touch(doc, Touch::Observe);
                    self.tails.push((doc, pre_path, new_path));
                    repathed_here += 1;
                }
            }
        }
        for doc in Self::docs_at_or_under(state, project, &path_c) {
            if !self.repathed.contains(&doc)
                && state
                    .docs
                    .get(&doc)
                    .is_some_and(|entry| !entry.is_detached())
            {
                self.touch(doc, Touch::Observe);
            }
        }
        if nothing_selected {
            if announce {
                out.push(AppEvent::FileChanged {
                    project,
                    path: path_c.clone(),
                });
            }
            return false;
        }
        self.renames[index].blocked = deferred || !blocked.is_empty();
        if deferred {
            return false;
        }
        if !blocked.is_empty() {
            if announce {
                if repathed_here == 0 {
                    out.push(AppEvent::FileChanged {
                        project,
                        path: path_c.clone(),
                    });
                } else {
                    for path in blocked {
                        out.push(AppEvent::FileChanged { project, path });
                    }
                }
            }
            return false;
        }
        if repathed_here == 0 {
            out.push(AppEvent::FileChanged {
                project,
                path: path_c.clone(),
            });
        }
        true
    }

    fn settle_order(&self, a: usize, b: usize) -> std::cmp::Ordering {
        let (x, y) = (&self.renames[a], &self.renames[b]);
        x.group
            .cmp(&y.group)
            .then_with(|| x.from.cmp(&y.from))
            .then_with(|| x.to.cmp(&y.to))
            .then(a.cmp(&b))
    }

    fn group_complete(&self, rename: &BatchRename) -> bool {
        self.group_at
            .get(&(rename.from.clone(), rename.to.clone()))
            .is_none_or(|(_, last)| *last < self.chunk_seen)
    }

    fn admit_pending_chains(&mut self, state: &mut AppState, out: &mut Vec<AppEvent>) {
        if self
            .renames
            .iter()
            .any(|rename| rename.pending && rename.blocked && self.group_complete(rename))
        {
            while self.admit_cycle(state, out) {}
        }
    }

    fn settle_renames(&mut self, state: &mut AppState, out: &mut Vec<AppEvent>) {
        let passes = self.renames.len() * (self.snapshot.len() + 1) + 1;
        for _ in 0..passes {
            let mut pending: Vec<usize> = self
                .renames
                .iter()
                .enumerate()
                .filter(|(_, rename)| rename.pending && self.group_complete(rename))
                .map(|(index, _)| index)
                .collect();
            if pending.is_empty() {
                return;
            }
            pending.sort_by(|&a, &b| self.settle_order(a, b));
            let mut fired = false;
            for index in pending {
                let announce = !self.renames[index].announced;
                self.renames[index].announced = true;
                if self.apply_rename(state, index, announce, None, &[], out) {
                    self.renames[index].pending = false;
                    fired = true;
                }
            }
            if fired {
                continue;
            }
            if !self.admit_cycle(state, out) {
                return;
            }
        }
    }

    fn blocked_cycle(&self, state: &AppState) -> Option<Vec<(usize, Carry)>> {
        let mut moves: HashMap<DocHandle, Vec<(usize, Carry)>> = HashMap::new();
        let mut roots: Vec<(usize, Carry)> = Vec::new();
        for (index, rename) in self.renames.iter().enumerate() {
            if !rename.pending || !self.group_complete(rename) {
                continue;
            }
            for planned in self.plan_rename(state, index).into_iter().flatten() {
                if let Step::Carry(carry) = planned.step {
                    let blocked = carry.occupant.is_some();
                    moves
                        .entry(carry.doc)
                        .or_default()
                        .push((index, carry.clone()));
                    if blocked {
                        roots.push((index, carry));
                    }
                }
            }
        }
        for carries in moves.values_mut() {
            carries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| carry_order(&a.1, &b.1)));
        }
        roots.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| carry_order(&a.1, &b.1)));
        let mut visited: HashSet<(usize, DocHandle)> = HashSet::new();
        for root in roots {
            if !visited.insert((root.0, root.1.doc)) {
                continue;
            }
            let mut stack: Vec<((usize, Carry), usize)> = vec![(root, 0)];
            while let Some(((_, carry), next)) = stack.last_mut() {
                let children: Vec<(usize, Carry)> = carry
                    .occupant
                    .and_then(|occupant| moves.get(&occupant))
                    .map(|carries| {
                        carries
                            .iter()
                            .filter(|(_, carry)| carry.occupant.is_some())
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                if *next >= children.len() {
                    stack.pop();
                    continue;
                }
                let child = children[*next].clone();
                *next += 1;
                let on_path = stack
                    .iter()
                    .position(|((at, carry), _)| (*at, carry.doc) == (child.0, child.1.doc));
                if let Some(start) = on_path {
                    return Some(
                        stack[start..]
                            .iter()
                            .map(|((at, carry), _)| (*at, carry.clone()))
                            .collect(),
                    );
                }
                if visited.insert((child.0, child.1.doc)) {
                    stack.push((child, 0));
                }
            }
        }
        None
    }

    fn admit_cycle(&mut self, state: &mut AppState, out: &mut Vec<AppEvent>) -> bool {
        let Some(cycle) = self.blocked_cycle(state) else {
            return false;
        };
        let mut admission: BTreeMap<usize, Admission> = BTreeMap::new();
        for (index, carry) in cycle {
            let Admission { only, trust } = admission.entry(index).or_default();
            only.push(carry.doc);
            if let Some(occupant) = carry.occupant {
                trust.push((carry.doc, occupant));
            }
        }
        let mut order: Vec<usize> = admission.keys().copied().collect();
        order.sort_by(|&a, &b| {
            self.renames[a]
                .from
                .cmp(&self.renames[b].from)
                .then_with(|| self.renames[a].to.cmp(&self.renames[b].to))
                .then(a.cmp(&b))
        });
        let mut moved = false;
        let mut arrivals = self.arrivals.len();
        for index in order {
            let Admission { only, trust } = &admission[&index];
            let (only, trust) = (only.as_slice(), trust.as_slice());
            if self.apply_rename(state, index, false, Some(only), trust, out) {
                self.renames[index].pending = false;
            }
            moved |= self.arrivals.len() != arrivals;
            arrivals = self.arrivals.len();
        }
        moved
    }

    fn release_collisions(&mut self, state: &mut AppState, out: &mut Vec<AppEvent>) {
        let project = self.project;
        let mut leaving: Vec<DocHandle> = Vec::new();
        for path in shared_document_paths(state, project) {
            let docs = holders(state, project, &path);
            let Some(keeper) = self.collision_keeper(state, &path, &docs) else {
                continue;
            };
            leaving.extend(docs.into_iter().filter(|doc| *doc != keeper));
        }
        for doc in leaving {
            if !self.return_to_origin(state, doc, out) {
                self.detach(state, doc, out);
            }
        }
    }

    fn pre_batch_path(&self, doc: DocHandle) -> Option<PathBuf> {
        self.snapshot
            .iter()
            .find(|(handle, _)| *handle == doc)
            .map(|(_, origin)| origin.clone())
    }

    fn return_to_origin(
        &mut self,
        state: &mut AppState,
        doc: DocHandle,
        out: &mut Vec<AppEvent>,
    ) -> bool {
        let Some(origin) = self.pre_batch_path(doc) else {
            return false;
        };
        let Some(current) = state.docs.get(&doc).map(|entry| entry.path.clone()) else {
            return false;
        };
        if origin == current || occupant_at(state, self.project, &origin, doc).is_some() {
            return false;
        }
        repath_doc_state(state, self.project, doc, &current, &origin);
        self.carried.remove(&doc);
        self.carried_by.remove(&doc);
        self.tails.retain(|(handle, _, _)| *handle != doc);
        self.touch_remove(doc);
        out.push(AppEvent::FileChanged {
            project: self.project,
            path: current,
        });
        true
    }

    fn arrival_index(&self, doc: DocHandle) -> usize {
        self.arrivals
            .iter()
            .rposition(|arrived| *arrived == doc)
            .unwrap_or(0)
    }

    fn collision_keeper(
        &self,
        state: &AppState,
        path: &Path,
        docs: &[DocHandle],
    ) -> Option<DocHandle> {
        let file_owner = state
            .fs
            .metadata(path)
            .ok()
            .filter(|meta| meta.is_file)
            .and_then(|_| {
                docs.iter().copied().find(|doc| {
                    state.docs.get(doc).is_some_and(|entry| {
                        entry.path == path
                            && file_matches_key(
                                state.fs.as_ref(),
                                path,
                                &ContentKey::of_entry(entry),
                            )
                    })
                })
            });
        file_owner
            .or_else(|| {
                docs.iter()
                    .copied()
                    .find(|doc| !self.carried.contains_key(doc))
            })
            .or_else(|| {
                docs.iter()
                    .copied()
                    .min_by_key(|doc| self.arrival_index(*doc))
            })
    }

    fn detach(&mut self, state: &mut AppState, doc: DocHandle, out: &mut Vec<AppEvent>) {
        crate::shared::drain_shared_doc_locked(state, doc);
        let Some(entry) = state.docs.get_mut(&doc) else {
            return;
        };
        let origin = std::mem::take(&mut entry.path);
        entry.file_state.path = PathBuf::new();
        entry.file_state.deleted = false;
        entry.file_state.conflict = false;
        entry.file_state.consented = false;
        entry.move_prompt = MovePrompt::None;
        entry.detached_origin = Some(origin.clone());
        entry.clear_code_actions();
        entry.backup = None;
        let (doc_id, project) = (entry.doc_id, entry.project);
        if let Some(client) = state.live_client(project) {
            let _ = client.close_document(doc_id);
        }
        self.touched.retain(|(touched, _)| *touched != doc);
        self.touched_set.remove(&doc);
        self.reoffer.retain(|touched| *touched != doc);
        self.tails.retain(|(touched, _, _)| *touched != doc);
        self.carried.remove(&doc);
        self.carried_by.remove(&doc);
        out.push(AppEvent::DocumentDetached {
            project,
            doc,
            origin,
        });
    }

    fn plan(
        mut self,
        state: &mut AppState,
        sweep: bool,
        out: &mut Vec<AppEvent>,
    ) -> Option<FsBatchWork> {
        self.release_collisions(state, out);
        debug_assert!(
            shared_document_path(state, self.project).is_none(),
            "two documents of one project share a path after the batch"
        );
        let mut batch = self;
        if sweep {
            let missing: Vec<DocHandle> = state
                .docs
                .values()
                .filter(|entry| {
                    entry.project == batch.project
                        && !entry.file_state.deleted
                        && !entry.file_state.never_existed
                        && !entry.is_detached()
                        && !batch.touched_set.contains(&entry.handle)
                        && state.fs.metadata(&entry.path).is_err()
                })
                .map(|entry| entry.handle)
                .collect();
            for doc in missing {
                batch.touch(doc, Touch::Remove);
            }
        }
        let live_reoffer: Vec<DocHandle> = batch
            .reoffer
            .iter()
            .copied()
            .filter(|doc| {
                state
                    .docs
                    .get(doc)
                    .is_some_and(|entry| live_offer(entry) || held(entry))
            })
            .collect();
        FsBatchWork::plan(
            state,
            batch.project,
            &batch.touched,
            &live_reoffer,
            std::mem::take(&mut batch.removed_events),
            std::mem::take(&mut batch.tails),
            batch.repathed_any,
        )
    }
}

// why: notify-debouncer-full names a file moved out of a swapped folder by a stale source path, so a file still at its path is not the one that moved.
fn destination_holds_other_bytes(identity: Identity) -> bool {
    identity == Identity::Different
}

fn carry_order(a: &Carry, b: &Carry) -> std::cmp::Ordering {
    a.pre_path
        .cmp(&b.pre_path)
        .then_with(|| a.new_path.cmp(&b.new_path))
        .then_with(|| a.doc.as_u64().cmp(&b.doc.as_u64()))
}

pub(crate) fn document_at(
    state: &AppState,
    project: ProjectHandle,
    path: &Path,
    skip: Option<DocHandle>,
) -> Option<DocHandle> {
    state
        .docs
        .values()
        .filter(|entry| {
            entry.project == project
                && !entry.is_detached()
                && entry.path == path
                && Some(entry.handle) != skip
        })
        .min_by_key(|entry| (entry.file_state.deleted, entry.handle.as_u64()))
        .map(|entry| entry.handle)
}

fn holders(state: &AppState, project: ProjectHandle, path: &Path) -> Vec<DocHandle> {
    let mut docs: Vec<DocHandle> = state
        .docs
        .values()
        .filter(|entry| entry.project == project && !entry.is_detached() && entry.path == path)
        .map(|entry| entry.handle)
        .collect();
    docs.sort_by_key(|handle| handle.as_u64());
    docs
}

fn docs_at_path(state: &AppState, project: ProjectHandle, path: &Path) -> Vec<DocHandle> {
    let docs = holders(state, project, path);
    let live: Vec<DocHandle> = docs
        .iter()
        .copied()
        .filter(|doc| {
            state
                .docs
                .get(doc)
                .is_some_and(|entry| !entry.file_state.deleted)
        })
        .collect();
    if live.is_empty() { docs } else { live }
}

fn occupant_at(
    state: &AppState,
    project: ProjectHandle,
    path: &Path,
    skip: DocHandle,
) -> Option<DocHandle> {
    state
        .docs
        .values()
        .filter(|entry| {
            entry.project == project
                && !entry.is_detached()
                && entry.handle != skip
                && entry.path == path
        })
        .min_by_key(|entry| (entry.file_state.deleted, entry.handle.as_u64()))
        .map(|entry| entry.handle)
}

fn shared_document_paths(state: &AppState, project: ProjectHandle) -> Vec<PathBuf> {
    let mut counts: HashMap<PathBuf, usize> = HashMap::new();
    for entry in state.docs.values().filter(|entry| {
        entry.project == project && !entry.file_state.deleted && !entry.is_detached()
    }) {
        *counts.entry(entry.path.clone()).or_default() += 1;
    }
    let mut shared: Vec<PathBuf> = counts
        .into_iter()
        .filter(|(_, at)| *at > 1)
        .map(|(path, _)| path)
        .collect();
    shared.sort();
    shared
}

fn shared_document_path(state: &AppState, project: ProjectHandle) -> Option<PathBuf> {
    shared_document_paths(state, project).into_iter().next()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Identity {
    Match,
    Different,
    Unknown,
}

fn identity_at(fs: &dyn FileSystem, path: &Path, key: &ContentKey) -> Identity {
    if !key.edges_known() {
        return Identity::Unknown;
    }
    let Ok(meta) = fs.metadata(path) else {
        return Identity::Unknown;
    };
    if !meta.is_file {
        return Identity::Different;
    }
    if !key.may_match(meta.len) {
        return Identity::Different;
    }
    let edge = meta.len.min(scode_workspace::IDENTITY_EDGE_BYTES as u64);
    let Ok(edge_len) = usize::try_from(edge) else {
        return Identity::Unknown;
    };
    let Ok(head) = fs.read_range(path, 0, edge_len) else {
        return Identity::Unknown;
    };
    if head.len() != edge_len {
        return Identity::Unknown;
    }
    let head_hash = hash_bytes(&head);
    if edge == meta.len {
        return if key.matches(head_hash, meta.len) {
            Identity::Match
        } else {
            Identity::Different
        };
    }
    let Ok(tail) = fs.read_range(path, meta.len - edge, edge_len) else {
        return Identity::Unknown;
    };
    if tail.len() != edge_len {
        return Identity::Unknown;
    }
    if key.edges_match(head_hash, hash_bytes(&tail)) {
        Identity::Match
    } else {
        Identity::Different
    }
}

fn file_matches_key(fs: &dyn FileSystem, path: &Path, key: &ContentKey) -> bool {
    identity_at(fs, path, key) == Identity::Match
}

fn live_offer(entry: &DocEntry) -> bool {
    matches!(&entry.move_prompt, MovePrompt::Offered(_)) && !entry.file_state.consented
}

fn held(entry: &DocEntry) -> bool {
    matches!(entry.move_prompt, MovePrompt::Held)
}

fn reoffer(
    entry: &mut DocEntry,
    list: Option<&[MoveCandidate]>,
    emit: &mut impl FnMut(AppEvent),
    changed: &mut usize,
) {
    let Some(list) = list else {
        return;
    };
    let previous = match &entry.move_prompt {
        MovePrompt::Offered(previous) => previous.clone(),
        MovePrompt::Held => Vec::new(),
        _ => return,
    };
    let list_changed = previous.as_slice() != list;
    entry.move_prompt = MovePrompt::Offered(list.to_vec());
    if list_changed {
        emit(AppEvent::MoveCandidates {
            doc: entry.handle,
            candidates: list.to_vec(),
        });
        *changed += 1;
    }
}

pub(crate) fn process_fs_batch(
    state: &mut AppState,
    project: ProjectHandle,
    events: &[FsEvent],
    out: &mut Vec<AppEvent>,
) {
    if events.is_empty() {
        return;
    }
    let mut batch = FsBatch::new(state, project);
    batch.enter_chunk(events);
    for event in events {
        batch.process(
            state,
            event.kind,
            &event.path,
            event.old_path.as_deref(),
            out,
        );
    }
    batch.settle_renames(state, out);
    if let Some(work) = batch.plan(state, false, out) {
        work.resolve().apply(state, out);
    }
}

#[cfg(test)]
pub(crate) fn process_fs_event(
    state: &mut AppState,
    project: ProjectHandle,
    kind: FsEventKind,
    path: &Path,
    old_path: Option<&Path>,
    out: &mut Vec<AppEvent>,
) {
    let mut batch = FsBatch::new(state, project);
    batch.process(state, kind, path, old_path, out);
    batch.settle_renames(state, out);
    if let Some(work) = batch.plan(state, false, out) {
        work.resolve().apply(state, out);
    }
}

/// Documents of `project` whose path is gone from disk while the app
/// still believes them present (a chain-collapsed or lost watcher event
/// named no path of theirs): surface them like any other unexplained
/// removal so a missing file is never a silent stay.
pub(crate) fn surface_missing_docs(
    state: &mut AppState,
    project: ProjectHandle,
    out: &mut Vec<AppEvent>,
) {
    let batch = FsBatch::in_progress(state, project);
    let missing: Vec<DocHandle> = state
        .docs
        .values()
        .filter(|entry| {
            entry.project == project
                && !entry.file_state.deleted
                && !entry.file_state.never_existed
                && !entry.is_detached()
                && state.fs.metadata(&entry.path).is_err()
                && !batch.is_some_and(|batch| batch.touches(entry.handle))
        })
        .map(|entry| entry.handle)
        .collect();
    if missing.is_empty() {
        return;
    }
    let touched: Vec<(DocHandle, Touch)> =
        missing.iter().map(|doc| (*doc, Touch::Remove)).collect();
    if let Some(work) =
        FsBatchWork::plan(state, project, &touched, &[], Vec::new(), Vec::new(), false)
    {
        work.resolve().apply(state, out);
    }
}

/// A `RescanNeeded` from the project watcher means events may have
/// been lost (overflow, ignored folder): re-observe every open
/// document of the project, so an unseen external write surfaces as
/// a conflict or a gated reload instead of waiting for the save.
pub(crate) fn recheck_open_docs(
    state: &mut AppState,
    project: ProjectHandle,
    out: &mut Vec<AppEvent>,
) {
    let docs: Vec<DocHandle> = state
        .docs
        .values()
        .filter(|entry| {
            entry.project == project
                && !entry.is_detached()
                && !entry.file_state.never_existed
                && !matches!(entry.file_state.conflict(), ConflictView::ChangedOnDisk)
        })
        .map(|entry| entry.handle)
        .collect();
    let paths: Vec<(DocHandle, PathBuf)> = docs
        .iter()
        .filter_map(|doc| state.docs.get(doc).map(|entry| (*doc, entry.path.clone())))
        .collect();
    let in_flight: Vec<DocHandle> = paths
        .iter()
        .filter(|(doc, _)| {
            FsBatch::in_progress(state, project).is_some_and(|batch| batch.touches(*doc))
        })
        .map(|(doc, _)| *doc)
        .collect();
    for (doc, path) in paths {
        if in_flight.contains(&doc) {
            continue;
        }
        doc_content_observed(state, project, doc, &path, out);
    }
}

/// A `RescanNeeded` from a single-file watcher leaves the app with no
/// fact about the watched file: re-observe it (reload, conflict, or an
/// unexplained removal). Root watchers reconcile through the index;
/// their open documents are covered by [`surface_missing_docs`].
fn reobserve_single_file_watch(
    state: &mut AppState,
    project: ProjectHandle,
    out: &mut Vec<AppEvent>,
) {
    let watched = state
        .projects
        .get(&project)
        .and_then(|proj| proj.watcher.as_ref())
        .and_then(|watcher| watcher.only())
        .map(Path::to_path_buf);
    let Some(watched) = watched else {
        return;
    };
    for doc in docs_at_path(state, project, &watched) {
        doc_content_observed(state, project, doc, &watched, out);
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
            let project_handles: Vec<ProjectHandle> = {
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
                state.projects.keys().copied().collect()
            };
            for handle in project_handles {
                let mut state = self.state.lock();
                if state.projects.get(&handle).is_some_and(|p| {
                    p.session_dirty
                        && p.session_last_write
                            .is_some_and(|t| t.elapsed() >= crate::SESSION_WRITE_INTERVAL)
                }) {
                    crate::write_session_locked(&mut state, handle);
                }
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
                            if let Some(proj) = state.projects.get_mut(&handle) {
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
                            reobserve_single_file_watch(&mut state, handle, &mut out);
                            recheck_open_docs(&mut state, handle, &mut out);
                        }
                        None => {}
                    }
                }
                let mut events: Vec<FsEvent> = Vec::new();
                while events.len() < MAX_FS_EVENTS_PER_POLL {
                    let next = state
                        .projects
                        .get_mut(&handle)
                        .and_then(|p| p.pending_fs_events.pop_front());
                    let Some(ev) = next else {
                        break;
                    };
                    events.push(ev);
                }
                let expired_hold = events
                    .is_empty()
                    .then(|| {
                        state.projects.get_mut(&handle).and_then(|proj| {
                            proj.fs_batch.take_if(|batch| batch.held_past_window())
                        })
                    })
                    .flatten();
                if !events.is_empty() {
                    let mut batch = state
                        .projects
                        .get_mut(&handle)
                        .and_then(|p| p.fs_batch.take())
                        .unwrap_or_else(|| FsBatch::new(&state, handle));
                    batch.enter_chunk(&events);
                    for event in &events {
                        batch.process(
                            &mut state,
                            event.kind,
                            &event.path,
                            event.old_path.as_deref(),
                            &mut out,
                        );
                    }
                    batch.settle_renames(&mut state, &mut out);
                    let drained = state
                        .projects
                        .get(&handle)
                        .is_none_or(|p| p.pending_fs_events.is_empty());
                    if drained {
                        let leftover = batch.carry_over(&state);
                        if let Some(work) = batch.plan(&mut state, true, &mut out) {
                            drop(state);
                            let resolved = work.resolve();
                            state = self.state.lock();
                            resolved.apply(&mut state, &mut out);
                        }
                        if let Some(leftover) = leftover
                            && let Some(proj) = state.projects.get_mut(&handle)
                        {
                            proj.fs_batch = Some(leftover);
                        }
                    } else if let Some(proj) = state.projects.get_mut(&handle) {
                        proj.fs_batch = Some(batch);
                    }
                } else if let Some(leftover) = expired_hold.as_ref()
                    && let Some(work) = FsBatchWork::plan(
                        &mut state,
                        handle,
                        &leftover.touched,
                        &[],
                        Vec::new(),
                        Vec::new(),
                        false,
                    )
                {
                    drop(state);
                    let resolved = work.resolve();
                    state = self.state.lock();
                    resolved.apply(&mut state, &mut out);
                }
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
                        .filter(|d| d.project == handle && !d.is_detached())
                        .map(|d| d.handle)
                        .collect();
                    for doc in docs {
                        let uri = {
                            let e = state.docs.get(&doc).expect("doc present");
                            scode_lsp::features::path_to_file_uri(&e.path)
                        };
                        let generation = client.diagnostics_generation(&uri);
                        let known_generation =
                            state.docs.get(&doc).map(|e| e.last_diagnostics_generation);
                        if known_generation == Some(generation) {
                            continue;
                        }
                        let diags = client.diagnostics(&uri);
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

    /// Explicitly re-paths a `DeletedOnDisk` document to `to` (W71 P-2):
    /// the user's Follow on a `MoveCandidates` prompt. `to` must be a
    /// listed candidate, or lie inside the document's project root and
    /// not be backup-shaped relative to the document; it must exist.
    /// Another document of the project sitting at `to` is closed first
    /// when it is clean (W79: one open document per path; the closure
    /// is queued as `AppEvent::DocumentClosed` before the follow's own
    /// events) and refuses the follow when it is dirty. The buffer is
    /// kept: destination bytes equal to the document's base bytes change
    /// nothing (a pure move keeps a recorded KeepMine, W73 R-09), other
    /// bytes reload a clean document and surface `ChangedOnDisk` for a
    /// dirty one; a single-file watcher is retargeted to `to` (the new
    /// parent first, so a refusal keeps the old watch, W73 R-08).
    /// Refusals leave everything untouched: `E_NOT_FOUND` (document,
    /// project or `to`), `E_CONFLICT` (document not deleted on disk, or
    /// the document at `to` dirty), `E_PERMISSION` (`to` outside the
    /// root or under an ignored component), `E_PARSE` (`to`
    /// backup-shaped).
    pub fn follow_move(&self, doc: DocHandle, to: &Path) -> ScodeResult<()> {
        let mut state = self.state.lock();
        let to_c = canon(to);
        let (project, old_path, deleted) = {
            let entry = state
                .docs
                .get(&doc)
                .ok_or_else(|| crate::features::not_found("document"))?;
            (entry.project, entry.path.clone(), entry.file_state.deleted)
        };
        if !deleted {
            return Err(ScodeError::conflict(format!(
                "{} is not deleted on disk; there is no move to follow",
                old_path.display()
            )));
        }
        let root = state
            .projects
            .get(&project)
            .map(|proj| proj.root.clone())
            .ok_or_else(|| crate::features::not_found("project"))?;
        if !path_within(&to_c, &root) {
            return Err(ScodeError::new(
                scode_proto::ErrorCode::Permission,
                format!(
                    "{} is outside the project root {}",
                    to_c.display(),
                    root.display()
                ),
            ));
        }
        if default_ignored(&root, &to_c) {
            return Err(ScodeError::new(
                scode_proto::ErrorCode::Permission,
                format!(
                    "{} is under an ignored component; following it would leave the document unwatched",
                    to_c.display()
                ),
            ));
        }
        if backup_destination(&root, &old_path, &to_c) {
            return Err(ScodeError::new(
                scode_proto::ErrorCode::Parse,
                format!(
                    "{} is a backup-shaped destination; the document stays at {}",
                    to_c.display(),
                    old_path.display()
                ),
            ));
        }
        match state.fs.metadata(&to_c) {
            Ok(meta) if meta.is_file => {}
            Ok(_) => {
                return Err(ScodeError::new(
                    scode_proto::ErrorCode::NotFound,
                    format!("{} is not a file", to_c.display()),
                ));
            }
            Err(_) => {
                return Err(ScodeError::new(
                    scode_proto::ErrorCode::NotFound,
                    format!("{} does not exist", to_c.display()),
                ));
            }
        }
        let occupant =
            document_at(&state, project, &to_c, Some(doc)).map(|handle| (handle, to_c.clone()));
        if let Some((other, other_path)) = &occupant {
            crate::shared::drain_shared_doc_locked(&mut state, *other);
            if state
                .docs
                .get(other)
                .is_some_and(|entry| entry.doc.is_dirty())
            {
                return Err(ScodeError::conflict(format!(
                    "{} is open in this project with unsaved changes; save or close it before following {} there",
                    other_path.display(),
                    old_path.display()
                )));
            }
        }
        if let Some(proj) = state.projects.get_mut(&project)
            && let Some(watcher) = proj.watcher.as_mut()
        {
            match watcher.only() {
                Some(only) if only == old_path => watcher.retarget(&old_path, &to_c)?,
                Some(_) => watcher.set_only(&to_c),
                None => {}
            }
        }
        let mut events = Vec::new();
        if let Some((other, other_path)) = occupant {
            crate::project::close_document_locked(&mut state, other, false)?;
            events.push(AppEvent::DocumentClosed {
                project,
                doc: other,
                path: other_path,
            });
        }
        repath_doc_state(&mut state, project, doc, &old_path, &to_c);
        doc_content_observed(&mut state, project, doc, &to_c, &mut events);
        repath_doc_tail(&mut state, project, doc, &old_path, &to_c, &mut events);
        crate::persist_session_locked(&mut state, project);
        state.events.extend(events);
        Ok(())
    }

    /// Withdraws the `MoveCandidates` prompt of `doc` (W71 P-2: the user
    /// chose Keep or Save As). Only a `DeletedOnDisk` document carries a
    /// prompt (spec `Dismiss == /\ deleted`, W73 R-10): on a document whose
    /// file is present the call is `E_CONFLICT` and changes nothing. The
    /// same removal is not offered again by a duplicate removal event or
    /// by `reconcile_moves`; a file that reappears and vanishes again is a
    /// new removal.
    pub fn dismiss_move_candidates(&self, doc: DocHandle) -> ScodeResult<()> {
        let mut state = self.state.lock();
        let entry = state
            .docs
            .get_mut(&doc)
            .ok_or_else(|| crate::features::not_found("document"))?;
        if !entry.file_state.deleted {
            return Err(ScodeError::conflict(format!(
                "{} is present on disk; there is no move prompt to dismiss",
                entry.path.display()
            )));
        }
        entry.move_prompt = MovePrompt::Dismissed;
        Ok(())
    }

    /// Re-runs the bounded move scan for every `DeletedOnDisk` document
    /// whose candidates were offered and not dismissed, and surfaces
    /// documents whose file is gone while the app still believes it
    /// present (W71 P-3); a `DeletedOnDisk` document whose file exists
    /// again is re-observed (healed) whatever became of the event
    /// (W73 R-11). Emits `MoveCandidates` when a list changed and
    /// `RescanNeeded` when a document is newly surfaced; never re-paths
    /// anything. Returns the number of documents whose prompt changed.
    /// The scan runs at most once per debounce window and not at all
    /// while the watcher's tree revision is the one the last scan
    /// covered (W73 R-07d), and it runs outside the state lock. The UI
    /// calls it on `RescanNeeded` and on focus; there is no polling
    /// thread.
    pub fn reconcile_moves(&self) -> ScodeResult<usize> {
        struct Plan {
            project: ProjectHandle,
            heal: Vec<DocHandle>,
            missing: Vec<DocHandle>,
            offered: Vec<DocHandle>,
            skip_scan: bool,
        }
        let plans: Vec<Plan> = {
            let state = self.state.lock();
            let projects: Vec<ProjectHandle> = state.projects.keys().copied().collect();
            projects
                .into_iter()
                .map(|project| {
                    let mut heal = Vec::new();
                    let mut missing = Vec::new();
                    let mut offered = Vec::new();
                    let batch = FsBatch::in_progress(&state, project);
                    for entry in state.docs.values().filter(|entry| {
                        entry.project == project
                            && !entry.is_detached()
                            && !batch.is_some_and(|batch| batch.touches(entry.handle))
                    }) {
                        if entry.file_state.deleted {
                            if state.fs.metadata(&entry.path).is_ok() {
                                heal.push(entry.handle);
                            } else if live_offer(entry) {
                                offered.push(entry.handle);
                            }
                        } else if !entry.file_state.never_existed
                            && state.fs.metadata(&entry.path).is_err()
                        {
                            missing.push(entry.handle);
                        }
                    }
                    let revision = state
                        .projects
                        .get(&project)
                        .and_then(|proj| proj.watcher.as_ref())
                        .map(|watcher| watcher.revision());
                    let skip_scan = missing.is_empty()
                        && state.projects.get(&project).is_some_and(|proj| {
                            proj.move_scan_revision == revision
                                || proj.move_scan_at.is_some_and(|at| {
                                    at.elapsed() < scode_workspace::watch::DEFAULT_DEBOUNCE
                                })
                        });
                    Plan {
                        project,
                        heal,
                        missing,
                        offered,
                        skip_scan,
                    }
                })
                .collect()
        };
        let mut resolved: Vec<FsBatchResolved> = Vec::new();
        for plan in &plans {
            let mut touched: Vec<(DocHandle, Touch)> =
                plan.heal.iter().map(|doc| (*doc, Touch::Observe)).collect();
            touched.extend(plan.missing.iter().map(|doc| (*doc, Touch::Remove)));
            let reoffer: Vec<DocHandle> = if plan.skip_scan {
                Vec::new()
            } else {
                plan.offered.clone()
            };
            let work = {
                let mut state = self.state.lock();
                FsBatchWork::plan(
                    &mut state,
                    plan.project,
                    &touched,
                    &reoffer,
                    Vec::new(),
                    Vec::new(),
                    false,
                )
            };
            if let Some(work) = work {
                resolved.push(work.resolve());
            }
        }
        let mut state = self.state.lock();
        let mut out = Vec::new();
        let mut changed = 0usize;
        for resolved_work in resolved {
            changed += resolved_work.apply(&mut state, &mut out);
        }
        state.events.extend(out);
        Ok(changed)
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
        settle_installer(&app, project);
        (app, root, project)
    }

    pub(crate) fn inject(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, &mut out);
        out
    }

    pub(crate) fn settle_installer(app: &App, project: ProjectHandle) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while app
            .state
            .lock()
            .projects
            .get(&project)
            .is_none_or(|proj| !proj.installer_done)
        {
            let _ = app.poll_events(Duration::from_millis(5));
            assert!(
                Instant::now() < deadline,
                "installer never installed the watcher"
            );
        }
        let _ = app.poll_events(Duration::ZERO);
    }

    pub(crate) fn drain_events(app: &App) -> Vec<AppEvent> {
        let mut events = Vec::new();
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            events.extend(app.poll_events(Duration::from_millis(20)));
            if events
                .iter()
                .any(|ev| matches!(ev, AppEvent::MoveCandidates { .. }))
                || Instant::now() >= deadline
            {
                break;
            }
        }
        events
    }

    /// W26-M1 (split emission, red on pre-fix code): the
    /// overwritten-inode Removed(dest) can arrive in a later
    /// watcher batch than the Renamed(src->dest) that re-pathed the
    /// docs. Processing that Removed while the files exist at dest
    /// must not mark the docs DeletedOnDisk. Genuine removals (paths
    /// actually missing) still mark. W71: the lone Removed(dest) shapes
    /// of a rename onto a pre-existing path are no longer rescued by
    /// pairing; the stranded document is surfaced by `reconcile_moves`
    /// and moved only by an explicit `follow_move`.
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
        let open = |rel: &str| app.open_document(project, &root.join(rel)).expect("open");
        let doc1 = open("g1/a.rs");
        let doc2 = open("g2/b.rs");
        let doc3 = open("g3/c.rs");
        let doc4 = open("g4/d.rs");
        let doc5 = open("g5/e.rs");
        let doc6 = open("g6/f.rs");
        let doc7 = open("g7/g.rs");
        {
            let out = inject(&app, project, FsEventKind::Removed, &root.join("g1"), None);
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
            let out = inject(
                &app,
                project,
                FsEventKind::Removed,
                &root.join("g2/b.rs"),
                None,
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
            let out = inject(
                &app,
                project,
                FsEventKind::Removed,
                &root.join("g3/c.rs"),
                None,
            );
            assert!(
                out.iter()
                    .any(|ev| matches!(ev, AppEvent::MoveCandidates { doc, .. } if *doc == doc3)),
                "a genuine removal offers move candidates: {out:?}"
            );
        }
        assert_eq!(
            app.document(doc3).expect("info").conflict,
            ConflictView::DeletedOnDisk,
            "control: genuine file removal (path missing) must mark DeletedOnDisk"
        );
        std::fs::remove_file(root.join("g4/d.rs")).unwrap();
        inject(&app, project, FsEventKind::Removed, &root.join("g4"), None);
        assert_eq!(
            app.document(doc4).expect("info").conflict,
            ConflictView::DeletedOnDisk,
            "control: genuine folder removal with descendant missing must mark DeletedOnDisk"
        );
        // Lone Removed(dest) folder shape: a folder renamed onto a
        // pre-existing empty dir emitted only Removed(dest). No pairing
        // rescue: the document stays at its old path until the user
        // follows the offered candidate.
        std::fs::create_dir(root.join("g5dest")).unwrap();
        std::fs::rename(root.join("g5"), root.join("g5dest")).unwrap();
        inject(
            &app,
            project,
            FsEventKind::Removed,
            &root.join("g5dest"),
            None,
        );
        assert_eq!(
            app.document(doc5).expect("info").path,
            root.join("g5/e.rs"),
            "lone Removed(dest) must not re-path the document"
        );
        assert_eq!(app.reconcile_moves().expect("reconcile"), 1);
        let offered = drain_events(&app);
        let candidates = offered
            .iter()
            .find_map(|ev| match ev {
                AppEvent::MoveCandidates { doc, candidates } if *doc == doc5 => {
                    Some(candidates.clone())
                }
                _ => None,
            })
            .expect("doc5 move candidates offered");
        assert_eq!(candidates.len(), 1, "{candidates:?}");
        assert_eq!(candidates[0].path, root.join("g5dest/e.rs"));
        assert!(!candidates[0].is_dir_parent_same);
        app.follow_move(doc5, &root.join("g5dest/e.rs"))
            .expect("follow doc5");
        assert_eq!(
            app.document(doc5).expect("info").path,
            root.join("g5dest/e.rs"),
            "explicit follow_move re-paths to the offered candidate"
        );
        assert_eq!(
            app.document(doc5).expect("info").conflict,
            ConflictView::Clean
        );
        assert_eq!(
            app.document_text(doc5).expect("text kept"),
            "content-g5/e.rs\n"
        );
        // Control: a genuinely missing document whose content is nowhere
        // under the root is offered an empty candidate list and stays put.
        std::fs::remove_file(root.join("g6/f.rs")).unwrap();
        std::fs::create_dir(root.join("g6dest")).unwrap();
        inject(
            &app,
            project,
            FsEventKind::Removed,
            &root.join("g6dest"),
            None,
        );
        assert_eq!(app.reconcile_moves().expect("reconcile"), 1);
        let offered = drain_events(&app);
        let candidates = offered
            .iter()
            .find_map(|ev| match ev {
                AppEvent::MoveCandidates { doc, candidates } if *doc == doc6 => {
                    Some(candidates.clone())
                }
                _ => None,
            })
            .expect("doc6 move candidates offered");
        assert!(candidates.is_empty(), "{candidates:?}");
        assert_eq!(
            app.document(doc6).expect("info").path,
            root.join("g6/f.rs"),
            "control: a genuinely missing document without its content elsewhere stays at the old path"
        );
        assert_eq!(
            app.document(doc6).expect("info").conflict,
            ConflictView::DeletedOnDisk
        );
        // Lone Removed(dest file) shape: a file renamed onto a
        // pre-existing same-dir file emitted only Removed(dest).
        std::fs::write(root.join("g7/dest.rs"), "pre-existing\n").unwrap();
        std::fs::rename(root.join("g7/g.rs"), root.join("g7/dest.rs")).unwrap();
        inject(
            &app,
            project,
            FsEventKind::Removed,
            &root.join("g7/dest.rs"),
            None,
        );
        assert_eq!(
            app.document(doc7).expect("info").path,
            root.join("g7/g.rs"),
            "lone Removed(dest file) must not re-path the document"
        );
        assert_eq!(app.reconcile_moves().expect("reconcile"), 1);
        app.follow_move(doc7, &root.join("g7/dest.rs"))
            .expect("follow doc7");
        assert_eq!(
            app.document(doc7).expect("info").path,
            root.join("g7/dest.rs"),
            "explicit follow_move re-paths to the offered overwrite candidate"
        );
        assert_eq!(
            app.document(doc7).expect("info").conflict,
            ConflictView::Clean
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
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, &mut out);
        out
    }

    fn offered(out: &[AppEvent], doc: DocHandle) -> Vec<MoveCandidate> {
        out.iter()
            .find_map(|ev| match ev {
                AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => {
                    Some(candidates.clone())
                }
                _ => None,
            })
            .unwrap_or_default()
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

    /// W52 late pairing (pre-W71) re-pathed a clean document by content
    /// when its path was found missing at replay. W71: the removal is
    /// surfaced (`DeletedOnDisk` + `RescanNeeded` + the candidate) and
    /// the document moves only on `follow_move`.
    #[test]
    fn w71_rename_before_watch_registration_surfaces_candidate_and_follow_moves() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        write_tree(&root, 120, 10);
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        std::fs::rename(&a, &b).unwrap();
        let started = Instant::now();
        let out = inject(&app, project, FsEventKind::Modified, &a, None);
        eprintln!(
            "w71 bounded move scan over a 121-entry parent took {:?}",
            started.elapsed()
        );
        let info = app.document(doc).expect("info after replay");
        assert_eq!(
            info.path, a,
            "W71: a rename that landed before the watch was registered must not re-path the document by content"
        );
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert!(
            out.iter()
                .any(|e| matches!(e, AppEvent::RescanNeeded { .. }))
        );
        let candidates = offered(&out, doc);
        assert_eq!(candidates.len(), 1, "{candidates:?}");
        assert_eq!(candidates[0].path, b);
        assert!(candidates[0].is_dir_parent_same);
        app.follow_move(doc, &b)
            .expect("follow the offered candidate");
        let info = app.document(doc).expect("info after follow");
        assert_eq!(info.path, b);
        assert_eq!(info.conflict, ConflictView::Clean);
        assert_eq!(app.document_text(doc).expect("text kept"), "v1\n");
        app.save_document(doc).expect("save at the new path");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "v1\n");
    }

    #[test]
    fn w71_folder_rename_before_watch_registration_surfaces_candidate_and_follow_moves() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let x = sub.join("x.rs");
        std::fs::write(&x, "fn x() {}\n").unwrap();
        let doc = app.open_document(project, &x).expect("open x");
        std::fs::rename(&sub, root.join("sub_r")).unwrap();
        let out = inject(&app, project, FsEventKind::Modified, &x, None);
        let info = app.document(doc).expect("info after replay");
        assert_eq!(
            info.path, x,
            "W71: a folder rename before the watch was registered leaves the document at the missing path until followed"
        );
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert!(
            out.iter()
                .any(|e| matches!(e, AppEvent::RescanNeeded { .. }))
        );
        let candidates = offered(&out, doc);
        assert_eq!(candidates.len(), 1, "{candidates:?}");
        assert_eq!(candidates[0].path, root.join("sub_r/x.rs"));
        assert!(!candidates[0].is_dir_parent_same);
        app.follow_move(doc, &root.join("sub_r/x.rs"))
            .expect("follow");
        let info = app.document(doc).expect("info after follow");
        assert_eq!(info.path, root.join("sub_r/x.rs"));
        assert_eq!(info.conflict, ConflictView::Clean);
        assert_eq!(app.document_text(doc).expect("text kept"), "fn x() {}\n");
    }

    #[test]
    fn w71_replay_of_missing_edited_doc_stays_deleted_until_follow() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        app.document_edited(doc, "v1 edited\n").expect("edit");
        std::fs::rename(&a, &b).unwrap();
        let out = inject(&app, project, FsEventKind::Modified, &a, None);
        let info = app.document(doc).expect("info after replay");
        assert_eq!(info.path, a);
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(app.document_text(doc).expect("text kept"), "v1 edited\n");
        assert_eq!(offered(&out, doc).len(), 1);
        app.follow_move(doc, &b).expect("follow");
        let info = app.document(doc).expect("info after follow");
        assert_eq!(info.path, b);
        assert_eq!(
            info.conflict,
            ConflictView::Clean,
            "W73 R-09: a pure move (same bytes) of a dirty document is no external write"
        );
        assert!(info.dirty);
        assert_eq!(app.document_text(doc).expect("text kept"), "v1 edited\n");
    }

    /// W66-08 trade-off: a genuinely new file with the same bytes as a
    /// removed one is a candidate, never auto-followed.
    #[test]
    fn w71_recreated_identical_sibling_is_a_candidate_never_followed() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        std::fs::remove_file(&a).unwrap();
        std::fs::write(&b, "v1\n").unwrap();
        let out = inject(&app, project, FsEventKind::Modified, &a, None);
        let info = app.document(doc).expect("info after replay");
        assert_eq!(info.path, a, "identical bytes elsewhere never re-path");
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        let candidates = offered(&out, doc);
        assert_eq!(candidates.len(), 1, "{candidates:?}");
        assert_eq!(candidates[0].path, b);
        assert!(b.exists(), "the created twin file must be untouched");
    }

    #[test]
    fn w71_split_emission_removed_then_created_does_not_follow_until_explicit() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        std::fs::rename(&a, &b).unwrap();
        let out = inject(&app, project, FsEventKind::Removed, &a, None);
        assert_eq!(
            app.document(doc).expect("info").conflict,
            ConflictView::DeletedOnDisk,
            "control: Removed(a) alone marks DeletedOnDisk"
        );
        assert!(
            out.iter()
                .any(|e| matches!(e, AppEvent::RescanNeeded { .. }))
        );
        std::thread::sleep(Duration::from_millis(250));
        let out2 = inject(&app, project, FsEventKind::Created, &b, None);
        let info = app.document(doc).expect("info after Created(b)");
        assert_eq!(
            info.path, a,
            "W71: Removed+Created split emission is content-identity pairing and must not re-path"
        );
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(app.document_text(doc).expect("text kept"), "v1\n");
        assert!(
            out2.iter()
                .all(|ev| matches!(ev, AppEvent::FileChanged { path, .. } if *path == b)),
            "Created(b) is a plain FileChanged: {out2:?}"
        );
        app.follow_move(doc, &b)
            .expect("follow the offered candidate");
        let info = app.document(doc).expect("info after follow");
        assert_eq!(info.path, b);
        assert_eq!(info.conflict, ConflictView::Clean);
        assert_eq!(app.document_text(doc).expect("text kept"), "v1\n");
    }

    #[test]
    fn w71_split_emission_dirty_doc_keeps_text_and_conflicts_at_the_followed_path() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        app.document_edited(doc, "v1 edited\n").expect("edit");
        std::fs::rename(&a, &b).unwrap();
        inject(&app, project, FsEventKind::Removed, &a, None);
        std::thread::sleep(Duration::from_millis(250));
        inject(&app, project, FsEventKind::Created, &b, None);
        let info = app.document(doc).expect("info after Created(b)");
        assert_eq!(
            info.path, a,
            "W71: no split-emission pairing of a dirty doc either"
        );
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(app.document_text(doc).expect("text kept"), "v1 edited\n");
        app.follow_move(doc, &b).expect("follow");
        let info = app.document(doc).expect("info after follow");
        assert_eq!(info.path, b);
        assert_eq!(
            info.conflict,
            ConflictView::Clean,
            "W73 R-09: the followed file carries the document's own bytes"
        );
        assert!(info.dirty);
        assert_eq!(app.document_text(doc).expect("text kept"), "v1 edited\n");
        assert_eq!(
            std::fs::read_to_string(&b).unwrap(),
            "v1\n",
            "nothing is written by the follow"
        );
        std::fs::write(&b, "v2\n").unwrap();
        inject(&app, project, FsEventKind::Modified, &b, None);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, b);
        assert_eq!(
            info.conflict,
            ConflictView::ChangedOnDisk,
            "an external write at the followed path conflicts the dirty document"
        );
    }

    #[test]
    fn w71_same_batch_removed_created_does_not_follow_a_dirty_doc_either() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        app.document_edited(doc, "v1 edited\n").expect("edit");
        std::fs::rename(&a, &b).unwrap();
        inject(&app, project, FsEventKind::Removed, &a, None);
        inject(&app, project, FsEventKind::Created, &b, None);
        let info = app.document(doc).expect("info after Created(b)");
        assert_eq!(
            info.path, a,
            "W71: in-window pairing of a dirty doc is gone with the pairing"
        );
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(app.document_text(doc).expect("text kept"), "v1 edited\n");
    }
}

#[cfg(test)]
mod w54_tests {
    use super::*;
    use crate::App;
    use scode_proto::ErrorCode;
    use scode_workspace::{
        BoundedDirListing, DirEntry, FileBytes, FileSystem, LocalFs, Metadata, WriteOptions,
        WriteReport,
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
        process_fs_event(&mut state, project, kind, path, old, &mut out);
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
        assert!(
            out.iter().all(
                |e| !matches!(e, AppEvent::FileChanged { path, .. } if path.starts_with(&renamed))
            ),
            "no event names the renamed root: {out:?}"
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
    fn w71_folder_rename_inside_the_root_found_at_replay_is_offered_and_followed_explicitly() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let x = sub.join("x.rs");
        std::fs::write(&x, "fn x() {}\n").unwrap();
        let doc = app.open_document(project, &x).expect("open x");
        std::fs::rename(&sub, root.join("sub_r")).unwrap();
        let out = inject(&app, project, FsEventKind::Modified, &x, None);
        let info = app.document(doc).expect("info");
        assert_eq!(
            info.path, x,
            "W71: a folder rename observed only as a missing path is never re-pathed by content"
        );
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        let candidates = out
            .iter()
            .find_map(|ev| match ev {
                AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => {
                    Some(candidates.clone())
                }
                _ => None,
            })
            .unwrap_or_default();
        assert_eq!(candidates.len(), 1, "{candidates:?}");
        assert_eq!(candidates[0].path, root.join("sub_r/x.rs"));
        app.follow_move(doc, &root.join("sub_r/x.rs"))
            .expect("follow");
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, root.join("sub_r/x.rs"));
        assert_eq!(info.conflict, ConflictView::Clean);
    }

    struct NoUnboundedReadDirFs {
        inner: LocalFs,
        bounded_calls: AtomicUsize,
        entries_returned: AtomicUsize,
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
        ) -> scode_proto::ScodeResult<BoundedDirListing> {
            self.bounded_calls.fetch_add(1, Ordering::SeqCst);
            let listing = self.inner.read_dir_bounded(path, max_entries)?;
            self.entries_returned
                .fetch_add(listing.entries.len(), Ordering::SeqCst);
            Ok(listing)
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

    fn unit_tmp(label: &str) -> std::path::PathBuf {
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
            "w71-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("proj")).unwrap();
        std::fs::create_dir_all(dir.join("storage")).unwrap();
        dir
    }

    #[test]
    fn w71_move_scan_uses_the_bounded_listing_only() {
        let dir = unit_tmp("bounded-listing");
        let root = dir.join("proj");
        let fs = Arc::new(NoUnboundedReadDirFs {
            inner: LocalFs::new(),
            bounded_calls: AtomicUsize::new(0),
            entries_returned: AtomicUsize::new(0),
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
            (a.as_path(), ConflictView::DeletedOnDisk),
            "the bounded listing never re-paths"
        );
        assert!(
            fs.bounded_calls.load(Ordering::SeqCst) >= 1,
            "the move scan lists directories through read_dir_bounded"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct SortedListingFs {
        inner: LocalFs,
    }

    impl FileSystem for SortedListingFs {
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
            self.inner.read_dir(path)
        }
        fn read_dir_bounded(
            &self,
            path: &Path,
            max_entries: usize,
        ) -> scode_proto::ScodeResult<BoundedDirListing> {
            let all = self.inner.read_dir_bounded(path, usize::MAX)?;
            let mut entries = all.entries;
            entries.sort_by(|a, b| a.path.cmp(&b.path));
            let truncated = entries.len() > max_entries;
            entries.truncate(max_entries);
            Ok(BoundedDirListing { entries, truncated })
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
    fn w71_move_scan_entry_budget_stops_at_the_bound() {
        let dir = unit_tmp("entry-budget");
        let root = dir.join("proj");
        let mut paths = Vec::new();
        for i in 0..2_500 {
            let path = root.join(format!("f{i:05}.txt"));
            std::fs::write(&path, format!("c{i}\n")).unwrap();
            paths.push(path);
        }
        let fs = SortedListingFs {
            inner: LocalFs::new(),
        };
        let key = ContentKey {
            hash: hash_bytes(&std::fs::read(&paths[2_400]).unwrap()),
            len: None,
            head: 0,
            tail: 0,
        };
        let scan = scan_move_candidates(
            &fs,
            &root,
            &[],
            &[key],
            &IgnoreSet::new(&[]),
            MoveScanBounds {
                budget: Duration::from_secs(10),
                ..MOVE_SCAN_BOUNDS
            },
        );
        assert_eq!(scan.entries_visited, MOVE_SCAN_MAX_ENTRIES);
        assert!(scan.truncated, "{scan:?}");
        assert!(scan.matches.is_empty(), "{scan:?}");
        let early_bytes = std::fs::read(&paths[10]).unwrap();
        let early = ContentKey {
            hash: hash_bytes(&early_bytes),
            len: Some(u64::try_from(early_bytes.len()).unwrap_or(u64::MAX)),
            head: 0,
            tail: 0,
        };
        let scan = scan_move_candidates(
            &fs,
            &root,
            &[],
            &[early],
            &IgnoreSet::new(&[]),
            MoveScanBounds {
                budget: Duration::from_secs(10),
                ..MOVE_SCAN_BOUNDS
            },
        );
        assert_eq!(scan.matches.len(), 1, "{scan:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct SlowMetadataFs {
        inner: LocalFs,
    }

    impl FileSystem for SlowMetadataFs {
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
            std::thread::sleep(Duration::from_millis(2));
            self.inner.metadata(path)
        }
        fn read_dir(&self, path: &Path) -> scode_proto::ScodeResult<Vec<DirEntry>> {
            self.inner.read_dir(path)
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
    fn w71_move_scan_visits_the_documents_own_directory_before_a_huge_sibling() {
        let dir = unit_tmp("prefer-own-dir");
        let root = dir.join("proj");
        std::fs::create_dir_all(root.join("big")).unwrap();
        std::fs::create_dir_all(root.join("d")).unwrap();
        for i in 0..2_500 {
            std::fs::write(root.join(format!("big/f{i:05}.txt")), "x\n").unwrap();
        }
        let content = b"own\n";
        std::fs::write(root.join("big/own.txt"), content).unwrap();
        let b = root.join("d/b.rs");
        std::fs::write(&b, content).unwrap();
        let fs = SortedListingFs {
            inner: LocalFs::new(),
        };
        let key = ContentKey {
            hash: hash_bytes(content),
            len: Some(4),
            head: 0,
            tail: 0,
        };
        let scan = scan_move_candidates(
            &fs,
            &root,
            &[root.join("d")],
            &[key],
            &IgnoreSet::new(&[]),
            MoveScanBounds {
                budget: Duration::from_secs(10),
                ..MOVE_SCAN_BOUNDS
            },
        );
        assert_eq!(scan.matches, vec![(0, b.clone())], "{scan:?}");
        assert_eq!(scan.entries_visited, MOVE_SCAN_MAX_ENTRIES);
        assert!(scan.truncated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn w71_move_scan_time_budget_stops_at_the_deadline() {
        let dir = unit_tmp("time-budget");
        let root = dir.join("proj");
        for i in 0..200 {
            std::fs::write(root.join(format!("f{i:03}.txt")), format!("c{i}\n")).unwrap();
        }
        let fs = SlowMetadataFs {
            inner: LocalFs::new(),
        };
        let key = ContentKey {
            hash: u64::MAX,
            len: None,
            head: 0,
            tail: 0,
        };
        let started = Instant::now();
        let scan = scan_move_candidates(
            &fs,
            &root,
            &[],
            &[key],
            &IgnoreSet::new(&[]),
            MoveScanBounds {
                budget: Duration::from_millis(20),
                ..MOVE_SCAN_BOUNDS
            },
        );
        let elapsed = started.elapsed();
        assert!(scan.truncated, "{scan:?}");
        assert!(
            elapsed < Duration::from_millis(150),
            "a 2 ms metadata call per entry must not run past the 20 ms budget by more than one call: {elapsed:?} ({scan:?})"
        );
        assert!(scan.entries_visited < 200, "{scan:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn w71_move_scan_depth_bound_and_ignored_names() {
        let dir = unit_tmp("depth-bound");
        let root = dir.join("proj");
        std::fs::create_dir_all(root.join("a/b/c/d/e")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        let content = b"depth\n";
        std::fs::write(root.join("a/depth1.txt"), content).unwrap();
        std::fs::write(root.join("a/b/c/depth4.txt"), content).unwrap();
        std::fs::write(root.join("a/b/c/d/depth5.txt"), content).unwrap();
        std::fs::write(root.join("target/ignored.txt"), content).unwrap();
        std::fs::write(root.join("other.txt"), b"x\n").unwrap();
        let fs = LocalFs::new();
        let key = ContentKey {
            hash: hash_bytes(content),
            len: Some(6),
            head: 0,
            tail: 0,
        };
        let scan = scan_move_candidates(
            &fs,
            &root,
            &[],
            &[key],
            &IgnoreSet::new(&[]),
            MoveScanBounds {
                budget: Duration::from_secs(10),
                ..MOVE_SCAN_BOUNDS
            },
        );
        let mut found: Vec<PathBuf> = scan.matches.into_iter().map(|(_, path)| path).collect();
        found.sort();
        assert_eq!(
            found,
            vec![root.join("a/b/c/depth4.txt"), root.join("a/depth1.txt")],
            "depth <= 4 is scanned; default-ignored names are skipped"
        );
        assert!(scan.depth_limited);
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
        super::w26_tests::settle_installer(&app, project);
        (app, root, project)
    }

    pub(crate) fn inject_batch(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, &mut out);
        out
    }

    #[test]
    fn w55_01_backup_destination_variants_keep_doc_on_source() {
        for name in [
            "a.txt~",
            ".a.txt.swp",
            "#a.txt#",
            "a.txt.orig",
            "a.txt.bak",
            "a.txt.20261216-120000",
            "a.txt.bak.2026-12-16_12-00-00",
            "a.txt.~1~",
            "a.txt.orig.20261216T120000",
        ] {
            let (app, root, project) = fixture("backup-variant");
            let path = root.join("a.txt");
            std::fs::write(&path, "v1\n").unwrap();
            let doc = app.open_document(project, &path).expect("open");
            let backup = root.join(name);
            std::fs::rename(&path, &backup).unwrap();
            std::fs::write(&path, "v2\n").unwrap();
            inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&path));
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
        inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&path));
        let gone = app.document(doc).expect("info gone");
        assert_eq!(gone.path, path);
        assert_eq!(gone.conflict, ConflictView::DeletedOnDisk);
        std::fs::write(&path, "v3\n").unwrap();
        inject_batch(&app, project, FsEventKind::Created, &path, None);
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
        let out = inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&path));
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
        inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&path));
        std::fs::write(&path, "EXTERNAL\n").unwrap();
        inject_batch(&app, project, FsEventKind::Modified, &path, None);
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
        inject_batch(&app, project, FsEventKind::Renamed, &renamed, Some(&path));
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
        super::w26_tests::settle_installer(&app, project);
        (app, root, project)
    }

    fn inject_batch(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, &mut out);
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
        inject_batch(app, project, FsEventKind::Created, path, None);
        inject_batch(app, project, FsEventKind::Modified, path, None);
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
            inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&path));
            inject_batch(&app, project, FsEventKind::Created, &path, None);
            inject_batch(&app, project, FsEventKind::Modified, &path, None);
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
            let out = inject_batch(&app, project, FsEventKind::Removed, &path, None);
            inject_batch(&app, project, FsEventKind::Created, &backup, None);
            let mid = app.document(doc).expect("mid");
            assert_eq!(mid.path, path, "dirty={dirty}");
            assert_eq!(mid.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(mid.dirty, dirty);
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), "v1\n");
            assert!(
                out.iter()
                    .any(|e| matches!(e, AppEvent::RescanNeeded { .. })),
                "an unexplained removal demands a rescan: {out:?}"
            );
            let offered = out
                .iter()
                .filter_map(|ev| match ev {
                    AppEvent::MoveCandidates { candidates, .. } => Some(candidates.clone()),
                    _ => None,
                })
                .next();
            assert_eq!(
                offered,
                Some(Vec::new()),
                "a backup-shaped destination is never a move candidate: {out:?}"
            );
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
            inject_batch(&app, project, FsEventKind::Removed, &path, None);
            inject_batch(&app, project, FsEventKind::Created, &backup, None);
            let mid = app.document(doc).expect("mid");
            assert_eq!(mid.path, path, "dirty={dirty}");
            assert_eq!(mid.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(mid.dirty, dirty);
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), "v1\n");
            source_rewrite_outcome(&app, project, doc, &path, &backup, dirty);
        }
    }

    #[test]
    fn w58_01_missing_source_observation_skips_backup_destination_clean_and_dirty() {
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
            let out = inject_batch(&app, project, FsEventKind::Modified, &path, None);
            let mid = app.document(doc).expect("mid");
            assert_eq!(mid.path, path, "dirty={dirty}");
            assert_eq!(mid.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(mid.dirty, dirty);
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), "v1\n");
            assert!(
                out.iter()
                    .all(|ev| !matches!(ev, AppEvent::MoveCandidates { candidates, .. } if !candidates.is_empty())),
                "the backup is never offered: {out:?}"
            );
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
                let out = inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&path));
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
                assert!(
                    out.iter()
                        .all(|ev| !matches!(ev, AppEvent::RescanNeeded { .. })),
                    "a backup-shaped explicit rename is the documented hold, not an unexplained removal: {out:?}"
                );
                let follow = app.follow_move(doc, &backup).map_err(|e| e.code);
                assert_eq!(
                    follow,
                    Err(ErrorCode::Parse),
                    "a backup-shaped path is never followable, dirty={dirty} name={name}"
                );
                assert_eq!(app.document(doc).expect("info").path, path);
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
        super::w26_tests::settle_installer(&app, project);
        (app, root, project)
    }

    fn inject_batch(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, &mut out);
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
        inject_batch(app, project, FsEventKind::Created, source, None);
        inject_batch(app, project, FsEventKind::Modified, source, None);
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
                    inject_batch(&app, project, FsEventKind::Renamed, &backup_dir, Some(&dir));
                    inject_batch(
                        &app,
                        project,
                        FsEventKind::Renamed,
                        &backup_file,
                        Some(&source),
                    );
                } else {
                    inject_batch(
                        &app,
                        project,
                        FsEventKind::Renamed,
                        &backup_file,
                        Some(&source),
                    );
                    inject_batch(&app, project, FsEventKind::Renamed, &backup_dir, Some(&dir));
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
            let out = inject_batch(&app, project, FsEventKind::Removed, &dir, None);
            inject_batch(&app, project, FsEventKind::Created, &backup_dir, None);
            inject_batch(&app, project, FsEventKind::Created, &backup_file, None);
            assert!(
                out.iter()
                    .all(|ev| !matches!(ev, AppEvent::MoveCandidates { candidates, .. } if !candidates.is_empty())),
                "the backup tree is never a candidate: {out:?}"
            );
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
            inject_batch(&app, project, FsEventKind::Removed, &dir, None);
            inject_batch(&app, project, FsEventKind::Created, &backup_dir, None);
            inject_batch(&app, project, FsEventKind::Created, &backup_file, None);
            assert_held_then_source_rewrite(&app, project, doc, &source, &backup_file, dirty);
        }
    }

    #[test]
    fn w60_01_missing_source_observation_skips_backup_dir_clean_and_dirty() {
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
            let out = inject_batch(&app, project, FsEventKind::Modified, &source, None);
            assert!(
                out.iter()
                    .all(|ev| !matches!(ev, AppEvent::MoveCandidates { candidates, .. } if !candidates.is_empty())),
                "the backup tree is never a candidate: {out:?}"
            );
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
            inject_batch(&app, project, FsEventKind::Renamed, &backup_dir, Some(&dir));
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
    fn w73_cross_directory_backup_shaped_basename_is_held() {
        let (app, root, project) = fixture("cross-dir-hold");
        let cd = root.join("cd");
        let other = root.join("other");
        std::fs::create_dir_all(&cd).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let source = cd.join("a.txt");
        let dest = other.join("a.txt~");
        std::fs::write(&source, "v1\n").unwrap();
        let doc = app.open_document(project, &source).expect("open");
        std::fs::rename(&source, &dest).unwrap();
        let out = inject_batch(&app, project, FsEventKind::Renamed, &dest, Some(&source));
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, source);
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "v1\n");
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "v1\n");
        assert!(
            out.iter()
                .all(|ev| !matches!(ev, AppEvent::RescanNeeded { .. })),
            "the hold is explained, not an unexplained removal: {out:?}"
        );
        assert_eq!(
            app.follow_move(doc, &dest).map_err(|e| e.code),
            Err(ErrorCode::Parse)
        );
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
        super::w26_tests::settle_installer(&app, project);
        (app, root, project)
    }

    fn inject_batch(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, &mut out);
        out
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
            inject_batch(&app, project, FsEventKind::Renamed, &dest, Some(&source));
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
    fn w62_02_backup_rename_then_events_from_the_backup_tree_never_move_the_doc() {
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
            inject_batch(&app, project, FsEventKind::Renamed, &backup_d, Some(&d));
            let moved_d = root.join("e");
            std::fs::rename(&backup_d, &moved_d).unwrap();
            inject_batch(
                &app,
                project,
                FsEventKind::Renamed,
                &moved_d,
                Some(&backup_d),
            );
            let moved_file = moved_d.join("f.txt");
            inject_batch(
                &app,
                project,
                FsEventKind::Renamed,
                &moved_file,
                Some(&backup_d.join("f.txt")),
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
            inject_batch(&app, project, FsEventKind::Renamed, &backup_d, Some(&d));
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
    fn w71_source_reappearance_reload_and_keepmine_recover_after_backup_rename() {
        let (app, root, project) = fixture("hold-clear-source");
        let d = root.join("d");
        std::fs::create_dir_all(&d).unwrap();
        let source = d.join("f.txt");
        std::fs::write(&source, "v1\n").unwrap();
        let doc = app.open_document(project, &source).expect("open");
        let backup_d = root.join("d~");
        std::fs::rename(&d, &backup_d).unwrap();
        inject_batch(&app, project, FsEventKind::Renamed, &backup_d, Some(&d));
        assert_eq!(
            app.document(doc).expect("info").conflict,
            ConflictView::DeletedOnDisk
        );
        std::fs::create_dir_all(d.parent().unwrap()).unwrap();
        std::fs::rename(&backup_d, &d).unwrap();
        std::fs::write(&source, "v2\n").unwrap();
        inject_batch(&app, project, FsEventKind::Created, &source, None);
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
        inject_batch(&app, project, FsEventKind::Renamed, &backup_d, Some(&d));
        std::fs::rename(&backup_d, &d).unwrap();
        let reloaded = app.reload_document(doc).expect("reload");
        assert_eq!(
            app.document(reloaded).expect("info").conflict,
            ConflictView::Clean
        );

        let (app, root, project) = fixture("hold-clear-resolve");
        let d = root.join("d");
        std::fs::create_dir_all(&d).unwrap();
        let source = d.join("f.txt");
        std::fs::write(&source, "v1\n").unwrap();
        let doc = app.open_document(project, &source).expect("open");
        app.document_edited(doc, "USER EDITS\n").unwrap();
        let backup_d = root.join("d~");
        std::fs::rename(&d, &backup_d).unwrap();
        inject_batch(&app, project, FsEventKind::Renamed, &backup_d, Some(&d));
        app.resolve_conflict(doc, ConflictResolution::KeepMine)
            .expect("keep mine");
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, source);
        assert_eq!(info.conflict, ConflictView::Clean);
        assert!(info.dirty);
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
        super::w26_tests::settle_installer(&app, project);
        (app, root, project)
    }

    fn inject_batch(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, &mut out);
        out
    }

    fn offered(out: &[AppEvent], doc: DocHandle) -> Vec<MoveCandidate> {
        out.iter()
            .find_map(|ev| match ev {
                AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => {
                    Some(candidates.clone())
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn w64_01_inserted_parent_backup_component_holds_clean_and_dirty() {
        for dirty in [false, true] {
            let (app, root, project) = fixture(&format!("inserted-{dirty}"));
            let d = root.join("d");
            std::fs::create_dir_all(d.join("sub")).unwrap();
            let source = d.join("sub/f.txt");
            std::fs::write(&source, "v1\n").unwrap();
            let doc = app.open_document(project, &source).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            let dest_dir = root.join("e/inner/sub~");
            std::fs::create_dir_all(&dest_dir).unwrap();
            let dest = dest_dir.join("f.txt");
            std::fs::rename(&source, &dest).unwrap();
            inject_batch(&app, project, FsEventKind::Renamed, &dest, Some(&source));
            let info = app.document(doc).expect("info");
            assert_eq!(info.path, source, "dirty={dirty}");
            assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(info.dirty, dirty);
            assert_eq!(
                app.document_text(doc).unwrap_or_default(),
                if dirty { "USER EDITS\n" } else { "v1\n" }
            );
            assert_eq!(std::fs::read_to_string(&dest).unwrap(), "v1\n");
        }
    }

    #[test]
    fn w64_02_moved_backup_bytes_never_repath_the_doc_clean_and_dirty() {
        for dirty in [false, true] {
            for (removed_batch, created_batch) in [(2u64, 2u64), (2, 3)] {
                let _ = (removed_batch, created_batch);
                let (app, root, project) = fixture(&format!("hold-dir-{dirty}"));
                let d = root.join("d");
                std::fs::create_dir_all(&d).unwrap();
                let source = d.join("f.txt");
                std::fs::write(&source, "v1\n").unwrap();
                let doc = app.open_document(project, &source).expect("open");
                if dirty {
                    app.document_edited(doc, "USER EDITS\n").unwrap();
                }
                let backup_dir = root.join("d~");
                std::fs::rename(&d, &backup_dir).unwrap();
                inject_batch(&app, project, FsEventKind::Renamed, &backup_dir, Some(&d));
                assert_eq!(
                    app.document(doc).unwrap().conflict,
                    ConflictView::DeletedOnDisk
                );
                let moved_dir = root.join("e");
                std::fs::rename(&backup_dir, &moved_dir).unwrap();
                inject_batch(&app, project, FsEventKind::Removed, &backup_dir, None);
                inject_batch(&app, project, FsEventKind::Created, &moved_dir, None);
                inject_batch(
                    &app,
                    project,
                    FsEventKind::Created,
                    &moved_dir.join("f.txt"),
                    None,
                );
                let info = app.document(doc).expect("info");
                assert_eq!(info.path, source, "dirty={dirty}");
                assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
                assert_eq!(info.dirty, dirty);
                assert_eq!(
                    app.document_text(doc).unwrap_or_default(),
                    if dirty { "USER EDITS\n" } else { "v1\n" }
                );
                assert_eq!(
                    std::fs::read_to_string(moved_dir.join("f.txt")).unwrap(),
                    "v1\n"
                );

                let (app, root, project) = fixture(&format!("hold-file-{dirty}"));
                let d = root.join("d");
                std::fs::create_dir_all(&d).unwrap();
                let source = d.join("f.txt");
                std::fs::write(&source, "v1\n").unwrap();
                let doc = app.open_document(project, &source).expect("open");
                if dirty {
                    app.document_edited(doc, "USER EDITS\n").unwrap();
                }
                let backup = d.join("f.txt~");
                std::fs::rename(&source, &backup).unwrap();
                inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&source));
                assert_eq!(
                    app.document(doc).unwrap().conflict,
                    ConflictView::DeletedOnDisk
                );
                let other = root.join("other");
                std::fs::create_dir_all(&other).unwrap();
                let moved = other.join("f.txt");
                std::fs::rename(&backup, &moved).unwrap();
                inject_batch(&app, project, FsEventKind::Removed, &backup, None);
                inject_batch(&app, project, FsEventKind::Created, &moved, None);
                let info = app.document(doc).expect("info");
                assert_eq!(info.path, source, "dirty={dirty}");
                assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
                assert_eq!(info.dirty, dirty);
                assert_eq!(
                    app.document_text(doc).unwrap_or_default(),
                    if dirty { "USER EDITS\n" } else { "v1\n" }
                );
                assert_eq!(std::fs::read_to_string(&moved).unwrap(), "v1\n");
            }

            let (app, root, project) = fixture(&format!("hold-late-{dirty}"));
            let d = root.join("d");
            std::fs::create_dir_all(&d).unwrap();
            let source = d.join("f.txt");
            std::fs::write(&source, "v1\n").unwrap();
            let doc = app.open_document(project, &source).expect("open");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            let backup_dir = root.join("d~");
            std::fs::rename(&d, &backup_dir).unwrap();
            inject_batch(&app, project, FsEventKind::Renamed, &backup_dir, Some(&d));
            let moved_dir = root.join("e");
            std::fs::rename(&backup_dir, &moved_dir).unwrap();
            let out = inject_batch(&app, project, FsEventKind::Modified, &source, None);
            let info = app.document(doc).expect("info");
            assert_eq!(info.path, source, "dirty={dirty}");
            assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
            assert_eq!(info.dirty, dirty);
            assert_eq!(
                app.document_text(doc).unwrap_or_default(),
                if dirty { "USER EDITS\n" } else { "v1\n" }
            );
            assert_eq!(
                std::fs::read_to_string(moved_dir.join("f.txt")).unwrap(),
                "v1\n"
            );
            assert!(
                out.iter()
                    .any(|event| matches!(event, AppEvent::RescanNeeded { .. })),
                "an unexplained removal demands a rescan: {out:?}"
            );
        }
    }

    /// W64-02 pre-W71 paired a held document to its genuine unpaired
    /// rename by file identity. W71: the move is offered and followed
    /// explicitly; the backup-shaped destination is never a candidate.
    #[test]
    fn w71_unpaired_rename_after_backup_rename_is_offered_and_followed_explicitly() {
        let (app, root, project) = fixture("hold-genuine-unpaired");
        let d = root.join("d");
        std::fs::create_dir_all(&d).unwrap();
        let source = d.join("f.txt");
        std::fs::write(&source, "v1\n").unwrap();
        let doc = app.open_document(project, &source).expect("open");
        let backup = d.join("f.txt~");
        std::fs::rename(&source, &backup).unwrap();
        inject_batch(&app, project, FsEventKind::Renamed, &backup, Some(&source));
        assert_eq!(
            app.document(doc).unwrap().conflict,
            ConflictView::DeletedOnDisk
        );
        std::fs::rename(&backup, &source).unwrap();
        let moved = root.join("g/f.txt");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::rename(&source, &moved).unwrap();
        let out = inject_batch(&app, project, FsEventKind::Removed, &source, None);
        inject_batch(&app, project, FsEventKind::Created, &moved, None);
        let info = app.document(doc).expect("info");
        assert_eq!(
            info.path, source,
            "W71: Removed+Created never re-paths by content or identity"
        );
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "v1\n");
        let candidates = offered(&out, doc);
        assert_eq!(candidates.len(), 1, "{candidates:?}");
        assert_eq!(candidates[0].path, moved);
        assert_eq!(
            app.follow_move(doc, &backup).map_err(|e| e.code),
            Err(scode_proto::ErrorCode::Parse),
            "the backup-shaped path is refused even as an explicit destination"
        );
        app.follow_move(doc, &moved)
            .expect("follow the offered candidate");
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, moved);
        assert_eq!(info.conflict, ConflictView::Clean);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "v1\n");
        assert_eq!(std::fs::read_to_string(&moved).unwrap(), "v1\n");
    }

    #[test]
    fn w71_unexplained_removal_stays_deleted_and_rescans() {
        let (app, root, project) = fixture("identity-late-content");
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open");
        std::fs::rename(&a, &b).unwrap();
        std::fs::write(&b, "v2\n").unwrap();
        let out = inject_batch(&app, project, FsEventKind::Modified, &a, None);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, a);
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "v1\n");
        assert!(
            out.iter()
                .any(|event| matches!(event, AppEvent::RescanNeeded { .. }))
        );
        assert!(
            offered(&out, doc).is_empty(),
            "different content at the old sibling is not a candidate"
        );

        let (app, root, project) = fixture("identity-late-sibling");
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open");
        std::fs::remove_file(&a).unwrap();
        std::fs::write(&b, "v1\n").unwrap();
        let out = inject_batch(&app, project, FsEventKind::Modified, &a, None);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, a);
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "v1\n");
        assert!(
            out.iter()
                .any(|event| matches!(event, AppEvent::RescanNeeded { .. }))
        );
        assert_eq!(offered(&out, doc).len(), 1);

        let (app, root, project) = fixture("identity-unpaired-content");
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        std::fs::write(&a, "v1\n").unwrap();
        let doc = app.open_document(project, &a).expect("open");
        std::fs::rename(&a, &b).unwrap();
        std::fs::write(&b, "v2\n").unwrap();
        let out = inject_batch(&app, project, FsEventKind::Removed, &a, None);
        let out2 = inject_batch(&app, project, FsEventKind::Created, &b, None);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, a);
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "v1\n");
        assert!(
            out.iter()
                .chain(out2.iter())
                .any(|event| matches!(event, AppEvent::RescanNeeded { .. }))
        );

        let (app, root, project) = fixture("identity-unpaired-dir");
        let d = root.join("d");
        std::fs::create_dir_all(&d).unwrap();
        let source = d.join("f.txt");
        std::fs::write(&source, "v1\n").unwrap();
        let doc = app.open_document(project, &source).expect("open");
        let e = root.join("e");
        std::fs::rename(&d, &e).unwrap();
        std::fs::write(e.join("f.txt"), "v2\n").unwrap();
        let out = inject_batch(&app, project, FsEventKind::Removed, &d, None);
        let out2 = inject_batch(&app, project, FsEventKind::Created, &e, None);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, source);
        assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "v1\n");
        assert!(
            out.iter()
                .chain(out2.iter())
                .any(|event| matches!(event, AppEvent::RescanNeeded { .. })),
            "the removal of the folder demands the rescan: {out:?} {out2:?}"
        );
        assert!(
            offered(&out, doc).is_empty(),
            "rewritten content at the new folder is not a candidate"
        );
    }
}

#[cfg(test)]
mod w71_tests {
    use super::*;
    use crate::types::ConflictResolution;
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
        let dir = base.join(format!("w71-{label}-{}-{nanos}", std::process::id()));
        let root = dir.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(dir.join("storage")).unwrap();
        let app = App::new(AppConfig::with_storage_root(dir.join("storage"))).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open project");
        super::w26_tests::settle_installer(&app, project);
        (app, root, project)
    }

    fn inject(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_event(&mut state, project, kind, path, old, &mut out);
        out
    }

    fn offered(out: &[AppEvent], doc: DocHandle) -> Vec<MoveCandidate> {
        out.iter()
            .filter_map(|ev| match ev {
                AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => {
                    Some(candidates.clone())
                }
                _ => None,
            })
            .next()
            .unwrap_or_default()
    }

    fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn w71_candidate_list_is_exact_on_a_three_candidate_fixture() {
        let (app, root, project) = fixture("three-candidates");
        let a = write(&root, "src/a.txt", "v1\n");
        let b = write(&root, "src/b.txt", "v1\n");
        let c = write(&root, "sub/c.txt", "v1\n");
        let deep = write(&root, "sub/deep/deeper/d.txt", "v1\n");
        write(&root, "src/x.txt", "v2\n");
        write(&root, "src/a.txt~", "v1\n");
        write(&root, "target/ignored.txt", "v1\n");
        let open_twin = write(&root, "src/open.txt", "v1\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&b, root.join("src/link.txt")).unwrap();
        let doc = app.open_document(project, &a).expect("open a");
        let other = app.open_document(project, &open_twin).expect("open twin");
        std::fs::remove_file(&a).unwrap();
        let out = inject(&app, project, FsEventKind::Removed, &a, None);
        let info = app.document(doc).expect("info");
        assert_eq!(
            (info.path.as_path(), info.conflict),
            (a.as_path(), ConflictView::DeletedOnDisk)
        );
        let candidates = offered(&out, doc);
        let listed: Vec<(PathBuf, bool)> = candidates
            .iter()
            .map(|c| (c.path.clone(), c.is_dir_parent_same))
            .collect();
        assert_eq!(
            listed,
            vec![
                (b.clone(), true),
                (open_twin.clone(), true),
                (c.clone(), false),
                (deep.clone(), false),
            ],
            "exactly the four same-content regular files (the open twin included: Follow closes a clean open document), same directory first, then lexicographic"
        );
        assert!(
            out.iter()
                .any(|e| matches!(e, AppEvent::RescanNeeded { project: p, .. } if *p == project)),
            "DeletedOnDisk + RescanNeeded + MoveCandidates: {out:?}"
        );
        assert_eq!(
            offered(&out, other),
            Vec::new(),
            "the open twin is not deleted and is offered nothing"
        );
    }

    #[test]
    fn w71_follow_move_refuses_a_non_candidate_outside_the_root() {
        let (app, root, project) = fixture("follow-outside");
        let a = write(&root, "a.txt", "v1\n");
        let doc = app.open_document(project, &a).expect("open a");
        let outside = root.parent().unwrap().join("elsewhere/b.txt");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        std::fs::copy(&a, &outside).unwrap();
        std::fs::remove_file(&a).unwrap();
        inject(&app, project, FsEventKind::Removed, &a, None);
        let err = app.follow_move(doc, &outside).map_err(|e| e.code);
        assert_eq!(
            err,
            Err(ErrorCode::Permission),
            "outside the project root and not listed"
        );
        let info = app.document(doc).expect("info");
        assert_eq!(
            (info.path.as_path(), info.conflict),
            (a.as_path(), ConflictView::DeletedOnDisk)
        );
    }

    #[test]
    fn w71_follow_move_refuses_a_backup_shaped_path() {
        let (app, root, project) = fixture("follow-backup");
        let a = write(&root, "a.txt", "v1\n");
        let doc = app.open_document(project, &a).expect("open a");
        std::fs::remove_file(&a).unwrap();
        inject(&app, project, FsEventKind::Removed, &a, None);
        for name in ["a.txt~", "a.txt.orig", "#a.txt#", ".a.txt.swp", "a.txt.~1~"] {
            let backup = write(&root, name, "v1\n");
            let err = app.follow_move(doc, &backup).map_err(|e| e.code);
            assert_eq!(err, Err(ErrorCode::Parse), "{name} is backup-shaped");
        }
        let info = app.document(doc).expect("info");
        assert_eq!(
            (info.path.as_path(), info.conflict),
            (a.as_path(), ConflictView::DeletedOnDisk)
        );
    }

    #[test]
    fn w71_follow_move_accepts_a_non_candidate_inside_the_root_and_observes_its_bytes() {
        let (app, root, project) = fixture("follow-inside");
        let a = write(&root, "a.txt", "v1\n");
        let doc = app.open_document(project, &a).expect("open a");
        let other = write(&root, "sub/other.txt", "different\n");
        std::fs::remove_file(&a).unwrap();
        let out = inject(&app, project, FsEventKind::Removed, &a, None);
        assert!(offered(&out, doc).is_empty());
        super::w26_tests::drain_events(&app);
        app.follow_move(doc, &other)
            .expect("an explicit path inside the root is followed");
        let events = super::w26_tests::drain_events(&app);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, other);
        assert_eq!(info.conflict, ConflictView::Clean);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "different\n");
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)),
            "a clean document reloads the bytes at the followed path: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AppEvent::FileChanged { path, .. } if *path == other)),
            "{events:?}"
        );
        app.follow_move(doc, &other)
            .map_err(|e| e.code)
            .err()
            .unwrap();
        assert_eq!(
            app.follow_move(doc, &a).map_err(|e| e.code),
            Err(ErrorCode::Conflict),
            "nothing to follow once the document is not deleted"
        );
    }

    #[test]
    fn w71_follow_move_dirty_doc_keeps_text_and_shows_changed_on_disk() {
        let (app, root, project) = fixture("follow-dirty");
        let a = write(&root, "a.txt", "v1\n");
        let doc = app.open_document(project, &a).expect("open a");
        app.document_edited(doc, "USER EDITS\n").unwrap();
        let b = write(&root, "b.txt", "v1\n");
        std::fs::remove_file(&a).unwrap();
        let out = inject(&app, project, FsEventKind::Removed, &a, None);
        assert_eq!(offered(&out, doc).len(), 1);
        super::w26_tests::drain_events(&app);
        app.follow_move(doc, &b).expect("follow");
        let events = super::w26_tests::drain_events(&app);
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, b);
        assert_eq!(
            info.conflict,
            ConflictView::Clean,
            "W73 R-09: the followed file carries the document's own bytes: no conflict"
        );
        assert!(info.dirty);
        assert_eq!(app.document_text(doc).unwrap_or_default(), "USER EDITS\n");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "v1\n");
        assert!(
            events.iter().all(|e| !matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::ChangedOnDisk } if *d == doc)),
            "{events:?}"
        );
        app.save_document(doc)
            .expect("a pure move leaves the dirty document savable at the followed path");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "USER EDITS\n");
        assert!(!a.exists(), "the old path is not resurrected");
    }

    #[test]
    fn w71_follow_move_refuses_missing_destinations_and_closes_a_clean_open_one() {
        let (app, root, project) = fixture("follow-refusals");
        let a = write(&root, "a.txt", "v1\n");
        let doc = app.open_document(project, &a).expect("open a");
        std::fs::remove_file(&a).unwrap();
        inject(&app, project, FsEventKind::Removed, &a, None);
        assert_eq!(
            app.follow_move(doc, &root.join("missing.txt"))
                .map_err(|e| e.code),
            Err(ErrorCode::NotFound),
            "a vanished destination is E_NOT_FOUND and leaves the document untouched"
        );
        let taken = write(&root, "taken.txt", "taken\n");
        let other = app.open_document(project, &taken).expect("open taken");
        assert_eq!(
            app.follow_move(DocHandle::new(u64::MAX), &taken)
                .map_err(|e| e.code),
            Err(ErrorCode::NotFound)
        );
        assert_eq!(app.document(doc).expect("info").path, a);
        assert_eq!(
            app.follow_move(doc, &taken).map_err(|e| e.code),
            Ok(()),
            "W79: a path another clean document holds is followed; that document is closed first"
        );
        let events = super::w26_tests::drain_events(&app);
        assert_eq!(
            events.first(),
            Some(&AppEvent::DocumentClosed {
                project,
                doc: other,
                path: taken.clone(),
            }),
            "{events:?}"
        );
        assert!(app.document(other).is_err(), "the clean document is closed");
        assert_eq!(app.document(doc).expect("info").path, taken);
    }

    #[test]
    fn w71_reconcile_moves_finds_a_file_appearing_after_deletion_exactly_once() {
        let (app, root, project) = fixture("reconcile-appears");
        let a = write(&root, "a.txt", "v1\n");
        let doc = app.open_document(project, &a).expect("open a");
        std::fs::remove_file(&a).unwrap();
        let out = inject(&app, project, FsEventKind::Removed, &a, None);
        assert_eq!(
            offered(&out, doc),
            Vec::new(),
            "a plain deletion offers an empty list"
        );
        assert_eq!(
            app.reconcile_moves().expect("reconcile"),
            0,
            "unchanged: no event"
        );
        assert!(
            super::w26_tests::drain_events(&app)
                .iter()
                .all(|e| !matches!(e, AppEvent::MoveCandidates { .. }))
        );
        let b = write(&root, "b.txt", "v1\n");
        assert_eq!(
            app.reconcile_moves().expect("reconcile"),
            1,
            "the appeared file is offered"
        );
        let events = super::w26_tests::drain_events(&app);
        let candidates = offered(&events, doc);
        assert_eq!(candidates.len(), 1, "{events:?}");
        assert_eq!(candidates[0].path, b);
        assert_eq!(
            app.document(doc).expect("info").path,
            a,
            "reconcile never follows"
        );
        assert_eq!(
            app.reconcile_moves().expect("reconcile"),
            0,
            "unchanged: no event"
        );
        assert!(
            super::w26_tests::drain_events(&app)
                .iter()
                .all(|e| !matches!(e, AppEvent::MoveCandidates { doc: d, .. } if *d == doc))
        );
    }

    #[test]
    fn w71_reconcile_moves_surfaces_a_doc_whose_file_vanished_without_an_event() {
        let (app, root, project) = fixture("reconcile-vanished");
        let a = write(&root, "a.txt", "v1\n");
        let doc = app.open_document(project, &a).expect("open a");
        std::fs::remove_file(&a).unwrap();
        assert_eq!(
            app.document(doc).expect("info").conflict,
            ConflictView::Clean
        );
        assert_eq!(app.reconcile_moves().expect("reconcile"), 1);
        let events = super::w26_tests::drain_events(&app);
        assert_eq!(offered(&events, doc), Vec::new());
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AppEvent::RescanNeeded { .. })),
            "{events:?}"
        );
        assert_eq!(
            app.document(doc).expect("info").conflict,
            ConflictView::DeletedOnDisk
        );
        assert_eq!(
            app.reconcile_moves().expect("reconcile"),
            0,
            "already offered: nothing changes"
        );
    }

    #[test]
    fn w71_duplicate_removal_offers_move_candidates_once() {
        let (app, root, project) = fixture("duplicate-removal");
        let a = write(&root, "d/a.txt", "v1\n");
        let doc = app.open_document(project, &a).expect("open a");
        let b = write(&root, "b.txt", "v1\n");
        std::fs::remove_dir_all(root.join("d")).unwrap();
        let out = inject(&app, project, FsEventKind::Removed, &root.join("d"), None);
        assert_eq!(offered(&out, doc).len(), 1);
        let out2 = inject(&app, project, FsEventKind::Removed, &a, None);
        assert!(
            out2.iter()
                .all(|e| !matches!(e, AppEvent::MoveCandidates { .. })
                    && !matches!(e, AppEvent::RescanNeeded { .. })),
            "a second removal event for the same removal is not offered again: {out2:?}"
        );
        assert!(out2.iter().any(|e| matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::DeletedOnDisk } if *d == doc)));
        assert_eq!(app.document(doc).expect("info").path, a);
        assert_eq!(
            app.document(doc).expect("info").conflict,
            ConflictView::DeletedOnDisk
        );
        let _ = b;
    }

    #[test]
    fn w71_dismiss_move_candidates_suppresses_the_prompt_until_the_file_reappears() {
        let (app, root, project) = fixture("dismiss");
        let a = write(&root, "a.txt", "v1\n");
        let doc = app.open_document(project, &a).expect("open a");
        std::fs::remove_file(&a).unwrap();
        inject(&app, project, FsEventKind::Removed, &a, None);
        app.dismiss_move_candidates(doc).expect("dismiss");
        inject(&app, project, FsEventKind::Removed, &a, None);
        write(&root, "b.txt", "v1\n");
        assert_eq!(
            app.reconcile_moves().expect("reconcile"),
            0,
            "a dismissed prompt is not re-offered"
        );
        assert!(
            super::w26_tests::drain_events(&app)
                .iter()
                .all(|e| !matches!(e, AppEvent::MoveCandidates { .. }))
        );
        std::fs::write(&a, "v1\n").unwrap();
        inject(&app, project, FsEventKind::Created, &a, None);
        assert_eq!(
            app.document(doc).expect("info").conflict,
            ConflictView::Clean
        );
        std::fs::remove_file(&a).unwrap();
        let out = inject(&app, project, FsEventKind::Removed, &a, None);
        assert_eq!(
            offered(&out, doc).len(),
            1,
            "a file that reappears and vanishes again is a new removal"
        );
    }

    #[test]
    fn w71_keep_mine_dismisses_the_prompt() {
        let (app, root, project) = fixture("keepmine");
        let a = write(&root, "a.txt", "v1\n");
        let doc = app.open_document(project, &a).expect("open a");
        std::fs::remove_file(&a).unwrap();
        inject(&app, project, FsEventKind::Removed, &a, None);
        write(&root, "b.txt", "v1\n");
        app.resolve_conflict(doc, ConflictResolution::KeepMine)
            .unwrap();
        assert_eq!(
            app.reconcile_moves().expect("reconcile"),
            0,
            "KeepMine withdraws the prompt"
        );
        assert!(
            super::w26_tests::drain_events(&app)
                .iter()
                .all(|e| !matches!(e, AppEvent::MoveCandidates { .. }))
        );
    }

    /// W66-06: bytes changed in the move must not leave a Clean stale document.
    #[test]
    fn w71_explicit_rename_with_changed_content_is_never_stale_clean() {
        for dirty in [false, true] {
            let (app, root, project) = fixture(&format!("rename-changed-{dirty}"));
            let a = write(&root, "a.txt", "v1\n");
            let doc = app.open_document(project, &a).expect("open a");
            if dirty {
                app.document_edited(doc, "USER EDITS\n").unwrap();
            }
            let b = root.join("b.txt");
            std::fs::rename(&a, &b).unwrap();
            std::fs::write(&b, "v2\n").unwrap();
            let out = inject(&app, project, FsEventKind::Renamed, &b, Some(&a));
            let info = app.document(doc).expect("info");
            assert_eq!(info.path, b, "dirty={dirty}");
            let text = app.document_text(doc).unwrap_or_default();
            let disk = std::fs::read_to_string(&b).unwrap();
            assert_ne!(
                (info.conflict, text.as_str()),
                (ConflictView::Clean, "v1\n"),
                "dirty={dirty}: stale Clean text {text:?} vs disk {disk:?}"
            );
            if dirty {
                assert_eq!(info.conflict, ConflictView::ChangedOnDisk);
                assert_eq!(text, "USER EDITS\n");
            } else {
                assert_eq!(info.conflict, ConflictView::Clean);
                assert_eq!(text, "v2\n");
                assert!(
                    out.iter().any(
                        |e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)
                    ),
                    "{out:?}"
                );
            }
        }
    }

    /// W66-03: depth increases under a shared parent and a directory named
    /// after the source basename are backup-shaped destinations.
    #[test]
    fn w71_backup_predicate_holds_depth_increases_and_dir_named_after_the_basename() {
        for (src, dest) in [
            ("d/sub/f.txt", "d/sub/sub~/f.txt"),
            ("d/sub~/f.txt", "d/sub~/sub~~/f.txt"),
            ("d/f.txt", "d/f.txt~/f.txt"),
            ("d/sub~/f.txt", "e/sub~/sub~~/f.txt"),
            ("d/sub/f.txt", "e/inner/sub~/f.txt"),
            ("d/a.txt", "e/a.txt~"),
        ] {
            let (app, root, project) = fixture("pred-hold");
            let a = write(&root, src, "v1\n");
            let doc = app.open_document(project, &a).expect("open");
            let b = root.join(dest);
            std::fs::create_dir_all(b.parent().unwrap()).unwrap();
            std::fs::rename(&a, &b).unwrap();
            inject(&app, project, FsEventKind::Renamed, &b, Some(&a));
            let info = app.document(doc).expect("info");
            assert_eq!(info.path, a, "{src} -> {dest} is backup-shaped");
            assert_eq!(
                info.conflict,
                ConflictView::DeletedOnDisk,
                "{src} -> {dest}"
            );
            assert_eq!(std::fs::read_to_string(&b).unwrap(), "v1\n");
        }
        for (src, dest) in [
            ("d/a~/f.txt", "e/a~/f.txt"),
            ("d/sub/f.txt", "e/f.txt"),
            ("x.txt", "y~"),
            ("z.txt", "d~/z.txt"),
        ] {
            let (app, root, project) = fixture("pred-follow");
            let a = write(&root, src, "v1\n");
            let doc = app.open_document(project, &a).expect("open");
            let b = root.join(dest);
            std::fs::create_dir_all(b.parent().unwrap()).unwrap();
            std::fs::rename(&a, &b).unwrap();
            inject(&app, project, FsEventKind::Renamed, &b, Some(&a));
            let info = app.document(doc).expect("info");
            assert_eq!(
                info.path, b,
                "{src} -> {dest} is not a backup of the source"
            );
            assert_eq!(info.conflict, ConflictView::Clean, "{src} -> {dest}");
        }
    }

    /// W20-L2 shape: an API rename plus an external rename in one window
    /// arrives chain-collapsed as Renamed(original -> final) and names no
    /// path of the document (it sits at the intermediate). The batch-end
    /// reconciliation surfaces the missing file; the user follows.
    #[test]
    fn w71_chain_collapsed_rename_surfaces_the_intermediate_doc_at_batch_end() {
        let (app, root, project) = fixture("chain-collapsed");
        let a = write(&root, "a.rs", "fn a() {}\n");
        let doc = app.open_document(project, &a).expect("open a");
        let mid = root.join("mid.rs");
        let fin = root.join("fin.rs");
        app.rename_file(project, &a, &mid).expect("api rename");
        std::fs::rename(&mid, &fin).unwrap();
        let out = inject(&app, project, FsEventKind::Renamed, &fin, Some(&a));
        assert_eq!(app.document(doc).expect("info").path, mid);
        assert!(
            out.iter()
                .all(|e| matches!(e, AppEvent::FileChanged { .. })),
            "{out:?}"
        );
        let mut state = app.state.lock();
        let mut surfaced = Vec::new();
        surface_missing_docs(&mut state, project, &mut surfaced);
        drop(state);
        assert_eq!(offered(&surfaced, doc).len(), 1, "{surfaced:?}");
        assert!(
            surfaced
                .iter()
                .any(|e| matches!(e, AppEvent::RescanNeeded { .. }))
        );
        assert_eq!(
            app.document(doc).expect("info").conflict,
            ConflictView::DeletedOnDisk
        );
        app.follow_move(doc, &fin).expect("follow");
        let info = app.document(doc).expect("info");
        assert_eq!(info.path, fin);
        assert_eq!(info.conflict, ConflictView::Clean);
    }

    #[test]
    fn w71_single_file_rescan_reobserves_the_watched_file_and_follow_retargets_the_watch() {
        let (app, root, _project) = fixture("single-file-rescan");
        let docs = root.parent().unwrap().join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        let file = docs.join("watched.txt");
        std::fs::write(&file, "v1\n").unwrap();
        let ro = app.open_document_read_only(&file).expect("ro");
        let ro_project = {
            let state = app.state.lock();
            state.docs.get(&ro).expect("doc").project
        };
        let installed_by = Instant::now() + Duration::from_secs(10);
        while app
            .state
            .lock()
            .projects
            .get(&ro_project)
            .is_some_and(|p| p.watcher.is_none())
        {
            assert!(
                Instant::now() < installed_by,
                "single-file watcher never installed"
            );
            let _ = app.poll_events(Duration::from_millis(20));
        }
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            reobserve_single_file_watch(&mut state, ro_project, &mut out);
            assert!(
                out.is_empty(),
                "an unchanged present file emits nothing: {out:?}"
            );
        }
        std::fs::write(&file, "v2\n").unwrap();
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            reobserve_single_file_watch(&mut state, ro_project, &mut out);
            assert!(
                out.iter()
                    .any(|e| matches!(e, AppEvent::DocumentReloaded { doc, .. } if *doc == ro)),
                "{out:?}"
            );
        }
        assert_eq!(app.document_text(ro).unwrap_or_default(), "v2\n");
        std::fs::remove_file(&file).unwrap();
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            reobserve_single_file_watch(&mut state, ro_project, &mut out);
            assert_eq!(offered(&out, ro), Vec::new(), "{out:?}");
            assert!(
                out.iter()
                    .any(|e| matches!(e, AppEvent::RescanNeeded { .. })),
                "{out:?}"
            );
        }
        assert_eq!(
            app.document(ro).expect("info").conflict,
            ConflictView::DeletedOnDisk
        );
        let moved = write(&docs, "sub/moved.txt", "v2\n");
        assert_eq!(
            app.reconcile_moves().expect("reconcile"),
            0,
            "W73 R-07d: the watcher has not yet delivered the new directory, so the tree revision is the one the last scan covered"
        );
        let events = super::w26_tests::drain_events(&app);
        assert_eq!(offered(&events, ro).len(), 1, "{events:?}");
        assert_eq!(
            app.reconcile_moves().expect("reconcile"),
            0,
            "the delivered offer already carries the scan of the current tree"
        );
        app.follow_move(ro, &moved)
            .expect("a read-only document follows an explicit move; nothing is written");
        let info = app.document(ro).expect("info");
        assert_eq!(info.path, moved);
        assert_eq!(info.conflict, ConflictView::Clean);
        assert!(info.read_only);
        {
            let state = app.state.lock();
            let watcher = state
                .projects
                .get(&ro_project)
                .and_then(|p| p.watcher.as_ref())
                .expect("watcher");
            assert_eq!(watcher.only(), Some(moved.as_path()));
            assert_eq!(watcher.root(), moved.parent().unwrap());
            assert_eq!(
                state
                    .projects
                    .get(&ro_project)
                    .and_then(|p| p.detached_file.clone()),
                Some(moved.clone())
            );
        }
        let _ = app.poll_events(Duration::from_millis(200));
        std::fs::write(&moved, "v3\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut reloaded = false;
        while Instant::now() < deadline && !reloaded {
            reloaded = app
                .poll_events(Duration::from_millis(50))
                .iter()
                .any(|e| matches!(e, AppEvent::DocumentReloaded { doc, .. } if *doc == ro));
        }
        assert!(
            reloaded,
            "the re-pointed single-file watcher must see writes in the new directory"
        );
        assert_eq!(app.document_text(ro).unwrap_or_default(), "v3\n");
    }
}

#[cfg(test)]
mod w75_tests {
    use super::*;
    use crate::App;
    use crate::types::ConflictResolution;
    use scode_workspace::{
        BoundedDirListing, DirEntry, FileBytes, Metadata, WriteOptions, WriteReport,
    };
    use std::sync::Mutex as StdMutex;

    type QueuedSave = (PathBuf, DocHandle);

    struct SaveOnReadFs {
        inner: std::sync::Arc<dyn FileSystem>,
        state: std::sync::Arc<parking_lot::Mutex<AppState>>,
        saves: std::sync::Arc<StdMutex<Vec<QueuedSave>>>,
    }

    thread_local! {
        static IN_SAVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    impl FileSystem for SaveOnReadFs {
        fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
            let result = self.inner.read(path, max);
            if IN_SAVE.with(|flag| flag.get()) {
                return result;
            }
            let doc = {
                let mut queue = self.saves.lock().unwrap_or_else(|p| p.into_inner());
                queue
                    .iter()
                    .position(|(queued, _)| queued == path)
                    .map(|at| queue.remove(at).1)
            };
            if let Some(doc) = doc {
                let mut state = self
                    .state
                    .try_lock()
                    .expect("the batch content read runs outside the state lock");
                IN_SAVE.with(|flag| flag.set(true));
                // The external write was not observed yet, so the save
                // is refused until the user consents (audit H1); the
                // consented save is the one that must win over the
                // stale batch read.
                let saved = match crate::project::save_locked(&mut state, doc, false) {
                    Err(e) if e.code == scode_proto::ErrorCode::Conflict => {
                        if let Some(entry) = state.docs.get_mut(&doc) {
                            entry.file_state.keep_mine();
                        }
                        crate::project::save_locked(&mut state, doc, false)
                    }
                    other => other,
                };
                IN_SAVE.with(|flag| flag.set(false));
                saved.expect("save inside the window");
            }
            result
        }
        fn write_atomic(
            &self,
            path: &Path,
            bytes: &[u8],
            opts: WriteOptions,
        ) -> ScodeResult<WriteReport> {
            self.inner.write_atomic(path, bytes, opts)
        }
        fn metadata(&self, path: &Path) -> ScodeResult<Metadata> {
            self.inner.metadata(path)
        }
        fn read_dir(&self, path: &Path) -> ScodeResult<Vec<DirEntry>> {
            self.inner.read_dir(path)
        }
        fn read_dir_bounded(
            &self,
            path: &Path,
            max_entries: usize,
        ) -> ScodeResult<BoundedDirListing> {
            self.inner.read_dir_bounded(path, max_entries)
        }
        fn create_dir_all(&self, path: &Path) -> ScodeResult<()> {
            self.inner.create_dir_all(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> ScodeResult<()> {
            self.inner.rename(from, to)
        }
        fn remove(&self, path: &Path, trash: bool) -> ScodeResult<()> {
            self.inner.remove(path, trash)
        }
    }

    fn fixture(files: &[(&str, &str)]) -> (App, PathBuf, ProjectHandle) {
        let (app, root, project) = super::w26_tests::w26_fixture();
        for (rel, text) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        }
        let _ = app.poll_events(Duration::from_millis(200));
        app.state
            .lock()
            .projects
            .get_mut(&project)
            .unwrap()
            .watcher
            .take();
        (app, root, project)
    }

    fn install_save_on_read(app: &App) -> std::sync::Arc<StdMutex<Vec<QueuedSave>>> {
        let saves = std::sync::Arc::new(StdMutex::new(Vec::new()));
        let mut state = app.state.lock();
        let inner = state.fs.clone();
        state.fs = std::sync::Arc::new(SaveOnReadFs {
            inner,
            state: app.state.clone(),
            saves: saves.clone(),
        });
        saves
    }

    fn queue_save(saves: &StdMutex<Vec<QueuedSave>>, path: &Path, doc: DocHandle) {
        saves
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((path.to_path_buf(), doc));
    }

    fn queue(
        app: &App,
        project: ProjectHandle,
        events: &[(FsEventKind, PathBuf, Option<PathBuf>)],
    ) {
        let mut state = app.state.lock();
        let proj = state.projects.get_mut(&project).unwrap();
        for (kind, path, old) in events {
            proj.pending_fs_events.push_back(FsEvent {
                kind: *kind,
                path: path.clone(),
                old_path: old.clone(),
                cookie: None,
            });
        }
    }

    fn poll_all(app: &App, project: ProjectHandle) -> (Vec<AppEvent>, usize) {
        let mut out = Vec::new();
        let mut polls = 0;
        while app
            .state
            .lock()
            .projects
            .get(&project)
            .is_some_and(|p| !p.pending_fs_events.is_empty())
        {
            polls += 1;
            out.extend(app.poll_events(Duration::from_millis(20)));
        }
        (out, polls)
    }

    fn renamed(from: &Path, to: &Path) -> (FsEventKind, PathBuf, Option<PathBuf>) {
        (
            FsEventKind::Renamed,
            to.to_path_buf(),
            Some(from.to_path_buf()),
        )
    }

    fn modified(path: &Path) -> (FsEventKind, PathBuf, Option<PathBuf>) {
        (FsEventKind::Modified, path.to_path_buf(), None)
    }

    fn removed(path: &Path) -> (FsEventKind, PathBuf, Option<PathBuf>) {
        (FsEventKind::Removed, path.to_path_buf(), None)
    }

    fn created(path: &Path) -> (FsEventKind, PathBuf, Option<PathBuf>) {
        (FsEventKind::Created, path.to_path_buf(), None)
    }

    fn inject(
        app: &App,
        project: ProjectHandle,
        events: &[(FsEventKind, PathBuf, Option<PathBuf>)],
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_batch(&mut state, project, &to_fs_events(events), &mut out);
        out
    }

    fn to_fs_events(events: &[(FsEventKind, PathBuf, Option<PathBuf>)]) -> Vec<FsEvent> {
        events
            .iter()
            .map(|(kind, path, old)| FsEvent {
                kind: *kind,
                path: path.clone(),
                old_path: old.clone(),
                cookie: None,
            })
            .collect()
    }

    fn reloads(out: &[AppEvent], doc: DocHandle) -> usize {
        out.iter()
            .filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc))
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

    fn state_of(app: &App, doc: DocHandle) -> (PathBuf, ConflictView, bool, String) {
        let info = app.document(doc).expect("info");
        (
            info.path.clone(),
            info.conflict,
            info.dirty,
            app.document_text(doc).unwrap_or_default(),
        )
    }

    fn disk_hash_of(app: &App, doc: DocHandle) -> u64 {
        app.state
            .lock()
            .docs
            .get(&doc)
            .unwrap()
            .file_state
            .disk_hash
    }

    fn open(app: &App, project: ProjectHandle, path: &Path, edit: Option<&str>) -> DocHandle {
        let doc = app.open_document(project, path).expect("open doc");
        if let Some(text) = edit {
            app.document_edited(doc, text).unwrap();
        }
        doc
    }

    fn deleted_and_kept(app: &App, project: ProjectHandle, doc: DocHandle, path: &Path) {
        std::fs::remove_file(path).unwrap();
        let out = inject(app, project, &[removed(path)]);
        assert_eq!(
            views(&out, doc),
            vec![ConflictView::DeletedOnDisk],
            "fixture: the removal is observed: {out:?}"
        );
        app.resolve_conflict(doc, ConflictResolution::KeepMine)
            .expect("keep mine");
        let entry = app.state.lock().docs.get(&doc).unwrap().file_state.clone();
        assert!(
            entry.deleted && entry.consented && !entry.conflict,
            "fixture: {entry:?}"
        );
    }

    #[test]
    fn w75_batch_read_before_a_save_never_reverts_the_saved_text() {
        let (app, root, project) = fixture(&[("a.txt", "OLD\n")]);
        let a = root.join("a.txt");
        let doc = open(&app, project, &a, Some("USER\n"));
        std::fs::write(&a, "EXT\n").unwrap();
        let saves = install_save_on_read(&app);
        queue_save(&saves, &a, doc);
        queue(&app, project, &[modified(&a)]);
        let out = app.poll_events(Duration::from_millis(20));
        let (path, view, dirty, text) = state_of(&app, doc);
        let echo = super::w26_tests::drain_events(&app);
        assert_eq!(
            (path.clone(), view, dirty, text.clone()),
            (a.clone(), ConflictView::Clean, false, "USER\n".to_string()),
            "the buffer keeps the saved text: {out:?} {echo:?}"
        );
        assert_eq!(text, std::fs::read_to_string(&a).unwrap());
        assert_eq!(
            disk_hash_of(&app, doc),
            hash_bytes(b"USER\n"),
            "disk_hash is the saved one"
        );
        assert_eq!(
            reloads(&out, doc) + reloads(&echo, doc),
            0,
            "no reload with the stale bytes: {out:?} {echo:?}"
        );
    }

    #[test]
    fn w75_same_bytes_save_inside_the_batch_window_is_not_reverted() {
        let (app, root, project) = fixture(&[("a.txt", "OLD\n")]);
        let a = root.join("a.txt");
        let doc = open(&app, project, &a, Some("USER\n"));
        app.document_edited(doc, "OLD\n").unwrap();
        std::fs::write(&a, "EXT\n").unwrap();
        let before = disk_hash_of(&app, doc);
        let saves = install_save_on_read(&app);
        queue_save(&saves, &a, doc);
        queue(&app, project, &[modified(&a)]);
        let out = app.poll_events(Duration::from_millis(20));
        let (path, view, dirty, text) = state_of(&app, doc);
        let echo = super::w26_tests::drain_events(&app);
        assert_eq!(
            (path, view, dirty, text.clone()),
            (a.clone(), ConflictView::Clean, false, "OLD\n".to_string()),
            "a save writing the previous bytes still wins over the stale read: {out:?} {echo:?}"
        );
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "OLD\n");
        assert_eq!(disk_hash_of(&app, doc), before);
        assert_eq!(reloads(&out, doc) + reloads(&echo, doc), 0);
    }

    #[test]
    fn w75_removal_observed_before_a_consented_save_does_not_re_delete_the_document() {
        let (app, root, project) = fixture(&[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let (a, b) = (root.join("a.txt"), root.join("b.txt"));
        let doc = open(&app, project, &a, Some("USER\n"));
        let other = open(&app, project, &b, None);
        deleted_and_kept(&app, project, doc, &a);
        let saves = install_save_on_read(&app);
        queue_save(&saves, &b, doc);
        queue(&app, project, &[removed(&a), modified(&b)]);
        let out = app.poll_events(Duration::from_millis(20));
        let (path, view, dirty, text) = state_of(&app, doc);
        let entry = app.state.lock().docs.get(&doc).unwrap().file_state.clone();
        assert_eq!(
            (path, view, dirty, text.clone()),
            (a.clone(), ConflictView::Clean, false, "USER\n".to_string()),
            "the saved document is present, not deleted: {out:?}"
        );
        assert!(!entry.deleted, "{entry:?}");
        assert_eq!(
            views(&out, doc),
            Vec::<ConflictView>::new(),
            "no DeletedOnDisk for a document whose save landed inside the window: {out:?}"
        );
        assert!(
            !out.iter()
                .any(|e| matches!(e, AppEvent::MoveCandidates { doc: d, .. } if *d == doc)),
            "{out:?}"
        );
        assert_eq!(app.document(other).unwrap().conflict, ConflictView::Clean);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "USER\n");
    }

    #[test]
    fn w75_reconcile_heal_read_before_a_save_never_shows_the_stale_bytes() {
        let (app, root, project) = fixture(&[("a.txt", "OLD\n")]);
        let a = root.join("a.txt");
        let doc = open(&app, project, &a, Some("USER\n"));
        deleted_and_kept(&app, project, doc, &a);
        std::fs::write(&a, "EXT\n").unwrap();
        let saves = install_save_on_read(&app);
        queue_save(&saves, &a, doc);
        app.reconcile_moves().expect("reconcile");
        let (path, view, dirty, text) = state_of(&app, doc);
        let out = super::w26_tests::drain_events(&app);
        assert_eq!(
            (path, view, dirty, text.clone()),
            (a.clone(), ConflictView::Clean, false, "USER\n".to_string()),
            "the heal keeps the saved text: {out:?}"
        );
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "USER\n");
        assert_eq!(disk_hash_of(&app, doc), hash_bytes(b"USER\n"));
        assert_eq!(reloads(&out, doc), 0, "{out:?}");
        assert_ne!(
            views(&out, doc).first(),
            Some(&ConflictView::ChangedOnDisk),
            "{out:?}"
        );
    }

    #[test]
    fn w75_swap_straddling_the_poll_chunk_boundary_keeps_each_document_on_its_file() {
        let (app, root, project) = fixture(&[("a.txt", "A\n"), ("b.txt", "B\n")]);
        let (a, b, t) = (root.join("a.txt"), root.join("b.txt"), root.join("t"));
        let da = open(&app, project, &a, None);
        let db = open(&app, project, &b, None);
        std::fs::rename(&a, &t).unwrap();
        std::fs::rename(&b, &a).unwrap();
        std::fs::rename(&t, &b).unwrap();
        let mut events: Vec<(FsEventKind, PathBuf, Option<PathBuf>)> = Vec::new();
        for i in 0..255 {
            let filler = root.join(format!("n{i:03}.txt"));
            std::fs::write(&filler, "n\n").unwrap();
            events.push(created(&filler));
        }
        events.push(renamed(&a, &b));
        events.push(renamed(&b, &a));
        queue(&app, project, &events);
        let (out, polls) = poll_all(&app, project);
        let (pa, va, _, ta) = state_of(&app, da);
        let (pb, vb, _, tb) = state_of(&app, db);
        assert_eq!(polls, 2, "257 events span two poll chunks");
        assert_eq!(
            (pa, va, ta),
            (b.clone(), ConflictView::Clean, "A\n".to_string()),
            "document A stays on its own file: {out:?}"
        );
        assert_eq!(
            (pb, vb, tb),
            (a.clone(), ConflictView::Clean, "B\n".to_string()),
            "document B stays on its own file: {out:?}"
        );
    }

    #[test]
    fn w75_folder_then_file_rename_in_one_batch_lands_the_document_on_its_final_file() {
        for coalesced in [false, true] {
            let (app, root, project) = fixture(&[("d/f.txt", "F\n")]);
            let (d, e, x) = (root.join("d"), root.join("e"), root.join("x.txt"));
            let doc = open(&app, project, &d.join("f.txt"), None);
            std::fs::rename(&d, &e).unwrap();
            std::fs::rename(e.join("f.txt"), &x).unwrap();
            let raw = to_fs_events(&[renamed(&d, &e), renamed(&e.join("f.txt"), &x)]);
            let events = if coalesced {
                scode_workspace::coalesce(&raw)
            } else {
                raw
            };
            let mut state = app.state.lock();
            let mut out = Vec::new();
            process_fs_batch(&mut state, project, &events, &mut out);
            drop(state);
            let (path, view, _, text) = state_of(&app, doc);
            assert_eq!(
                (path, view, text),
                (x.clone(), ConflictView::Clean, "F\n".to_string()),
                "coalesced = {coalesced}: the second rename continues the chain: {out:?}"
            );
        }
    }

    #[test]
    fn w75_folder_then_subfolder_rename_chain_in_one_batch_lands_the_document_on_its_final_file() {
        let (app, root, project) = fixture(&[("d/sub/f.txt", "F\n")]);
        let (d, e, g) = (root.join("d"), root.join("e"), root.join("g"));
        let doc = open(&app, project, &d.join("sub/f.txt"), None);
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(e.join("sub"), &g).unwrap();
        let out = inject(
            &app,
            project,
            &[renamed(&d, &e), renamed(&e.join("sub"), &g)],
        );
        let (path, view, _, text) = state_of(&app, doc);
        assert_eq!(
            (path, view, text),
            (g.join("f.txt"), ConflictView::Clean, "F\n".to_string()),
            "{out:?}"
        );
    }

    #[test]
    fn w75_out_of_order_folder_then_file_renames_are_settled_at_batch_end() {
        let (app, root, project) = fixture(&[("d/f.txt", "F\n")]);
        let (d, e, x) = (root.join("d"), root.join("e"), root.join("x.txt"));
        let doc = open(&app, project, &d.join("f.txt"), None);
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(e.join("f.txt"), &x).unwrap();
        let out = inject(
            &app,
            project,
            &[renamed(&e.join("f.txt"), &x), renamed(&d, &e)],
        );
        let (path, view, _, text) = state_of(&app, doc);
        assert_eq!(
            (path, view, text),
            (x.clone(), ConflictView::Clean, "F\n".to_string()),
            "{out:?}"
        );
    }

    #[test]
    fn w75_swap_with_one_document_open_keeps_it_on_its_own_file() {
        let (app, root, project) = fixture(&[("a.txt", "A\n"), ("b.txt", "B\n")]);
        let (a, b, t) = (root.join("a.txt"), root.join("b.txt"), root.join("t"));
        let doc = open(&app, project, &a, None);
        std::fs::rename(&a, &t).unwrap();
        std::fs::rename(&b, &a).unwrap();
        std::fs::rename(&t, &b).unwrap();
        let events = vec![
            FsEvent::renamed(&a, &b).with_cookie(Some(1)),
            FsEvent::renamed(&b, &a).with_cookie(Some(2)),
        ];
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_batch(&mut state, project, &events, &mut out);
        drop(state);
        let (path, view, _, text) = state_of(&app, doc);
        assert_eq!(
            (path, view, text),
            (b.clone(), ConflictView::Clean, "A\n".to_string()),
            "the second rename of the swap is not a chain of the first: {out:?}"
        );
    }

    #[test]
    fn w75_backup_predicate_holds_jetbrains_safe_write_names() {
        for dest in [
            "f.txt___jb_old___",
            "f.txt___jb_tmp___",
            ".jb_old___f.txt",
            ".jb_tmp___f.txt",
            ".jb_oldf.txt",
            ".jb_tmpf.txt",
        ] {
            assert!(
                backup_name_matches("f.txt", dest),
                "{dest} is a JetBrains safe-write name of f.txt"
            );
        }
        for (source, dest) in [
            ("f.txt", "f.txt___jb_other___"),
            ("f.txt", "g.txt___jb_old___"),
            ("f.txt", "f.txt___jb_old___x"),
            ("f.txt", "x.jb_old___f.txt"),
            ("f.txt", "f.txt"),
        ] {
            assert!(
                !backup_name_matches(source, dest),
                "{dest} is not a safe-write name of {source}"
            );
        }
        let root = Path::new("/proj");
        assert!(backup_destination(
            root,
            Path::new("/proj/d/f.txt"),
            Path::new("/proj/d___jb_old___/f.txt")
        ));
        assert!(backup_destination(
            root,
            Path::new("/proj/d/f.txt"),
            Path::new("/proj/.jb_old___d/f.txt")
        ));
    }

    #[test]
    fn w75_jetbrains_safe_write_keeps_the_document_on_the_real_file() {
        let (app, root, project) = fixture(&[("d/f.txt", "V1\n")]);
        let f = root.join("d/f.txt");
        let (old, tmp) = (
            root.join("d/f.txt___jb_old___"),
            root.join("d/f.txt___jb_tmp___"),
        );
        let doc = open(&app, project, &f, None);
        std::fs::rename(&f, &old).unwrap();
        std::fs::write(&tmp, "V2\n").unwrap();
        std::fs::rename(&tmp, &f).unwrap();
        let out = inject(
            &app,
            project,
            &[
                renamed(&f, &old),
                renamed(&root.join("d/f.txt___jb_tmp___"), &f),
            ],
        );
        let (path, view, _, text) = state_of(&app, doc);
        assert_eq!(
            (path, view, text),
            (f.clone(), ConflictView::Clean, "V2\n".to_string()),
            "the document follows the replacement at its own path: {out:?}"
        );
        assert_eq!(reloads(&out, doc), 1, "{out:?}");
        std::fs::remove_file(&old).unwrap();
        let out = inject(&app, project, &[removed(&old)]);
        let (path, view, _, text) = state_of(&app, doc);
        assert_eq!(
            (path, view, text),
            (f.clone(), ConflictView::Clean, "V2\n".to_string()),
            "deleting the old file names no open document: {out:?}"
        );
    }
}

#[cfg(test)]
mod w77_tests {
    use super::*;
    use crate::types::ConflictResolution;
    use crate::{App, OpenOpts, SharedSink};
    use scode_proto::{DocId, DocumentSource, ErrorCode};
    use scode_workspace::{
        BoundedDirListing, DirEntry, FileBytes, Metadata, WriteOptions, WriteReport,
    };
    use std::sync::Arc;
    use std::sync::Mutex as StdMutex;

    type Action = Box<dyn FnOnce() + Send>;

    struct ActionOnReadFs {
        inner: Arc<dyn FileSystem>,
        actions: Arc<StdMutex<Vec<(PathBuf, Action)>>>,
    }

    impl FileSystem for ActionOnReadFs {
        fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
            let action = self
                .actions
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .extract_if(.., |(queued, _)| queued == path)
                .next()
                .map(|(_, action)| action);
            let result = self.inner.read(path, max);
            if let Some(action) = action {
                action();
            }
            result
        }
        fn read_range(&self, path: &Path, offset: u64, len: usize) -> ScodeResult<Vec<u8>> {
            self.inner.read_range(path, offset, len)
        }
        fn write_atomic(
            &self,
            path: &Path,
            bytes: &[u8],
            opts: WriteOptions,
        ) -> ScodeResult<WriteReport> {
            self.inner.write_atomic(path, bytes, opts)
        }
        fn metadata(&self, path: &Path) -> ScodeResult<Metadata> {
            self.inner.metadata(path)
        }
        fn read_dir(&self, path: &Path) -> ScodeResult<Vec<DirEntry>> {
            self.inner.read_dir(path)
        }
        fn read_dir_bounded(
            &self,
            path: &Path,
            max_entries: usize,
        ) -> ScodeResult<BoundedDirListing> {
            self.inner.read_dir_bounded(path, max_entries)
        }
        fn create_dir_all(&self, path: &Path) -> ScodeResult<()> {
            self.inner.create_dir_all(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> ScodeResult<()> {
            self.inner.rename(from, to)
        }
        fn remove(&self, path: &Path, trash: bool) -> ScodeResult<()> {
            self.inner.remove(path, trash)
        }
    }

    fn fixture(files: &[(&str, &str)]) -> (App, PathBuf, PathBuf, ProjectHandle) {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let base = root.parent().unwrap().to_path_buf();
        for (rel, text) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        }
        let _ = app.poll_events(Duration::from_millis(200));
        app.state
            .lock()
            .projects
            .get_mut(&project)
            .unwrap()
            .watcher
            .take();
        (app, root, base, project)
    }

    fn open_shared(
        app: &App,
        project: ProjectHandle,
        path: &Path,
        doc_id: u32,
        text: &str,
    ) -> (DocHandle, crate::testing::ShadowFakeDocument) {
        let fake = crate::testing::ShadowFakeDocument::new(DocId::new(doc_id), text);
        let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
        let sink: SharedSink = Arc::new(StdMutex::new(fake.clone()));
        let doc = app
            .open_document_shared(project, path, &OpenOpts::default(), source, sink)
            .expect("open shared");
        (doc, fake)
    }

    fn install_action_on_read(app: &App) -> Arc<StdMutex<Vec<(PathBuf, Action)>>> {
        let actions = Arc::new(StdMutex::new(Vec::new()));
        let mut state = app.state.lock();
        let inner = state.fs.clone();
        state.fs = Arc::new(ActionOnReadFs {
            inner,
            actions: actions.clone(),
        });
        actions
    }

    fn on_read(actions: &Arc<StdMutex<Vec<(PathBuf, Action)>>>, path: &Path, action: Action) {
        actions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((path.to_path_buf(), action));
    }

    fn open(app: &App, project: ProjectHandle, path: &Path, edit: Option<&str>) -> DocHandle {
        let doc = app.open_document(project, path).expect("open doc");
        if let Some(text) = edit {
            app.document_edited(doc, text).unwrap();
        }
        doc
    }

    fn queue(
        app: &App,
        project: ProjectHandle,
        events: &[(FsEventKind, PathBuf, Option<PathBuf>)],
    ) {
        let mut state = app.state.lock();
        let proj = state.projects.get_mut(&project).unwrap();
        for (kind, path, old) in events {
            proj.pending_fs_events.push_back(FsEvent {
                kind: *kind,
                path: path.clone(),
                old_path: old.clone(),
                cookie: None,
            });
        }
    }

    fn pending(app: &App, project: ProjectHandle) -> usize {
        app.state
            .lock()
            .projects
            .get(&project)
            .map_or(0, |p| p.pending_fs_events.len())
    }

    fn inject(
        app: &App,
        project: ProjectHandle,
        events: &[(FsEventKind, PathBuf, Option<PathBuf>)],
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_batch(&mut state, project, &to_fs_events(events), &mut out);
        out
    }

    fn to_fs_events(events: &[(FsEventKind, PathBuf, Option<PathBuf>)]) -> Vec<FsEvent> {
        events
            .iter()
            .map(|(kind, path, old)| FsEvent {
                kind: *kind,
                path: path.clone(),
                old_path: old.clone(),
                cookie: None,
            })
            .collect()
    }

    fn poll_all(app: &App, project: ProjectHandle) -> (Vec<AppEvent>, usize) {
        let mut out = Vec::new();
        let mut polls = 0;
        while pending(app, project) > 0 {
            polls += 1;
            out.extend(app.poll_events(Duration::from_millis(20)));
        }
        (out, polls)
    }

    fn renamed(from: &Path, to: &Path) -> (FsEventKind, PathBuf, Option<PathBuf>) {
        (
            FsEventKind::Renamed,
            to.to_path_buf(),
            Some(from.to_path_buf()),
        )
    }

    fn modified(path: &Path) -> (FsEventKind, PathBuf, Option<PathBuf>) {
        (FsEventKind::Modified, path.to_path_buf(), None)
    }

    fn removed(path: &Path) -> (FsEventKind, PathBuf, Option<PathBuf>) {
        (FsEventKind::Removed, path.to_path_buf(), None)
    }

    fn created(path: &Path) -> (FsEventKind, PathBuf, Option<PathBuf>) {
        (FsEventKind::Created, path.to_path_buf(), None)
    }

    fn views(out: &[AppEvent], doc: DocHandle) -> Vec<ConflictView> {
        out.iter()
            .filter_map(|e| match e {
                AppEvent::Conflict { doc: d, view } if *d == doc => Some(*view),
                _ => None,
            })
            .collect()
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

    fn file_changed(out: &[AppEvent]) -> Vec<PathBuf> {
        out.iter()
            .filter_map(|e| match e {
                AppEvent::FileChanged { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect()
    }

    fn file_state_of(app: &App, doc: DocHandle) -> scode_workspace::DocFileState {
        app.state.lock().docs.get(&doc).unwrap().file_state.clone()
    }

    fn state_of(app: &App, doc: DocHandle) -> (PathBuf, ConflictView, String) {
        let info = app.document(doc).expect("info");
        (
            info.path.clone(),
            info.conflict,
            app.document_text(doc).unwrap_or_default(),
        )
    }

    fn queued_events(app: &App) -> usize {
        app.state.lock().events.len()
    }

    fn keystroke_on_read(app: &App, path: &Path, fake: &crate::testing::ShadowFakeDocument) {
        let actions = install_action_on_read(app);
        let fake = fake.clone();
        on_read(
            &actions,
            path,
            Box::new(move || {
                let at = u32::try_from(fake.text().encode_utf16().count()).unwrap();
                fake.insert_utf16(at, "X")
                    .expect("keystroke inside the window");
            }),
        );
    }

    #[test]
    fn w77_shared_keystroke_inside_the_window_makes_the_file_state_dirty_and_conflicting() {
        let (app, root, _base, project) = fixture(&[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let (a, b) = (root.join("a.txt"), root.join("b.txt"));
        let _other = open(&app, project, &b, None);
        let (doc, fake) = open_shared(&app, project, &a, 7701, "OLD\n");
        std::fs::write(&a, "EXT\n").unwrap();
        keystroke_on_read(&app, &b, &fake);
        queue(&app, project, &[modified(&a), modified(&b)]);
        let out = app.poll_events(Duration::from_millis(20));
        let fs = file_state_of(&app, doc);
        assert_eq!(
            (fs.mirror_rev, fs.saved_rev),
            (1, 0),
            "the keystroke is drained before the branch: {fs:?} {out:?}"
        );
        assert!(
            fs.conflict && !fs.consented && !fs.deleted,
            "file_state agrees with Conflict(ChangedOnDisk): {fs:?} {out:?}"
        );
        assert_eq!(views(&out, doc), vec![ConflictView::ChangedOnDisk]);
        assert_eq!(
            app.document(doc).unwrap().conflict,
            ConflictView::ChangedOnDisk
        );
        let refused = app.save_document(doc).map_err(|e| e.code);
        assert_eq!(refused, Err(ErrorCode::Conflict), "save without KeepMine");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "EXT\n");
        app.resolve_conflict(doc, ConflictResolution::KeepMine)
            .expect("keep mine");
        app.save_document(doc).expect("consented save");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "OLD\nX");
    }

    #[test]
    fn w77_shared_keystroke_inside_the_window_then_a_removal_keeps_the_dirty_deletion_conflict() {
        let (app, root, _base, project) = fixture(&[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let (a, b) = (root.join("a.txt"), root.join("b.txt"));
        let _other = open(&app, project, &b, None);
        let (doc, fake) = open_shared(&app, project, &a, 7702, "OLD\n");
        std::fs::remove_file(&a).unwrap();
        keystroke_on_read(&app, &b, &fake);
        queue(&app, project, &[removed(&a), modified(&b)]);
        let out = app.poll_events(Duration::from_millis(20));
        let fs = file_state_of(&app, doc);
        assert_eq!(
            (fs.mirror_rev, fs.saved_rev),
            (1, 0),
            "the keystroke is drained before the removal is recorded: {fs:?} {out:?}"
        );
        assert!(
            fs.deleted && fs.conflict && !fs.consented,
            "a dirty deletion carries its conflict: {fs:?} {out:?}"
        );
        assert_eq!(views(&out, doc), vec![ConflictView::DeletedOnDisk]);
        assert_eq!(
            app.save_document(doc).map_err(|e| e.code),
            Err(ErrorCode::Conflict)
        );
        app.resolve_conflict(doc, ConflictResolution::KeepMine)
            .expect("keep mine");
        app.save_document(doc).expect("consented save");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "OLD\nX");
    }

    #[test]
    fn w77_every_doc_less_rename_announces_its_destination_once() {
        let (app, root, _base, project) =
            fixture(&[("u.txt", "U\n"), ("d/v.txt", "V\n"), ("d/w.txt", "W\n")]);
        let (d, e, v, z) = (
            root.join("d"),
            root.join("e"),
            root.join("d/v.txt"),
            root.join("d/z.txt"),
        );
        let doc = open(&app, project, &root.join("u.txt"), None);
        std::fs::rename(&v, &z).unwrap();
        std::fs::rename(&d, &e).unwrap();
        let out = inject(&app, project, &[renamed(&v, &z), renamed(&d, &e)]);
        let announced = file_changed(&out);
        assert_eq!(
            announced.iter().filter(|p| *p == &z).count(),
            1,
            "a file rename naming no document announces its destination: {out:?}"
        );
        assert_eq!(
            announced.iter().filter(|p| *p == &e).count(),
            1,
            "a folder rename naming no document announces its destination: {out:?}"
        );
        assert!(
            announced.iter().all(|p| p != &v && p != &d),
            "no source path is announced: {out:?}"
        );
        assert_eq!(app.document(doc).unwrap().conflict, ConflictView::Clean);
    }

    #[test]
    fn w77_doc_less_renames_that_never_carry_announce_once_across_the_fixpoint() {
        let (app, root, _base, project) = fixture(&[("a.txt", "A\n"), ("u.txt", "U\n")]);
        let (a, u, v, w) = (
            root.join("a.txt"),
            root.join("u.txt"),
            root.join("v.txt"),
            root.join("w.txt"),
        );
        let doc = open(&app, project, &a, None);
        std::fs::rename(&u, &v).unwrap();
        std::fs::rename(&v, &u).unwrap();
        std::fs::rename(&u, &w).unwrap();
        let out = inject(
            &app,
            project,
            &[renamed(&u, &v), renamed(&v, &u), renamed(&u, &w)],
        );
        let announced = file_changed(&out);
        assert_eq!(
            announced,
            vec![v.clone(), u.clone(), w.clone()],
            "each destination is announced once, whatever the fixpoint retries: {out:?}"
        );
        assert_eq!(app.document(doc).unwrap().path, a);
        assert_eq!(app.document(doc).unwrap().conflict, ConflictView::Clean);
    }

    #[test]
    fn w77_real_watcher_rename_of_an_unopened_file_announces_its_new_path() {
        let (app, root, _project) = super::w26_tests::w26_fixture();
        let (from, to) = (root.join("d/v.txt"), root.join("d/z.txt"));
        std::fs::create_dir_all(root.join("d")).unwrap();
        std::fs::write(&from, "V\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let _ = app.poll_events(Duration::from_millis(20));
        }
        std::fs::rename(&from, &to).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut seen = false;
        while Instant::now() < deadline && !seen {
            seen = app
                .poll_events(Duration::from_millis(50))
                .iter()
                .any(|e| matches!(e, AppEvent::FileChanged { path, .. } if *path == to));
        }
        assert!(
            seen,
            "the real watcher's rename of an unopened file announces FileChanged({})",
            to.display()
        );
    }

    fn between_chunks_fixture(
        label: &str,
    ) -> (
        App,
        ProjectHandle,
        DocHandle,
        DocHandle,
        PathBuf,
        PathBuf,
        PathBuf,
    ) {
        let (app, root, base, project) = fixture(&[("d/f.txt", "F\n"), ("g.txt", "G\n")]);
        let doc = open(&app, project, &root.join("d/f.txt"), None);
        let g = open(&app, project, &root.join("g.txt"), None);
        let (d, e, x) = (root.join("d"), root.join("e"), root.join("x.txt"));
        let gone = base.join("gone");
        std::fs::create_dir_all(&gone).unwrap();
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(e.join("f.txt"), &x).unwrap();
        std::fs::rename(root.join("g.txt"), gone.join("g.txt")).unwrap();
        let mut events: Vec<(FsEventKind, PathBuf, Option<PathBuf>)> = Vec::new();
        for i in 0..254 {
            let filler = root.join(format!("{label}{i:03}.txt"));
            std::fs::write(&filler, "n\n").unwrap();
            events.push(created(&filler));
        }
        events.push(removed(&root.join("g.txt")));
        events.push(renamed(&d, &e));
        events.push(renamed(&e.join("f.txt"), &x));
        assert_eq!(events.len(), 257);
        queue(&app, project, &events);
        assert_eq!(pending(&app, project), 257);
        let _ = app.poll_events(Duration::from_millis(20));
        assert_eq!(pending(&app, project), 1, "one event waits for chunk 2");
        assert_eq!(
            state_of(&app, doc),
            (e.join("f.txt"), ConflictView::Clean, "F\n".into())
        );
        (app, project, doc, g, e, x, root.join("g.txt"))
    }

    #[test]
    fn w77_reconcile_between_the_chunks_of_a_257_event_batch_changes_nothing_the_batch_touches() {
        let (app, project, doc, g, e, x, g_path) = between_chunks_fixture("w77rc");
        let changed = app.reconcile_moves().expect("reconcile between chunks");
        assert_eq!(
            (changed, queued_events(&app)),
            (0, 0),
            "the reconcile emits nothing while the batch is in progress"
        );
        assert_eq!(
            state_of(&app, doc),
            (e.join("f.txt"), ConflictView::Clean, "F\n".into())
        );
        assert_eq!(app.document(g).unwrap().conflict, ConflictView::Clean);
        let (out, polls) = poll_all(&app, project);
        assert_eq!(polls, 1);
        assert_eq!(
            state_of(&app, doc),
            (x.clone(), ConflictView::Clean, "F\n".to_string()),
            "chunk 2 carries the chain document to its final file: {out:?}"
        );
        assert!(offers(&out, doc).is_empty(), "{out:?}");
        assert_eq!(
            app.document(g).unwrap().conflict,
            ConflictView::DeletedOnDisk
        );
        assert!(!g_path.exists());
    }

    #[test]
    fn w77_surface_missing_docs_between_the_chunks_of_a_257_event_batch_touches_nothing_the_batch_carries()
     {
        let (app, project, doc, g, e, x, _g_path) = between_chunks_fixture("w77sm");
        let surfaced = {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            surface_missing_docs(&mut state, project, &mut out);
            out
        };
        assert!(
            surfaced.is_empty(),
            "surface_missing_docs emits nothing while the batch is in progress: {surfaced:?}"
        );
        assert_eq!(
            state_of(&app, doc),
            (e.join("f.txt"), ConflictView::Clean, "F\n".into())
        );
        let (out, polls) = poll_all(&app, project);
        assert_eq!(polls, 1);
        assert_eq!(
            state_of(&app, doc),
            (x.clone(), ConflictView::Clean, "F\n".to_string()),
            "chunk 2 carries the chain document to its final file: {out:?}"
        );
        assert_eq!(
            app.document(g).unwrap().conflict,
            ConflictView::DeletedOnDisk
        );
    }

    #[test]
    fn w77_a_deleted_document_both_touched_and_reoffered_by_one_batch_offers_each_candidate_once() {
        let (app, root, _base, project) = fixture(&[("a.txt", "X\n"), ("b.txt", "B\n")]);
        let (a, y, z, w) = (
            root.join("a.txt"),
            root.join("y.txt"),
            root.join("z.txt"),
            root.join("w.txt"),
        );
        let doc = open(&app, project, &a, None);
        let _other = open(&app, project, &root.join("b.txt"), None);
        std::fs::write(&y, "X\n").unwrap();
        std::fs::write(&z, "X\n").unwrap();
        std::fs::remove_file(&a).unwrap();
        let first = inject(&app, project, &[removed(&a)]);
        assert_eq!(
            offers(&first, doc),
            vec![vec!["y.txt".to_string(), "z.txt".to_string()]],
            "fixture: the first offer {first:?}"
        );
        std::fs::write(&w, "X\n").unwrap();
        let out = inject(&app, project, &[removed(&a), renamed(&a, &y)]);
        assert_eq!(
            offers(&out, doc),
            vec![vec![
                "w.txt".to_string(),
                "y.txt".to_string(),
                "z.txt".to_string()
            ]],
            "one scan, one offer, each candidate once: {out:?}"
        );
        assert_eq!(
            app.document(doc).unwrap().conflict,
            ConflictView::DeletedOnDisk
        );
    }

    #[test]
    fn w77_bare_jetbrains_backup_components_hold_the_document_on_the_real_file() {
        let root = Path::new("/proj");
        for dest in [
            "/proj/.jb_old/f.txt",
            "/proj/.jb_tmp/f.txt",
            "/proj/___jb_old___/f.txt",
            "/proj/___jb_tmp___/f.txt",
            "/proj/x/.jb_old/f.txt",
            "/proj/.jb_old",
        ] {
            assert!(
                backup_destination(root, Path::new("/proj/f.txt"), Path::new(dest)),
                "{dest} has a bare JetBrains backup component"
            );
        }
        for dest in [
            "/proj/.jb_oldd/f.txt",
            "/proj/jb_old/f.txt",
            "/proj/e/f.txt",
        ] {
            assert!(
                !backup_destination(root, Path::new("/proj/f.txt"), Path::new(dest)),
                "{dest} is not a bare JetBrains backup component"
            );
        }
        for marker in [".jb_old", ".jb_tmp", "___jb_old___", "___jb_tmp___"] {
            let (app, root, _base, project) = fixture(&[("f.txt", "V1\n"), ("b.txt", "B\n")]);
            let f = root.join("f.txt");
            let doc = open(&app, project, &f, None);
            let _other = open(&app, project, &root.join("b.txt"), None);
            let stale = root.join(marker).join("f.txt");
            std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
            std::fs::rename(&f, &stale).unwrap();
            std::fs::write(&f, "V2\n").unwrap();
            let out = inject(&app, project, &[renamed(&f, &stale), modified(&f)]);
            assert_eq!(
                state_of(&app, doc),
                (f.clone(), ConflictView::Clean, "V2\n".to_string()),
                "safe write through {marker}/: {out:?}"
            );
            assert_eq!(std::fs::read_to_string(&stale).unwrap(), "V1\n");
        }
        let (app, root, _base, project) = fixture(&[("f.txt", "V1\n"), ("b.txt", "B\n")]);
        let f = root.join("f.txt");
        let doc = open(&app, project, &f, None);
        let _other = open(&app, project, &root.join("b.txt"), None);
        let stale = root.join(".jb_old");
        std::fs::rename(&f, &stale).unwrap();
        std::fs::write(&f, "V2\n").unwrap();
        let out = inject(&app, project, &[renamed(&f, &stale), modified(&f)]);
        assert_eq!(
            state_of(&app, doc),
            (f.clone(), ConflictView::Clean, "V2\n".to_string()),
            "a bare backup-shaped file destination is held: {out:?}"
        );
    }

    #[test]
    fn w77_emacs_backup_directory_files_are_never_move_candidates_and_follow_refuses_them() {
        let root = Path::new("/proj");
        let source = Path::new("/proj/f.txt");
        for dest in [
            "/proj/.cache/backups/!home!u!proj!f.txt~",
            "/proj/.cache/backups/!home!u!proj!f.txt.~1~",
            "/proj/.cache/backups/!f.txt~",
            "/proj/backups/!!f.txt~",
        ] {
            assert!(
                backup_destination(root, source, Path::new(dest)),
                "{dest} is an Emacs backup-directory name of the source"
            );
        }
        for dest in [
            "/proj/moved.txt",
            "/proj/!f.txt",
            "/proj/sub/!g.txt~",
            "/proj/f.txt.2024",
        ] {
            assert!(
                !backup_destination(root, source, Path::new(dest)),
                "{dest} is not a backup destination of the source"
            );
        }
        let (app, root, _base, project) = fixture(&[("f.txt", "v1\n"), ("b.txt", "B\n")]);
        let f = root.join("f.txt");
        let doc = open(&app, project, &f, None);
        let _other = open(&app, project, &root.join("b.txt"), None);
        let dir = root.join(".cache/backups");
        std::fs::create_dir_all(&dir).unwrap();
        let emacs = dir.join("!home!u!proj!f.txt~");
        let numbered = dir.join("!home!u!proj!f.txt.~1~");
        std::fs::write(&emacs, "v1\n").unwrap();
        std::fs::write(&numbered, "v1\n").unwrap();
        let moved = root.join("moved.txt");
        std::fs::write(&moved, "v1\n").unwrap();
        std::fs::remove_file(&f).unwrap();
        let out = inject(&app, project, &[removed(&f)]);
        assert_eq!(
            offers(&out, doc),
            vec![vec!["moved.txt".to_string()]],
            "a backup is never a move candidate: {out:?}"
        );
        assert_eq!(
            app.document(doc).unwrap().conflict,
            ConflictView::DeletedOnDisk
        );
        let refused = app.follow_move(doc, &emacs).map_err(|e| e.code);
        assert_eq!(refused, Err(ErrorCode::Parse), "follow refuses the backup");
        assert_eq!(app.document(doc).unwrap().path, f);
    }

    #[test]
    fn w77_keep_mine_on_a_deleted_dirty_document_survives_a_duplicate_removed_and_a_modified_event()
    {
        for duplicate in [false, true] {
            let (app, root, _base, project) = fixture(&[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
            let a = root.join("a.txt");
            let doc = open(&app, project, &a, Some("USER\n"));
            let _other = open(&app, project, &root.join("b.txt"), None);
            std::fs::remove_file(&a).unwrap();
            let out = inject(&app, project, &[removed(&a)]);
            assert_eq!(views(&out, doc), vec![ConflictView::DeletedOnDisk]);
            app.resolve_conflict(doc, ConflictResolution::KeepMine)
                .expect("keep mine");
            assert_eq!(app.document(doc).unwrap().conflict, ConflictView::Clean);
            let again = if duplicate { removed(&a) } else { modified(&a) };
            let out = inject(&app, project, &[again]);
            let fs = file_state_of(&app, doc);
            assert!(
                fs.consented && !fs.conflict && fs.deleted,
                "the re-observed removal ({}) keeps the consent: {fs:?} {out:?}",
                if duplicate {
                    "duplicate Removed"
                } else {
                    "Modified"
                }
            );
            assert_eq!(app.document(doc).unwrap().conflict, ConflictView::Clean);
            app.save_document(doc).expect("the consented save");
            assert_eq!(std::fs::read_to_string(&a).unwrap(), "USER\n");
            assert_eq!(app.document(doc).unwrap().conflict, ConflictView::Clean);
        }
    }

    #[test]
    fn w77_keep_mine_on_a_deleted_dirty_document_survives_the_folder_rename_that_carries_it() {
        let (app, root, _base, project) = fixture(&[("sub/a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let (sub, sub2) = (root.join("sub"), root.join("sub2"));
        let a = sub.join("a.txt");
        let doc = open(&app, project, &a, Some("USER\n"));
        let _other = open(&app, project, &root.join("b.txt"), None);
        std::fs::remove_file(&a).unwrap();
        let out = inject(&app, project, &[removed(&a)]);
        assert_eq!(views(&out, doc), vec![ConflictView::DeletedOnDisk]);
        app.resolve_conflict(doc, ConflictResolution::KeepMine)
            .expect("keep mine");
        std::fs::rename(&sub, &sub2).unwrap();
        let out = inject(&app, project, &[renamed(&sub, &sub2)]);
        let fs = file_state_of(&app, doc);
        assert!(
            fs.consented && !fs.conflict && fs.deleted,
            "the folder rename that carries the document keeps the consent: {fs:?} {out:?}"
        );
        assert_eq!(
            state_of(&app, doc),
            (
                sub2.join("a.txt"),
                ConflictView::Clean,
                "USER\n".to_string()
            )
        );
        app.save_document(doc).expect("the consented save");
        assert_eq!(
            std::fs::read_to_string(sub2.join("a.txt")).unwrap(),
            "USER\n"
        );
        assert_eq!(app.document(doc).unwrap().conflict, ConflictView::Clean);
    }
}

#[cfg(test)]
mod w79_tests {
    use super::*;
    use crate::types::ConflictResolution;
    use proptest::prelude::*;

    fn fixture(files: &[(&str, &str)]) -> (App, PathBuf, PathBuf, ProjectHandle) {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let base = root.parent().unwrap().to_path_buf();
        for (rel, text) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        }
        let _ = app.poll_events(Duration::from_millis(20));
        app.state
            .lock()
            .projects
            .get_mut(&project)
            .unwrap()
            .watcher
            .take();
        (app, root, base, project)
    }

    fn open(app: &App, project: ProjectHandle, path: &Path, edit: Option<&str>) -> DocHandle {
        let doc = app.open_document(project, path).expect("open doc");
        if let Some(text) = edit {
            app.document_edited(doc, text).unwrap();
        }
        doc
    }

    type Ev = (FsEventKind, PathBuf, Option<PathBuf>);

    fn to_fs_events(events: &[Ev]) -> Vec<FsEvent> {
        events
            .iter()
            .map(|(kind, path, old)| FsEvent {
                kind: *kind,
                path: path.clone(),
                old_path: old.clone(),
                cookie: None,
            })
            .collect()
    }

    fn inject(app: &App, project: ProjectHandle, events: &[Ev]) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_batch(&mut state, project, &to_fs_events(events), &mut out);
        out
    }

    fn queue(app: &App, project: ProjectHandle, events: &[Ev]) {
        let mut state = app.state.lock();
        let proj = state.projects.get_mut(&project).unwrap();
        for event in to_fs_events(events) {
            proj.pending_fs_events.push_back(event);
        }
    }

    fn pending(app: &App, project: ProjectHandle) -> usize {
        app.state
            .lock()
            .projects
            .get(&project)
            .map_or(0, |p| p.pending_fs_events.len())
    }

    fn poll_all(app: &App, project: ProjectHandle) -> (Vec<AppEvent>, usize) {
        let mut out = Vec::new();
        let mut polls = 0;
        while pending(app, project) > 0 {
            polls += 1;
            out.extend(app.poll_events(Duration::from_millis(20)));
        }
        (out, polls)
    }

    fn renamed(from: &Path, to: &Path) -> Ev {
        (
            FsEventKind::Renamed,
            to.to_path_buf(),
            Some(from.to_path_buf()),
        )
    }

    fn modified(path: &Path) -> Ev {
        (FsEventKind::Modified, path.to_path_buf(), None)
    }

    fn removed(path: &Path) -> Ev {
        (FsEventKind::Removed, path.to_path_buf(), None)
    }

    fn created(path: &Path) -> Ev {
        (FsEventKind::Created, path.to_path_buf(), None)
    }

    fn views(out: &[AppEvent], doc: DocHandle) -> Vec<ConflictView> {
        out.iter()
            .filter_map(|e| match e {
                AppEvent::Conflict { doc: d, view } if *d == doc => Some(*view),
                _ => None,
            })
            .collect()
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

    fn file_changed(out: &[AppEvent]) -> Vec<PathBuf> {
        out.iter()
            .filter_map(|e| match e {
                AppEvent::FileChanged { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect()
    }

    fn reloads(out: &[AppEvent], doc: DocHandle) -> usize {
        out.iter()
            .filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc))
            .count()
    }

    fn state_of(app: &App, doc: DocHandle) -> (PathBuf, ConflictView, String, bool) {
        let info = app.document(doc).expect("info");
        (
            info.path.clone(),
            info.conflict,
            app.document_text(doc).unwrap_or_default(),
            info.dirty,
        )
    }

    fn prompt_of(app: &App, doc: DocHandle) -> String {
        let state = app.state.lock();
        format!("{:?}", state.docs.get(&doc).unwrap().move_prompt)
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
            .filter(|entry| {
                entry.project == project && !entry.is_detached() && !seen.insert(entry.path.clone())
            })
            .map(|entry| entry.path.clone())
            .collect();
        shared.sort();
        shared.into_iter().next()
    }

    fn disk(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    fn closed_events(events: &[AppEvent], doc: DocHandle) -> usize {
        events
            .iter()
            .filter(|e| {
                format!("{e:?}").contains("DocumentClosed")
                    && format!("{e:?}").contains(&format!("doc: {doc:?}"))
            })
            .count()
    }

    #[test]
    fn w79_rename_onto_an_open_document_leaves_one_document_per_path_and_surfaces_the_source() {
        let (app, root, _base, project) = fixture(&[("a.txt", "A\n"), ("c.txt", "C\n")]);
        let (a, c) = (root.join("a.txt"), root.join("c.txt"));
        let da = open(&app, project, &a, None);
        let db = open(&app, project, &c, None);
        std::fs::rename(&a, &c).unwrap();
        let out = inject(&app, project, &[renamed(&a, &c)]);
        assert_eq!(
            shared_path(&app, project),
            None,
            "one document per path: {out:?}"
        );
        assert_eq!(
            (docs_at(&app, project, &c), docs_at(&app, project, &a)),
            (vec![db], vec![da]),
            "the source is not re-pathed onto the open document: {out:?}"
        );
        assert_eq!(
            state_of(&app, da),
            (
                a.clone(),
                ConflictView::DeletedOnDisk,
                "A\n".to_string(),
                false
            ),
            "{out:?}"
        );
        assert_eq!(views(&out, da), vec![ConflictView::DeletedOnDisk]);
        assert_eq!(offers(&out, da), vec![vec!["c.txt".to_string()]], "{out:?}");
        assert_eq!(rescans(&out), 1, "{out:?}");
        assert!(
            file_changed(&out).contains(&c),
            "the replaced destination is announced: {out:?}"
        );
        assert_eq!(
            state_of(&app, db),
            (c.clone(), ConflictView::Clean, "A\n".to_string(), false),
            "the destination document is re-observed: {out:?}"
        );
        assert_eq!(reloads(&out, db), 1, "{out:?}");
        let refused = app.save_document(da).map_err(|e| e.code);
        assert_eq!(refused, Err(scode_proto::ErrorCode::Conflict));
        app.follow_move(da, &c)
            .expect("follow closes the clean destination document");
        let events = super::w26_tests::drain_events(&app);
        assert_eq!(closed_events(&events, db), 1, "{events:?}");
        assert!(
            app.document(db).is_err(),
            "the clean destination document is closed"
        );
        assert_eq!(docs_at(&app, project, &c), vec![da]);
        assert_eq!(shared_path(&app, project), None);
        assert_eq!(
            state_of(&app, da),
            (c.clone(), ConflictView::Clean, "A\n".to_string(), false)
        );
        assert_eq!(disk(&c), "A\n");
    }

    #[test]
    fn w79_rename_onto_a_dirty_open_document_refuses_the_follow_until_the_destination_is_saved() {
        let (app, root, _base, project) = fixture(&[("a.txt", "A\n"), ("c.txt", "C\n")]);
        let (a, c) = (root.join("a.txt"), root.join("c.txt"));
        let da = open(&app, project, &a, None);
        let db = open(&app, project, &c, Some("USER C\n"));
        std::fs::rename(&a, &c).unwrap();
        let out = inject(&app, project, &[renamed(&a, &c)]);
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        assert_eq!(docs_at(&app, project, &c), vec![db]);
        assert_eq!(state_of(&app, da).1, ConflictView::DeletedOnDisk, "{out:?}");
        assert_eq!(
            state_of(&app, db),
            (
                c.clone(),
                ConflictView::ChangedOnDisk,
                "USER C\n".to_string(),
                true
            ),
            "a dirty destination surfaces the replacement: {out:?}"
        );
        assert_eq!(
            app.save_document(db).map_err(|e| e.code),
            Err(scode_proto::ErrorCode::Conflict)
        );
        assert_eq!(disk(&c), "A\n");
        let refused = app
            .follow_move(da, &c)
            .map_err(|e| (e.code, e.message.clone()));
        assert_eq!(
            refused.as_ref().err().map(|(code, _)| *code),
            Some(scode_proto::ErrorCode::Conflict)
        );
        assert!(
            refused
                .as_ref()
                .err()
                .is_some_and(|(_, message)| message.contains("c.txt")),
            "the refusal names the blocking document: {refused:?}"
        );
        assert_eq!(
            docs_at(&app, project, &c),
            vec![db],
            "nothing moved on refusal"
        );
        assert_eq!(docs_at(&app, project, &a), vec![da]);
        app.resolve_conflict(db, ConflictResolution::KeepMine)
            .expect("keep mine");
        app.save_document(db).expect("the consented save");
        assert_eq!(disk(&c), "USER C\n");
        app.follow_move(da, &c)
            .expect("a clean destination is closed first");
        let events = super::w26_tests::drain_events(&app);
        assert_eq!(closed_events(&events, db), 1, "{events:?}");
        assert!(app.document(db).is_err());
        assert_eq!(shared_path(&app, project), None);
        assert_eq!(docs_at(&app, project, &c), vec![da]);
        assert_eq!(
            state_of(&app, da),
            (
                c.clone(),
                ConflictView::Clean,
                "USER C\n".to_string(),
                false
            ),
            "the followed document observes the destination bytes: {events:?}"
        );
        assert_eq!(disk(&c), "USER C\n");
    }

    #[test]
    fn w79_a_doc_less_rename_onto_a_dirty_open_document_surfaces_changed_on_disk() {
        let (app, root, _base, project) = fixture(&[("a.txt", "A\n"), ("c.txt", "C\n")]);
        let (a, c) = (root.join("a.txt"), root.join("c.txt"));
        let db = open(&app, project, &c, Some("USER C\n"));
        std::fs::rename(&a, &c).unwrap();
        let out = inject(&app, project, &[renamed(&a, &c)]);
        assert_eq!(
            state_of(&app, db).1,
            ConflictView::ChangedOnDisk,
            "a rename naming no document still re-observes the dirty document at its destination: {out:?}"
        );
        assert_eq!(app.document_text(db).unwrap(), "USER C\n");
        assert!(file_changed(&out).contains(&c), "{out:?}");
    }

    #[test]
    fn w79_a_doc_less_rename_onto_a_clean_open_document_reloads_it() {
        let (app, root, _base, project) = fixture(&[("a.txt", "A\n"), ("c.txt", "C\n")]);
        let (a, c) = (root.join("a.txt"), root.join("c.txt"));
        let db = open(&app, project, &c, None);
        std::fs::rename(&a, &c).unwrap();
        let out = inject(&app, project, &[renamed(&a, &c)]);
        assert_eq!(
            state_of(&app, db),
            (c.clone(), ConflictView::Clean, "A\n".to_string(), false),
            "{out:?}"
        );
        assert_eq!(reloads(&out, db), 1, "{out:?}");
    }

    #[test]
    fn w79_a_rename_onto_the_path_a_folder_rename_carried_a_document_to_is_not_re_pathed() {
        let (app, root, _base, project) =
            fixture(&[("d/f.txt", "F\n"), ("d/g.txt", "G\n"), ("x.txt", "X\n")]);
        let (d, e, x) = (root.join("d"), root.join("e"), root.join("x.txt"));
        let df = open(&app, project, &d.join("f.txt"), None);
        let dg = open(&app, project, &d.join("g.txt"), None);
        let dx = open(&app, project, &x, None);
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(&x, e.join("g.txt")).unwrap();
        let out = inject(
            &app,
            project,
            &[renamed(&d, &e), renamed(&x, &e.join("g.txt"))],
        );
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        assert_eq!(
            state_of(&app, df),
            (
                e.join("f.txt"),
                ConflictView::Clean,
                "F\n".to_string(),
                false
            )
        );
        assert_eq!(
            state_of(&app, dg),
            (
                e.join("g.txt"),
                ConflictView::Clean,
                "X\n".to_string(),
                false
            ),
            "the carried document at the destination is re-observed: {out:?}"
        );
        assert_eq!(docs_at(&app, project, &e.join("g.txt")), vec![dg]);
        assert_eq!(
            state_of(&app, dx),
            (
                x.clone(),
                ConflictView::DeletedOnDisk,
                "X\n".to_string(),
                false
            ),
            "{out:?}"
        );
        assert_eq!(docs_at(&app, project, &x), vec![dx]);
        assert_eq!(offers(&out, dx), vec![vec!["g.txt".to_string()]], "{out:?}");
    }

    #[test]
    fn w79_swap_and_cycle_with_every_document_open_keep_each_document_on_its_own_file() {
        for order in [0usize, 1] {
            let (app, root, _base, project) = fixture(&[("a.txt", "A\n"), ("b.txt", "B\n")]);
            let (a, b, t) = (root.join("a.txt"), root.join("b.txt"), root.join("t"));
            let da = open(&app, project, &a, None);
            let db = open(&app, project, &b, None);
            std::fs::rename(&a, &t).unwrap();
            std::fs::rename(&b, &a).unwrap();
            std::fs::rename(&t, &b).unwrap();
            let pair = [renamed(&a, &b), renamed(&b, &a)];
            let swapped = [pair[1].clone(), pair[0].clone()];
            let out = inject(&app, project, if order == 0 { &pair } else { &swapped });
            assert_eq!(
                shared_path(&app, project),
                None,
                "swap order {order}: {out:?}"
            );
            assert_eq!(
                state_of(&app, da),
                (b.clone(), ConflictView::Clean, "A\n".to_string(), false),
                "order {order}: {out:?}"
            );
            assert_eq!(
                state_of(&app, db),
                (a.clone(), ConflictView::Clean, "B\n".to_string(), false),
                "order {order}: {out:?}"
            );
        }
        for rotation in 0..3usize {
            let (app, root, _base, project) =
                fixture(&[("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")]);
            let (a, b, c, t) = (
                root.join("a.txt"),
                root.join("b.txt"),
                root.join("c.txt"),
                root.join("t"),
            );
            let da = open(&app, project, &a, None);
            let db = open(&app, project, &b, None);
            let dc = open(&app, project, &c, None);
            std::fs::rename(&a, &t).unwrap();
            std::fs::rename(&c, &a).unwrap();
            std::fs::rename(&b, &c).unwrap();
            std::fs::rename(&t, &b).unwrap();
            let pairs = [renamed(&c, &a), renamed(&b, &c), renamed(&a, &b)];
            let events: Vec<Ev> = (0..3).map(|i| pairs[(i + rotation) % 3].clone()).collect();
            let out = inject(&app, project, &events);
            assert_eq!(
                shared_path(&app, project),
                None,
                "rotation {rotation}: {out:?}"
            );
            assert_eq!(
                state_of(&app, da),
                (b.clone(), ConflictView::Clean, "A\n".to_string(), false),
                "rotation {rotation}: {out:?}"
            );
            assert_eq!(
                state_of(&app, db),
                (c.clone(), ConflictView::Clean, "B\n".to_string(), false),
                "rotation {rotation}: {out:?}"
            );
            assert_eq!(
                state_of(&app, dc),
                (a.clone(), ConflictView::Clean, "C\n".to_string(), false),
                "rotation {rotation}: {out:?}"
            );
        }
    }

    #[test]
    fn w79_a_swap_split_over_two_poll_chunks_with_both_documents_open_keeps_each_on_its_own_file() {
        let (app, root, _base, project) = fixture(&[("a.txt", "A\n"), ("b.txt", "B\n")]);
        let (a, b, t) = (root.join("a.txt"), root.join("b.txt"), root.join("t"));
        let da = open(&app, project, &a, None);
        let db = open(&app, project, &b, None);
        std::fs::rename(&a, &t).unwrap();
        std::fs::rename(&b, &a).unwrap();
        std::fs::rename(&t, &b).unwrap();
        let mut events: Vec<Ev> = Vec::new();
        for i in 0..255 {
            events.push(created(&root.join(format!("w79-{i:03}.txt"))));
        }
        events.push(renamed(&a, &b));
        events.push(renamed(&b, &a));
        queue(&app, project, &events);
        assert_eq!(pending(&app, project), 257);
        let _ = app.poll_events(Duration::from_millis(20));
        assert_eq!(
            pending(&app, project),
            1,
            "the second half of the swap waits for chunk 2"
        );
        assert_eq!(
            shared_path(&app, project),
            None,
            "no transient collision between the chunks"
        );
        let (out, polls) = poll_all(&app, project);
        assert_eq!(polls, 1);
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        assert_eq!(
            state_of(&app, da),
            (b.clone(), ConflictView::Clean, "A\n".to_string(), false),
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, db),
            (a.clone(), ConflictView::Clean, "B\n".to_string(), false),
            "{out:?}"
        );
    }

    #[test]
    fn w79_a_promise_a_pending_rename_does_not_keep_ends_with_one_document_per_path() {
        let (app, root, _base, project) =
            fixture(&[("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")]);
        let (a, b, c) = (root.join("a.txt"), root.join("b.txt"), root.join("c.txt"));
        let da = open(&app, project, &a, None);
        let db = open(&app, project, &b, None);
        let dc = open(&app, project, &c, None);
        std::fs::rename(&c, &a).unwrap();
        std::fs::rename(&a, &b).unwrap();
        let out = inject(&app, project, &[renamed(&c, &a), renamed(&a, &b)]);
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        assert_eq!(docs_at(&app, project, &b), vec![db]);
        assert_eq!(docs_at(&app, project, &a), vec![da]);
        assert_eq!(docs_at(&app, project, &c), vec![dc]);
        assert_eq!(state_of(&app, da).1, ConflictView::DeletedOnDisk, "{out:?}");
        assert_eq!(state_of(&app, dc).1, ConflictView::DeletedOnDisk, "{out:?}");
        assert_eq!(offers(&out, dc), vec![vec!["b.txt".to_string()]], "{out:?}");
        assert_eq!(
            state_of(&app, db),
            (b.clone(), ConflictView::Clean, "C\n".to_string(), false),
            "{out:?}"
        );
        assert!(file_changed(&out).contains(&a), "{out:?}");
    }

    #[test]
    fn w79_an_open_at_the_destination_between_two_chunks_holds_it_and_the_move_is_offered() {
        let (app, root, _base, project) = fixture(&[("d/f.txt", "F\n")]);
        let (d, e, x) = (root.join("d"), root.join("e"), root.join("x.txt"));
        let doc = open(&app, project, &d.join("f.txt"), None);
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(e.join("f.txt"), &x).unwrap();
        let mut events: Vec<Ev> = Vec::new();
        for i in 0..255 {
            events.push(created(&root.join(format!("w79o-{i:03}.txt"))));
        }
        events.push(renamed(&d, &e));
        events.push(renamed(&e.join("f.txt"), &x));
        queue(&app, project, &events);
        let _ = app.poll_events(Duration::from_millis(20));
        assert_eq!(pending(&app, project), 1);
        assert_eq!(
            state_of(&app, doc),
            (
                e.join("f.txt"),
                ConflictView::Clean,
                "F\n".to_string(),
                false
            )
        );
        let other = open(&app, project, &x, None);
        let (out, polls) = poll_all(&app, project);
        assert_eq!(polls, 1);
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        assert_eq!(docs_at(&app, project, &x), vec![other]);
        assert_eq!(
            state_of(&app, doc).1,
            ConflictView::DeletedOnDisk,
            "{out:?}"
        );
        assert_eq!(
            offers(&out, doc),
            vec![vec!["x.txt".to_string()]],
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, other),
            (x.clone(), ConflictView::Clean, "F\n".to_string(), false)
        );
        app.follow_move(doc, &x)
            .expect("follow closes the document opened at the destination");
        let events = super::w26_tests::drain_events(&app);
        assert_eq!(closed_events(&events, other), 1, "{events:?}");
        assert_eq!(docs_at(&app, project, &x), vec![doc]);
        assert_eq!(
            state_of(&app, doc),
            (x.clone(), ConflictView::Clean, "F\n".to_string(), false)
        );
    }

    #[test]
    fn w79_rename_file_onto_an_open_document_is_refused_before_anything_moves() {
        let (app, root, _base, project) = fixture(&[("a.txt", "A\n"), ("c.txt", "C\n")]);
        let (a, c) = (root.join("a.txt"), root.join("c.txt"));
        let da = open(&app, project, &a, None);
        let db = open(&app, project, &c, None);
        let refused = app
            .rename_file(project, &a, &c)
            .map_err(|e| (e.code, e.message.clone()));
        assert_eq!(
            refused.as_ref().err().map(|(code, _)| *code),
            Some(scode_proto::ErrorCode::Conflict)
        );
        assert!(
            refused
                .as_ref()
                .err()
                .is_some_and(|(_, message)| message.contains("c.txt")),
            "{refused:?}"
        );
        assert_eq!((disk(&a), disk(&c)), ("A\n".to_string(), "C\n".to_string()));
        assert_eq!(docs_at(&app, project, &a), vec![da]);
        assert_eq!(docs_at(&app, project, &c), vec![db]);
    }

    #[test]
    fn w79_an_answered_removal_is_not_offered_again_by_the_folder_rename_that_carries_it() {
        for answer in ["keepmine", "dismiss"] {
            let (app, root, _base, project) = fixture(&[
                ("sub/a.txt", "OLD\n"),
                ("sub/copy.txt", "OLD\n"),
                ("b.txt", "B\n"),
            ]);
            let (sub, sub2) = (root.join("sub"), root.join("sub2"));
            let a = sub.join("a.txt");
            let doc = open(
                &app,
                project,
                &a,
                if answer == "keepmine" {
                    Some("USER\n")
                } else {
                    None
                },
            );
            let _other = open(&app, project, &root.join("b.txt"), None);
            std::fs::remove_file(&a).unwrap();
            let first = inject(&app, project, &[removed(&a)]);
            assert_eq!(offers(&first, doc), vec![vec!["copy.txt".to_string()]]);
            assert_eq!(rescans(&first), 1);
            let answered_view = if answer == "keepmine" {
                app.resolve_conflict(doc, ConflictResolution::KeepMine)
                    .expect("keep mine");
                ConflictView::Clean
            } else {
                app.dismiss_move_candidates(doc).expect("dismiss");
                ConflictView::DeletedOnDisk
            };
            assert_eq!(prompt_of(&app, doc), "Dismissed", "{answer}");
            std::fs::rename(&sub, &sub2).unwrap();
            let out = inject(&app, project, &[renamed(&sub, &sub2)]);
            assert_eq!(
                state_of(&app, doc),
                (
                    sub2.join("a.txt"),
                    answered_view,
                    app.document_text(doc).unwrap(),
                    answer == "keepmine"
                ),
                "{answer}: {out:?}"
            );
            assert_eq!(
                prompt_of(&app, doc),
                "Dismissed",
                "{answer}: an answered removal stays answered: {out:?}"
            );
            assert_eq!(
                offers(&out, doc),
                Vec::<Vec<String>>::new(),
                "{answer}: {out:?}"
            );
            assert_eq!(rescans(&out), 0, "{answer}: {out:?}");
            assert!(
                views(&out, doc).iter().all(|v| *v == answered_view),
                "{answer}: {out:?}"
            );
            assert_eq!(app.reconcile_moves().expect("reconcile"), 0, "{answer}");
            let _ = app.poll_events(Duration::from_millis(50));
            let save = app.save_document(doc).map(|r| r.path).map_err(|e| e.code);
            if answer == "keepmine" {
                assert_eq!(save, Ok(sub2.join("a.txt")));
                assert_eq!(disk(&sub2.join("a.txt")), "USER\n");
            } else {
                assert_eq!(save, Err(scode_proto::ErrorCode::Conflict));
            }
            let returned = sub2.join("a.txt");
            std::fs::write(&returned, "BACK\n").unwrap();
            let back = inject(&app, project, &[modified(&returned)]);
            assert_eq!(
                prompt_of(&app, doc),
                "None",
                "{answer}: the prompt is withdrawn when the file returns: {back:?}"
            );
            assert_eq!(
                offers(&back, doc),
                Vec::<Vec<String>>::new(),
                "{answer}: {back:?}"
            );
            std::fs::remove_file(&returned).unwrap();
            let second = inject(&app, project, &[removed(&returned)]);
            assert_eq!(
                (
                    offers(&second, doc).len(),
                    views(&second, doc).as_slice(),
                    rescans(&second)
                ),
                (1, [ConflictView::DeletedOnDisk].as_slice(), 1),
                "{answer}: a genuinely new removal offers again: {second:?}"
            );
        }
    }

    #[test]
    fn w79_a_live_offer_carried_by_a_folder_rename_is_re_offered_only_on_change() {
        for changed in [false, true] {
            let (app, root, _base, project) = fixture(&[
                ("sub/a.txt", "OLD\n"),
                ("copy.txt", "OLD\n"),
                ("b.txt", "B\n"),
            ]);
            let (sub, sub2) = (root.join("sub"), root.join("sub2"));
            let a = sub.join("a.txt");
            let doc = open(&app, project, &a, None);
            let _other = open(&app, project, &root.join("b.txt"), None);
            std::fs::remove_file(&a).unwrap();
            let first = inject(&app, project, &[removed(&a)]);
            assert_eq!(offers(&first, doc), vec![vec!["copy.txt".to_string()]]);
            assert!(
                prompt_of(&app, doc).starts_with("Offered"),
                "{:?}",
                prompt_of(&app, doc)
            );
            if changed {
                std::fs::write(root.join("again.txt"), "OLD\n").unwrap();
            }
            std::fs::rename(&sub, &sub2).unwrap();
            let out = inject(&app, project, &[renamed(&sub, &sub2)]);
            assert_eq!(app.document(doc).unwrap().path, sub2.join("a.txt"));
            assert_eq!(
                app.document(doc).unwrap().conflict,
                ConflictView::DeletedOnDisk
            );
            let expected = if changed {
                vec![vec!["again.txt".to_string(), "copy.txt".to_string()]]
            } else {
                Vec::<Vec<String>>::new()
            };
            assert_eq!(offers(&out, doc), expected, "changed={changed}: {out:?}");
            assert!(
                prompt_of(&app, doc).starts_with("Offered"),
                "changed={changed}: {:?}",
                prompt_of(&app, doc)
            );
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Op {
        Rename(usize, usize),
        Swap(usize, usize),
        Cycle(usize, usize, usize),
        Delete(usize),
        Recreate(usize),
    }

    fn op_strategy() -> impl Strategy<Value = Op> {
        prop_oneof![
            (any::<usize>(), any::<usize>()).prop_map(|(a, b)| Op::Rename(a % 6, b % 6)),
            (any::<usize>(), any::<usize>()).prop_map(|(a, b)| Op::Swap(a % 6, b % 6)),
            (any::<usize>(), any::<usize>(), any::<usize>()).prop_map(|(a, b, c)| Op::Cycle(
                a % 6,
                b % 6,
                c % 6
            )),
            any::<usize>().prop_map(|a| Op::Delete(a % 6)),
            any::<usize>().prop_map(|a| Op::Recreate(a % 6)),
        ]
    }

    const NAMES: [&str; 6] = [
        "a.txt",
        "b.txt",
        "sub/d.txt",
        "sub/e.txt",
        "f.txt",
        "sub/g.txt",
    ];

    fn check_invariants(
        app: &App,
        project: ProjectHandle,
        docs: &[DocHandle],
        detail: &str,
    ) -> Result<(), TestCaseError> {
        prop_assert_eq!(
            shared_path(app, project),
            None,
            "one document per path: {}",
            detail
        );
        for doc in docs {
            let info = app.document(*doc).unwrap();
            if info.path.exists() {
                if !info.dirty && info.conflict == ConflictView::Clean {
                    prop_assert_eq!(
                        app.document_text(*doc).unwrap(),
                        disk(&info.path),
                        "a clean document shows the bytes at its path: {}",
                        detail
                    );
                }
            } else {
                prop_assert_eq!(
                    info.conflict,
                    ConflictView::DeletedOnDisk,
                    "a missing file is never a silent stay: {}",
                    detail
                );
            }
        }
        Ok(())
    }

    fn run_batch(
        app: &App,
        project: ProjectHandle,
        events: &[Ev],
        lead: usize,
        chunked: bool,
    ) -> Vec<AppEvent> {
        if !chunked {
            return inject(app, project, events);
        }
        let lead = lead % (events.len() + 1);
        let mut queued: Vec<Ev> = Vec::new();
        let mut fillers = 0usize;
        let filler = |fillers: &mut usize| {
            let path = PathBuf::from(format!("/w79-filler-{fillers}"));
            *fillers += 1;
            created(&path)
        };
        while queued.len() < 256 - lead {
            queued.push(filler(&mut fillers));
        }
        queued.extend(events.iter().cloned());
        while queued.len() < 257 {
            queued.push(filler(&mut fillers));
        }
        queue(app, project, &queued);
        poll_all(app, project).0
    }

    const RENAME_BATCH_SEED: [u8; 32] = [
        0x77, 0x37, 0x39, 0x62, 0x3a, 0x20, 0x6f, 0x6e, 0x65, 0x20, 0x64, 0x6f, 0x63, 0x75, 0x6d,
        0x65, 0x6e, 0x74, 0x20, 0x70, 0x65, 0x72, 0x20, 0x70, 0x61, 0x74, 0x68, 0x20, 0x32, 0x30,
        0x32, 0x36,
    ];

    fn rename_batches(
        open_mask: u8,
        ops: Vec<Op>,
        chunked: bool,
        lead: usize,
    ) -> Result<(), TestCaseError> {
        let texts: Vec<String> = (0..6).map(|i| format!("c{i}\n")).collect();
        let files: Vec<(&str, &str)> = NAMES
            .iter()
            .zip(texts.iter())
            .map(|(name, text)| (*name, text.as_str()))
            .collect();
        let (app, root, _base, project) = fixture(&files);
        let mut docs: Vec<Option<DocHandle>> = Vec::new();
        for (i, name) in NAMES.iter().enumerate() {
            docs.push(if open_mask >> i & 1 == 1 {
                Some(open(&app, project, &root.join(name), None))
            } else {
                None
            });
        }
        let mut live: Vec<Option<PathBuf>> =
            NAMES.iter().map(|name| Some(root.join(name))).collect();
        let mut events: Vec<Ev> = Vec::new();
        let mut clobbered: Vec<usize> = Vec::new();
        for op in &ops {
            match *op {
                Op::Rename(i, target) => {
                    let Some(from) = live[i].clone() else {
                        continue;
                    };
                    let to = root.join(NAMES[target]);
                    if from == to {
                        continue;
                    }
                    std::fs::rename(&from, &to).unwrap();
                    for (j, path) in live.iter().enumerate() {
                        if j != i && path.as_ref() == Some(&to) {
                            clobbered.push(j);
                        }
                    }
                    for j in clobbered.drain(..) {
                        live[j] = None;
                    }
                    live[i] = Some(to.clone());
                    events.push(renamed(&from, &to));
                }
                Op::Swap(i, j) => {
                    let (Some(pi), Some(pj)) = (live[i].clone(), live[j].clone()) else {
                        continue;
                    };
                    if pi == pj || i == j {
                        continue;
                    }
                    let t = root.join(format!("t{}", events.len()));
                    std::fs::rename(&pi, &t).unwrap();
                    std::fs::rename(&pj, &pi).unwrap();
                    std::fs::rename(&t, &pj).unwrap();
                    events.push(renamed(&pi, &t));
                    events.push(renamed(&pj, &pi));
                    events.push(renamed(&t, &pj));
                    live[i] = Some(pj);
                    live[j] = Some(pi);
                }
                Op::Cycle(i, j, k) => {
                    let (Some(pi), Some(pj), Some(pk)) =
                        (live[i].clone(), live[j].clone(), live[k].clone())
                    else {
                        continue;
                    };
                    if i == j || j == k || i == k {
                        continue;
                    }
                    let t = root.join(format!("t{}", events.len()));
                    std::fs::rename(&pi, &t).unwrap();
                    std::fs::rename(&pk, &pi).unwrap();
                    std::fs::rename(&pj, &pk).unwrap();
                    std::fs::rename(&t, &pj).unwrap();
                    events.push(renamed(&pi, &t));
                    events.push(renamed(&pk, &pi));
                    events.push(renamed(&pj, &pk));
                    events.push(renamed(&t, &pj));
                    live[i] = Some(pj);
                    live[j] = Some(pk);
                    live[k] = Some(pi);
                }
                Op::Delete(i) => {
                    let Some(path) = live[i].clone() else {
                        continue;
                    };
                    std::fs::remove_file(&path).unwrap();
                    live[i] = None;
                    events.push(removed(&path));
                }
                Op::Recreate(i) => {
                    if live[i].is_some() {
                        continue;
                    }
                    let path = root.join(NAMES[i]);
                    if path.exists() {
                        continue;
                    }
                    std::fs::write(&path, format!("c{i}\n")).unwrap();
                    live[i] = Some(path.clone());
                    events.push(created(&path));
                }
            }
        }
        let out = run_batch(&app, project, &events, lead, chunked);
        let detail = format!(
            "open_mask={open_mask:b} ops={ops:?} chunked={chunked} lead={lead} events={:?} out={:?}",
            events
                .iter()
                .map(|e| (
                    e.0,
                    e.1.strip_prefix(&root)
                        .unwrap_or(&e.1)
                        .display()
                        .to_string(),
                    e.2.as_ref()
                        .map(|p| p.strip_prefix(&root).unwrap_or(p).display().to_string())
                ))
                .collect::<Vec<_>>(),
            out.iter()
                .map(|e| format!("{e:?}").chars().take(160).collect::<String>())
                .collect::<Vec<_>>()
        );
        let open: Vec<DocHandle> = docs.iter().flatten().copied().collect();
        check_invariants(&app, project, &open, &detail)?;
        let _ = app.close_project(project, crate::DirtyPolicy::Discard);
        Ok(())
    }

    #[test]
    fn w79_random_rename_batches_keep_one_document_per_path() {
        let mut config = ProptestConfig {
            cases: 1_000,
            max_shrink_iters: 256,
            fork: false,
            ..ProptestConfig::default()
        };
        config.source_file = Some(file!());
        config.test_name = Some("w79_tests::w79_random_rename_batches_keep_one_document_per_path");
        let rng = proptest::test_runner::TestRng::from_seed(
            proptest::test_runner::RngAlgorithm::ChaCha,
            &RENAME_BATCH_SEED,
        );
        let mut runner = proptest::test_runner::TestRunner::new_with_rng(config, rng);
        let batches = (
            any::<u8>(),
            prop::collection::vec(op_strategy(), 0..7),
            any::<bool>(),
            any::<usize>(),
        );
        if let Err(failure) = runner.run(&batches, |(open_mask, ops, chunked, lead)| {
            rename_batches(open_mask, ops, chunked, lead)
        }) {
            panic!("{failure}\n{runner}");
        }
    }
}

#[cfg(test)]
mod w79b_tests {
    use super::*;

    type Ev = (FsEventKind, PathBuf, Option<PathBuf>);

    fn fixture(files: &[(&str, &str)]) -> (App, PathBuf, ProjectHandle) {
        let (app, root, project) = super::w26_tests::w26_fixture();
        for (rel, text) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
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

    fn open(app: &App, project: ProjectHandle, path: &Path) -> DocHandle {
        app.open_document(project, path).expect("open doc")
    }

    fn renamed(from: &Path, to: &Path) -> Ev {
        (
            FsEventKind::Renamed,
            to.to_path_buf(),
            Some(from.to_path_buf()),
        )
    }

    fn modified(path: &Path) -> Ev {
        (FsEventKind::Modified, path.to_path_buf(), None)
    }

    fn inject(app: &App, project: ProjectHandle, events: &[Ev]) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_batch(
            &mut state,
            project,
            &events
                .iter()
                .map(|(kind, path, old)| FsEvent {
                    kind: *kind,
                    path: path.clone(),
                    old_path: old.clone(),
                    cookie: None,
                })
                .collect::<Vec<_>>(),
            &mut out,
        );
        out
    }

    fn carry_onto(
        batch: &mut FsBatch,
        state: &mut AppState,
        project: ProjectHandle,
        doc: DocHandle,
        from: &Path,
        to: &Path,
    ) {
        repath_doc_state(state, project, doc, from, to);
        batch.repathed.insert(doc);
        batch.carried.insert(doc, to.to_path_buf());
        batch.arrivals.push(doc);
        batch.repathed_any = true;
        batch.touch(doc, Touch::Observe);
        batch
            .tails
            .push((doc, from.to_path_buf(), to.to_path_buf()));
    }

    fn settle(
        app: &App,
        project: ProjectHandle,
        carry: impl FnOnce(&mut FsBatch, &mut AppState),
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut batch = FsBatch::new(&state, project);
        carry(&mut batch, &mut state);
        let mut out = Vec::new();
        let work = batch.plan(&mut state, false, &mut out);
        drop(state);
        if let Some(work) = work {
            let mut state = app.state.lock();
            work.resolve().apply(&mut state, &mut out);
        }
        out
    }

    fn state_of(app: &App, doc: DocHandle) -> (PathBuf, ConflictView, String) {
        let info = app.document(doc).expect("info");
        (
            info.path.clone(),
            info.conflict,
            app.document_text(doc).unwrap_or_default(),
        )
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
        shared_document_path(&app.state.lock(), project)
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

    fn file_changed(out: &[AppEvent]) -> Vec<PathBuf> {
        out.iter()
            .filter_map(|e| match e {
                AppEvent::FileChanged { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn w79b_the_pinned_case_a_promise_a_blocked_rename_cannot_keep_carries_nothing() {
        let (app, root, project) = fixture(&[
            ("sub/d.txt", "c2\n"),
            ("sub/e.txt", "c3\n"),
            ("f.txt", "c4\n"),
            ("sub/g.txt", "c5\n"),
        ]);
        let (d, e, f, g) = (
            root.join("sub/d.txt"),
            root.join("sub/e.txt"),
            root.join("f.txt"),
            root.join("sub/g.txt"),
        );
        let (dd, de, df, dg) = (
            open(&app, project, &d),
            open(&app, project, &e),
            open(&app, project, &f),
            open(&app, project, &g),
        );
        std::fs::rename(&g, &e).unwrap();
        std::fs::rename(&f, &g).unwrap();
        std::fs::rename(&e, &d).unwrap();
        let out = inject(
            &app,
            project,
            &[renamed(&g, &e), renamed(&f, &g), renamed(&e, &d)],
        );
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        assert_eq!(docs_at(&app, project, &d), vec![dd], "{out:?}");
        assert_eq!(docs_at(&app, project, &e), vec![de], "{out:?}");
        assert_eq!(docs_at(&app, project, &f), vec![df], "{out:?}");
        assert_eq!(docs_at(&app, project, &g), vec![dg], "{out:?}");
        assert_eq!(
            state_of(&app, dd),
            (d.clone(), ConflictView::Clean, "c5\n".to_string()),
            "the file at d carries g's bytes: {out:?}"
        );
        assert_eq!(
            state_of(&app, de),
            (e.clone(), ConflictView::DeletedOnDisk, "c3\n".to_string()),
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, df),
            (f.clone(), ConflictView::DeletedOnDisk, "c4\n".to_string()),
            "a carry promised by a rename that is itself blocked is not admitted: {out:?}"
        );
        assert_eq!(offers(&out, df), vec![vec!["g.txt".to_string()]], "{out:?}");
        assert_eq!(
            state_of(&app, dg),
            (g.clone(), ConflictView::Clean, "c4\n".to_string()),
            "the document at g shows the bytes at g: {out:?}"
        );
        for path in [&e, &g, &d] {
            assert!(
                file_changed(&out).contains(path),
                "each blocked rename announces its destination: {out:?}"
            );
        }
    }

    #[test]
    fn w79b_a_chain_of_blocked_carries_propagates_the_block_to_its_head() {
        let (app, root, project) = fixture(&[
            ("a.txt", "A\n"),
            ("b.txt", "B\n"),
            ("c.txt", "C\n"),
            ("d.txt", "D\n"),
            ("x.txt", "X\n"),
        ]);
        let [a, b, c, d, x] =
            ["a.txt", "b.txt", "c.txt", "d.txt", "x.txt"].map(|rel| root.join(rel));
        let (da, db, dc, dd, dx) = (
            open(&app, project, &a),
            open(&app, project, &b),
            open(&app, project, &c),
            open(&app, project, &d),
            open(&app, project, &x),
        );
        std::fs::rename(&x, &a).unwrap();
        std::fs::rename(&a, &b).unwrap();
        std::fs::rename(&b, &c).unwrap();
        let out = inject(
            &app,
            project,
            &[renamed(&x, &a), renamed(&a, &b), renamed(&b, &c)],
        );
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        for (doc, path) in [(da, &a), (db, &b), (dc, &c), (dd, &d), (dx, &x)] {
            assert_eq!(
                app.document(doc).unwrap().path,
                *path,
                "nothing moves while d holds c: {out:?}"
            );
        }
        assert_eq!(
            state_of(&app, dc),
            (c, ConflictView::Clean, "X\n".to_string())
        );
        assert_eq!(state_of(&app, dx).1, ConflictView::DeletedOnDisk);
        assert_eq!(offers(&out, dx), vec![vec!["c.txt".to_string()]], "{out:?}");
        assert_eq!(state_of(&app, da).1, ConflictView::DeletedOnDisk);
        assert_eq!(state_of(&app, db).1, ConflictView::DeletedOnDisk);
        assert_eq!(
            state_of(&app, dd),
            (d, ConflictView::Clean, "D\n".to_string())
        );
    }

    #[test]
    fn w79b_a_swap_is_admitted_as_a_cycle_and_a_rename_depending_on_it_stays_blocked() {
        let (app, root, project) = fixture(&[("a.txt", "A\n"), ("b.txt", "B\n"), ("x.txt", "X\n")]);
        let (a, b, x) = (root.join("a.txt"), root.join("b.txt"), root.join("x.txt"));
        let (da, db, dx) = (
            open(&app, project, &a),
            open(&app, project, &b),
            open(&app, project, &x),
        );
        std::fs::rename(&x, &a).unwrap();
        std::fs::rename(&a, &b).unwrap();
        std::fs::rename(&b, &a).unwrap();
        let out = inject(
            &app,
            project,
            &[renamed(&x, &a), renamed(&a, &b), renamed(&b, &a)],
        );
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        assert_eq!(docs_at(&app, project, &a), vec![db], "{out:?}");
        assert_eq!(docs_at(&app, project, &b), vec![da], "{out:?}");
        assert_eq!(docs_at(&app, project, &x), vec![dx], "{out:?}");
        assert_eq!(
            state_of(&app, da),
            (b, ConflictView::DeletedOnDisk, "A\n".to_string()),
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, db),
            (a.clone(), ConflictView::Clean, "X\n".to_string()),
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, dx),
            (x, ConflictView::DeletedOnDisk, "X\n".to_string()),
            "the document that trusted the swap is not carried onto the arrival: {out:?}"
        );
        assert_eq!(offers(&out, dx), vec![vec!["a.txt".to_string()]], "{out:?}");
    }

    #[test]
    fn w79b_a_chain_that_ends_free_flows_pass_by_pass() {
        let (app, root, project) = fixture(&[("a.txt", "A\n"), ("b.txt", "B\n")]);
        let (a, b, x) = (root.join("a.txt"), root.join("b.txt"), root.join("x.txt"));
        let (da, db) = (open(&app, project, &a), open(&app, project, &b));
        std::fs::rename(&b, &x).unwrap();
        std::fs::rename(&a, &b).unwrap();
        let out = inject(&app, project, &[renamed(&a, &b), renamed(&b, &x)]);
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        assert_eq!(docs_at(&app, project, &b), vec![da], "{out:?}");
        assert_eq!(docs_at(&app, project, &x), vec![db], "{out:?}");
        assert_eq!(
            docs_at(&app, project, &a),
            Vec::<DocHandle>::new(),
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, da),
            (b, ConflictView::Clean, "A\n".to_string()),
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, db),
            (x, ConflictView::Clean, "B\n".to_string()),
            "{out:?}"
        );
    }

    #[test]
    fn w79b_a_collision_at_the_batch_end_keeps_the_document_whose_file_is_there_and_detaches_the_other()
     {
        let (app, root, project) = fixture(&[("a.txt", "A\n"), ("c.txt", "C\n")]);
        let (a, c) = (root.join("a.txt"), root.join("c.txt"));
        let (da, dc) = (open(&app, project, &a), open(&app, project, &c));
        std::fs::rename(&c, &a).unwrap();
        let out = settle(&app, project, |batch, state| {
            carry_onto(batch, state, project, dc, &c, &a);
        });
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        assert_eq!(docs_at(&app, project, &a), vec![dc], "{out:?}");
        assert_eq!(
            state_of(&app, dc),
            (a.clone(), ConflictView::Clean, "C\n".to_string()),
            "the document whose file is at the path keeps it: {out:?}"
        );
        let info = app.document(da).expect("the detached document stays open");
        assert!(
            info.path.as_os_str().is_empty()
                && info.detached_origin.as_deref() == Some(a.as_path())
                && info.dirty
                && info.conflict == ConflictView::Clean,
            "the other is detached with its former path: {info:?} {out:?}"
        );
        assert_eq!(app.document_text(da).unwrap(), "A\n");
        let detached: Vec<AppEvent> = out
            .iter()
            .filter(|event| matches!(event, AppEvent::DocumentDetached { doc, .. } if *doc == da))
            .cloned()
            .collect();
        assert_eq!(detached.len(), 1, "{out:?}");
        assert!(offers(&out, da).is_empty(), "{out:?}");
        std::fs::write(&a, "C2\n").unwrap();
        let out = inject(&app, project, &[modified(&a)]);
        assert_eq!(
            state_of(&app, dc),
            (a.clone(), ConflictView::Clean, "C2\n".to_string()),
            "the holder re-observes the write: {out:?}"
        );
        assert!(
            out.iter().all(|event| {
                !matches!(event, AppEvent::Conflict { doc, .. } | AppEvent::DocumentReloaded { doc, .. } | AppEvent::MoveCandidates { doc, .. } if *doc == da)
            }),
            "a write at the path does not observe the detached document: {out:?}"
        );
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        assert_eq!(
            app.save_document(da).map_err(|e| e.code),
            Err(scode_proto::ErrorCode::Conflict)
        );
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "C2\n");
    }

    #[test]
    fn w79b_a_loser_whose_origin_is_free_returns_and_one_whose_origin_is_held_is_detached() {
        let (app, root, project) = fixture(&[
            ("a.txt", "A\n"),
            ("b.txt", "B\n"),
            ("c.txt", "C\n"),
            ("d.txt", "D\n"),
        ]);
        let [a, b, c, d] = ["a.txt", "b.txt", "c.txt", "d.txt"].map(|rel| root.join(rel));
        let (da, db, dc, dd) = (
            open(&app, project, &a),
            open(&app, project, &b),
            open(&app, project, &c),
            open(&app, project, &d),
        );
        std::fs::write(&b, "D\n").unwrap();
        let out = settle(&app, project, |batch, state| {
            carry_onto(batch, state, project, db, &b, &a);
            carry_onto(batch, state, project, dd, &d, &b);
            carry_onto(batch, state, project, dc, &c, &b);
        });
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        assert_eq!(docs_at(&app, project, &a), vec![da], "{out:?}");
        assert_eq!(docs_at(&app, project, &b), vec![dd], "{out:?}");
        assert_eq!(docs_at(&app, project, &c), vec![dc], "{out:?}");
        assert_eq!(
            docs_at(&app, project, &d),
            Vec::<DocHandle>::new(),
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, da),
            (a.clone(), ConflictView::Clean, "A\n".to_string()),
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, dd),
            (b.clone(), ConflictView::Clean, "D\n".to_string()),
            "the document whose file is at b keeps it: {out:?}"
        );
        assert_eq!(
            state_of(&app, dc),
            (c, ConflictView::Clean, "C\n".to_string()),
            "a loser whose origin is free returns there: {out:?}"
        );
        assert!(file_changed(&out).contains(&b), "{out:?}");
        let info = app.document(db).expect("the detached document stays open");
        assert!(
            info.path.as_os_str().is_empty()
                && info.detached_origin.as_deref() == Some(a.as_path())
                && app.document_text(db).unwrap() == "B\n",
            "a loser whose origin is held is detached: {info:?} {out:?}"
        );
        assert!(
            offers(&out, db).is_empty(),
            "a detached document is offered nothing: {out:?}"
        );
    }

    #[test]
    fn w79b_a_loser_whose_origin_a_document_opened_later_holds_is_detached() {
        let (app, root, project) = fixture(&[("sub/e.txt", "c3\n"), ("sub/g.txt", "c5\n")]);
        let (e, g) = (root.join("sub/e.txt"), root.join("sub/g.txt"));
        let (de, dg) = (open(&app, project, &e), open(&app, project, &g));
        let mut state = app.state.lock();
        let mut batch = FsBatch::new(&state, project);
        carry_onto(&mut batch, &mut state, project, dg, &g, &e);
        drop(state);
        std::fs::remove_file(&g).unwrap();
        std::fs::write(&g, "new\n").unwrap();
        let later = open(&app, project, &g);
        let mut state = app.state.lock();
        let mut out = Vec::new();
        let work = batch.plan(&mut state, false, &mut out);
        drop(state);
        if let Some(work) = work {
            let mut state = app.state.lock();
            work.resolve().apply(&mut state, &mut out);
        }
        assert_eq!(shared_path(&app, project), None, "{out:?}");
        assert_eq!(docs_at(&app, project, &e), vec![de], "{out:?}");
        assert_eq!(docs_at(&app, project, &g), vec![later], "{out:?}");
        assert_eq!(
            state_of(&app, de),
            (e.clone(), ConflictView::Clean, "c3\n".to_string()),
            "{out:?}"
        );
        let info = app.document(dg).expect("the detached document stays open");
        assert!(
            info.path.as_os_str().is_empty()
                && info.detached_origin.as_deref() == Some(e.as_path())
                && app.document_text(dg).unwrap() == "c5\n",
            "the loser is detached under the later arrival: {info:?} {out:?}"
        );
        assert!(offers(&out, dg).is_empty(), "{out:?}");
        assert_eq!(
            state_of(&app, later),
            (g, ConflictView::Clean, "new\n".to_string()),
            "{out:?}"
        );
    }
}

#[cfg(test)]
mod w83_tests {
    use super::*;
    use crate::types::ConflictResolution;
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    fn fixture(files: &[(&str, &str)]) -> (App, PathBuf, ProjectHandle) {
        let (app, root, project) = super::w26_tests::w26_fixture();
        for (rel, text) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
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

    fn modified(path: &Path) -> Ev {
        (FsEventKind::Modified, path.to_path_buf(), None)
    }

    fn to_fs_events(events: &[Ev]) -> Vec<FsEvent> {
        events
            .iter()
            .map(|(kind, path, old)| FsEvent {
                kind: *kind,
                path: path.clone(),
                old_path: old.clone(),
                cookie: None,
            })
            .collect()
    }

    fn inject(app: &App, project: ProjectHandle, events: &[Ev]) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_batch(&mut state, project, &to_fs_events(events), &mut out);
        out
    }

    fn open(app: &App, project: ProjectHandle, path: &Path) -> DocHandle {
        app.open_document(project, path).expect("open doc")
    }

    fn rel(root: &Path, path: &Path) -> String {
        path.strip_prefix(root)
            .unwrap_or(path)
            .display()
            .to_string()
    }

    #[derive(Clone, Debug, PartialEq)]
    struct DocState {
        path: PathBuf,
        view: ConflictView,
        text: String,
        deleted: bool,
    }

    fn state_of(app: &App, doc: DocHandle) -> DocState {
        let info = app.document(doc).expect("info");
        let deleted = app
            .state
            .lock()
            .docs
            .get(&doc)
            .is_some_and(|entry| entry.file_state.deleted);
        DocState {
            path: info.path.clone(),
            view: info.conflict,
            text: app.document_text(doc).unwrap_or_default(),
            deleted,
        }
    }

    fn live_at(app: &App, project: ProjectHandle, path: &Path) -> usize {
        app.state
            .lock()
            .docs
            .values()
            .filter(|entry| {
                entry.project == project && entry.path == path && !entry.file_state.deleted
            })
            .count()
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

    fn disk(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    fn shared_path(app: &App, project: ProjectHandle) -> Option<PathBuf> {
        shared_document_path(&app.state.lock(), project)
    }

    fn violations(app: &App, project: ProjectHandle, docs: &[DocHandle]) -> Vec<String> {
        let mut bad = Vec::new();
        if let Some(path) = shared_path(app, project) {
            bad.push(format!("two live documents at {}", path.display()));
        }
        for doc in docs {
            let s = state_of(app, *doc);
            if s.path.exists() {
                if !s.deleted && s.view == ConflictView::Clean && s.text != disk(&s.path) {
                    bad.push(format!("a clean document differs from its file: {s:?}"));
                }
            } else if s.view != ConflictView::DeletedOnDisk {
                bad.push(format!("a missing file is not surfaced: {s:?}"));
            }
        }
        bad
    }

    fn mv(root: &Path, from: &str, to: &str) -> Ev {
        let (from, to) = (root.join(from), root.join(to));
        std::fs::rename(&from, &to).unwrap();
        renamed(&from, &to)
    }

    fn swap_disk(root: &Path, a: &str, b: &str, temp: &str) -> Vec<Ev> {
        let _ = mv(root, a, temp);
        let _ = mv(root, b, a);
        let _ = mv(root, temp, b);
        vec![
            renamed(&root.join(a), &root.join(b)),
            renamed(&root.join(b), &root.join(a)),
        ]
    }

    const CROSS_EDGE_FILES: [(&str, &str); 8] = [
        ("r.txt", "R\n"),
        ("p.txt", "P\n"),
        ("x.txt", "X\n"),
        ("q.txt", "Q\n"),
        ("a.txt", "A\n"),
        ("b.txt", "B\n"),
        ("c.txt", "C\n"),
        ("d.txt", "D\n"),
    ];
    const CROSS_EDGE_OPEN: [&str; 8] = [
        "r.txt", "p.txt", "x.txt", "q.txt", "a.txt", "b.txt", "c.txt", "d.txt",
    ];

    fn cross_edge_ops(root: &Path, second_swap: bool) -> Vec<Ev> {
        let mut events = vec![mv(root, "r.txt", "p.txt"), mv(root, "p.txt", "x.txt")];
        std::fs::write(root.join("p.txt"), "P2\n").unwrap();
        events.push(mv(root, "p.txt", "x.txt"));
        events.push(mv(root, "x.txt", "q.txt"));
        events.extend(swap_disk(root, "a.txt", "b.txt", "t.txt"));
        if second_swap {
            events.extend(swap_disk(root, "c.txt", "d.txt", "u.txt"));
        }
        events
    }

    #[test]
    fn w83_a_swap_after_a_document_carried_twice_in_the_same_batch_is_admitted_in_every_order() {
        let orders: [(&str, Vec<usize>); 4] = [
            ("disk-order", vec![0, 1, 2, 3, 4, 5, 6, 7]),
            ("swap-first", vec![4, 5, 6, 7, 0, 1, 2, 3]),
            ("second-swap-first", vec![6, 7, 0, 1, 2, 3, 4, 5]),
            ("reversed", vec![7, 6, 5, 4, 3, 2, 1, 0]),
        ];
        let landed = [
            ("a.txt", "b.txt"),
            ("b.txt", "a.txt"),
            ("c.txt", "d.txt"),
            ("d.txt", "c.txt"),
        ];
        let mut placements = Vec::new();
        for (tag, order) in &orders {
            let (app, root, project) = fixture(&CROSS_EDGE_FILES);
            let docs: Vec<DocHandle> = CROSS_EDGE_OPEN
                .iter()
                .map(|name| open(&app, project, &root.join(name)))
                .collect();
            let events = cross_edge_ops(&root, true);
            let ordered: Vec<Ev> = order.iter().map(|&i| events[i].clone()).collect();
            let out = inject(&app, project, &ordered);
            let bad = violations(&app, project, &docs);
            assert!(bad.is_empty(), "{tag}: {bad:?} {out:?}");
            let mut missing = Vec::new();
            for (opened, at) in landed {
                let doc = docs[CROSS_EDGE_OPEN
                    .iter()
                    .position(|name| *name == opened)
                    .unwrap()];
                let want = root.join(at);
                let s = state_of(&app, doc);
                if s.path != want || s.view != ConflictView::Clean || s.text != disk(&want) {
                    missing.push(format!("{opened} not on {at}: {s:?}"));
                }
            }
            placements.push((
                tag.to_string(),
                docs.iter()
                    .map(|doc| {
                        let s = state_of(&app, *doc);
                        (rel(&root, &s.path), s.deleted)
                    })
                    .collect::<Vec<_>>(),
            ));
            let _ = app.close_project(project, crate::types::DirtyPolicy::Discard);
            assert!(
                missing.is_empty(),
                "{tag}: the closed chains behind a document carried twice are not admitted: {missing:?} {out:?}"
            );
        }
        for (tag, placement) in &placements[1..] {
            assert_eq!(
                placement, &placements[0].1,
                "{tag}: a different placement than {}",
                placements[0].0
            );
        }
    }

    #[test]
    fn w83_the_chain_search_finds_the_closed_chain_behind_a_document_carried_twice() {
        let (app, root, project) = fixture(&CROSS_EDGE_FILES);
        for name in CROSS_EDGE_OPEN {
            let _ = open(&app, project, &root.join(name));
        }
        let events = cross_edge_ops(&root, false);
        let mut state = app.state.lock();
        let mut batch = FsBatch::new(&state, project);
        let mut out = Vec::new();
        for (kind, path, old) in &events {
            batch.process(&mut state, *kind, path, old.as_deref(), &mut out);
        }
        let pending = batch.renames.iter().filter(|rename| rename.pending).count();
        let cycle = batch.blocked_cycle(&state);
        let found = cycle.as_ref().map(|links| {
            links
                .iter()
                .map(|(_, carry)| rel(&root, &carry.pre_path))
                .collect::<Vec<_>>()
        });
        assert_eq!(pending, 6, "every rename of the batch is blocked");
        assert!(
            cycle.as_ref().is_some_and(|links| {
                links
                    .iter()
                    .any(|(_, carry)| carry.pre_path == root.join("a.txt"))
                    && links
                        .iter()
                        .any(|(_, carry)| carry.pre_path == root.join("b.txt"))
            }),
            "the search returns the swap behind the cross edge, not nothing: {found:?}"
        );
    }

    #[derive(Clone, Copy, Debug)]
    enum Op {
        Shift(usize, usize),
        Twice(usize, usize),
        Swap(usize, usize),
        Rotate(usize, usize, usize),
    }

    fn op_strategy() -> impl Strategy<Value = Op> {
        prop_oneof![
            (any::<usize>(), any::<usize>()).prop_map(|(a, b)| Op::Shift(a % 6, b % 6)),
            (any::<usize>(), any::<usize>()).prop_map(|(a, b)| Op::Twice(a % 6, b % 6)),
            (any::<usize>(), any::<usize>()).prop_map(|(a, b)| Op::Swap(a % 6, b % 6)),
            (any::<usize>(), any::<usize>(), any::<usize>()).prop_map(|(a, b, c)| Op::Rotate(
                a % 6,
                b % 6,
                c % 6
            )),
        ]
    }

    const NAMES: [&str; 6] = ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt"];

    fn text_of(index: usize) -> String {
        format!("c{index}\n")
    }

    fn restore(root: &Path) {
        for entry in std::fs::read_dir(root).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                std::fs::remove_file(entry.path()).unwrap();
            }
        }
        for (index, name) in NAMES.iter().enumerate() {
            std::fs::write(root.join(name), text_of(index)).unwrap();
        }
    }

    fn apply_ops(root: &Path, ops: &[Op]) -> Vec<Ev> {
        let mut at: Vec<Option<usize>> = (0..6).map(Some).collect();
        let mut events = Vec::new();
        let mut temps = 0usize;
        for op in ops {
            match *op {
                Op::Shift(from, to) | Op::Twice(from, to) => {
                    if at[from].is_none() || from == to {
                        continue;
                    }
                    events.push(mv(root, NAMES[from], NAMES[to]));
                    at[to] = at[from].take();
                    if matches!(op, Op::Twice(..)) {
                        std::fs::write(root.join(NAMES[from]), text_of(from)).unwrap();
                        at[from] = Some(from);
                        events.push(mv(root, NAMES[from], NAMES[to]));
                        at[to] = at[from].take();
                    }
                }
                Op::Swap(a, b) => {
                    if a == b || at[a].is_none() || at[b].is_none() {
                        continue;
                    }
                    temps += 1;
                    let temp = format!("t{temps}.txt");
                    events.push(mv(root, NAMES[a], &temp));
                    let held = at[a].take();
                    events.push(mv(root, NAMES[b], NAMES[a]));
                    at[a] = at[b].take();
                    events.push(mv(root, &temp, NAMES[b]));
                    at[b] = held;
                }
                Op::Rotate(a, b, c) => {
                    if a == b
                        || b == c
                        || a == c
                        || at[a].is_none()
                        || at[b].is_none()
                        || at[c].is_none()
                    {
                        continue;
                    }
                    temps += 1;
                    let temp = format!("t{temps}.txt");
                    events.push(mv(root, NAMES[a], &temp));
                    let held = at[a].take();
                    events.push(mv(root, NAMES[c], NAMES[a]));
                    at[a] = at[c].take();
                    events.push(mv(root, NAMES[b], NAMES[c]));
                    at[c] = at[b].take();
                    events.push(mv(root, &temp, NAMES[b]));
                    at[b] = held;
                }
            }
        }
        events
    }

    fn shuffled(len: usize, seed: u64) -> Vec<usize> {
        let mut order: Vec<usize> = (0..len).collect();
        let mut state = seed | 1;
        for i in (1..len).rev() {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let j = (state >> 33) as usize % (i + 1);
            order.swap(i, j);
        }
        order
    }

    type Placement = BTreeMap<String, (String, bool, ConflictView, String)>;

    fn run_order(
        app: &App,
        project: ProjectHandle,
        root: &Path,
        open_mask: u8,
        ops: &[Op],
        order: impl Fn(usize) -> Vec<usize>,
    ) -> (Placement, Vec<String>, String) {
        restore(root);
        let _ = app.poll_events(Duration::ZERO);
        let mut docs: Vec<(usize, DocHandle)> = Vec::new();
        for (index, name) in NAMES.iter().enumerate() {
            if open_mask >> index & 1 == 1 {
                docs.push((index, open(app, project, &root.join(name))));
            }
        }
        let events = apply_ops(root, ops);
        let ordered: Vec<Ev> = order(events.len())
            .into_iter()
            .map(|i| events[i].clone())
            .collect();
        let out = inject(app, project, &ordered);
        let mut placement = Placement::new();
        for (index, doc) in &docs {
            let s = state_of(app, *doc);
            placement.insert(
                NAMES[*index].to_string(),
                (rel(root, &s.path), s.deleted, s.view, s.text),
            );
        }
        let handles: Vec<DocHandle> = docs.iter().map(|(_, doc)| *doc).collect();
        let bad = violations(app, project, &handles);
        let detail = format!(
            "open_mask={open_mask:b} ops={ops:?} events={:?} order={:?} placement={placement:?} bad={bad:?} out={:?}",
            events
                .iter()
                .map(|(kind, path, old)| (
                    *kind,
                    rel(root, path),
                    old.as_ref().map(|p| rel(root, p))
                ))
                .collect::<Vec<_>>(),
            ordered
                .iter()
                .map(|(_, path, old)| (rel(root, path), old.as_ref().map(|p| rel(root, p))))
                .collect::<Vec<_>>(),
            out.iter()
                .map(|e| format!("{e:?}").chars().take(120).collect::<String>())
                .collect::<Vec<_>>()
        );
        for doc in handles {
            let _ = app.close_document(project, doc, crate::types::DirtyPolicy::Discard);
        }
        let _ = app.poll_events(Duration::ZERO);
        (placement, bad, detail)
    }

    fn same_placement(open_mask: u8, ops: Vec<Op>, seed: u64) -> Result<(), TestCaseError> {
        let files: Vec<(String, String)> = NAMES
            .iter()
            .enumerate()
            .map(|(index, name)| (name.to_string(), text_of(index)))
            .collect();
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str()))
            .collect();
        let (app, root, project) = fixture(&files);
        let (first, bad, detail) = run_order(&app, project, &root, open_mask, &ops, |len| {
            (0..len).collect()
        });
        prop_assert!(
            bad.is_empty(),
            "the arrival order breaks the invariants: {detail}"
        );
        let (reversed, bad, reversed_detail) =
            run_order(&app, project, &root, open_mask, &ops, |len| {
                (0..len).rev().collect()
            });
        prop_assert!(
            bad.is_empty(),
            "the reversed order breaks the invariants: {reversed_detail}"
        );
        prop_assert!(
            reversed == first,
            "the reversed order lands differently: {detail} | {reversed_detail}"
        );
        let (shuffled, bad, shuffled_detail) =
            run_order(&app, project, &root, open_mask, &ops, |len| {
                shuffled(len, seed)
            });
        prop_assert!(
            bad.is_empty(),
            "the shuffled order breaks the invariants: {shuffled_detail}"
        );
        prop_assert!(
            shuffled == first,
            "the shuffled order lands differently: {detail} | {shuffled_detail}"
        );
        let _ = app.close_project(project, crate::types::DirtyPolicy::Discard);
        Ok(())
    }

    const PERMUTATION_SEED: [u8; 32] = [
        0x77, 0x38, 0x33, 0x20, 0x6f, 0x6e, 0x65, 0x20, 0x70, 0x6c, 0x61, 0x63, 0x65, 0x6d, 0x65,
        0x6e, 0x74, 0x20, 0x70, 0x65, 0x72, 0x20, 0x62, 0x61, 0x74, 0x63, 0x68, 0x20, 0x32, 0x30,
        0x32, 0x36,
    ];

    #[test]
    fn w83_random_rename_batches_land_the_same_under_any_permutation() {
        let mut config = ProptestConfig {
            cases: 300,
            max_shrink_iters: 256,
            fork: false,
            ..ProptestConfig::default()
        };
        config.source_file = Some(file!());
        config.test_name =
            Some("w83_tests::w83_random_rename_batches_land_the_same_under_any_permutation");
        let rng = proptest::test_runner::TestRng::from_seed(
            proptest::test_runner::RngAlgorithm::ChaCha,
            &PERMUTATION_SEED,
        );
        let mut runner = proptest::test_runner::TestRunner::new_with_rng(config, rng);
        let batches = (
            any::<u8>(),
            prop::collection::vec(op_strategy(), 1..7),
            any::<u64>(),
        );
        if let Err(failure) = runner.run(&batches, |(open_mask, ops, seed)| {
            same_placement(open_mask, ops, seed)
        }) {
            panic!("{failure}\n{runner}");
        }
    }

    fn carry_onto_and_end(
        app: &App,
        project: ProjectHandle,
        carries: &[(DocHandle, PathBuf, PathBuf)],
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut batch = FsBatch::new(&state, project);
        for (doc, from, to) in carries {
            repath_doc_state(&mut state, project, *doc, from, to);
            batch.repathed.insert(*doc);
            batch.carried.insert(*doc, to.clone());
            batch.arrivals.push(*doc);
            batch.repathed_any = true;
            batch.touch(*doc, Touch::Observe);
            batch.tails.push((*doc, from.clone(), to.clone()));
        }
        let mut out = Vec::new();
        let work = batch.plan(&mut state, false, &mut out);
        drop(state);
        if let Some(work) = work {
            let mut state = app.state.lock();
            work.resolve().apply(&mut state, &mut out);
        }
        out
    }

    struct Loser {
        root: PathBuf,
        p: PathBuf,
        x: DocHandle,
        y: DocHandle,
    }

    fn detached_loser() -> (App, ProjectHandle, Loser) {
        let (app, root, project) = fixture(&[("p.txt", "X\n"), ("o.txt", "Y\n"), ("k.txt", "W\n")]);
        let (p, o, k) = (root.join("p.txt"), root.join("o.txt"), root.join("k.txt"));
        let (x, y, w) = (
            open(&app, project, &p),
            open(&app, project, &o),
            open(&app, project, &k),
        );
        let out = carry_onto_and_end(
            &app,
            project,
            &[(y, o.clone(), p.clone()), (w, k.clone(), o.clone())],
        );
        let info = app.document(y).expect("the loser stays open");
        assert!(
            info.path.as_os_str().is_empty()
                && info.detached_origin.as_deref() == Some(p.as_path())
                && info.dirty
                && info.conflict == ConflictView::Clean
                && app.document_text(y).unwrap() == "Y\n",
            "fixture: the loser is detached: {info:?} {out:?}"
        );
        assert_eq!(
            live_at(&app, project, &p),
            1,
            "fixture: one live document at p"
        );
        (app, project, Loser { root, p, x, y })
    }

    fn detached_events(out: &[AppEvent], doc: DocHandle) -> usize {
        out.iter()
            .filter(|event| matches!(event, AppEvent::DocumentDetached { doc: d, .. } if *d == doc))
            .count()
    }

    #[test]
    fn w83_reconcile_moves_leaves_a_detached_loser_detached_while_the_keeper_holds_the_path() {
        let (app, project, loser) = detached_loser();
        let kept = state_of(&app, loser.x);
        let detached = format!("{:?}", app.document(loser.y));
        let reconciled = app.reconcile_moves();
        assert!(
            reconciled.is_ok(),
            "reconcile_moves refuses: {reconciled:?}"
        );
        assert_eq!(format!("{:?}", app.document(loser.y)), detached);
        assert_eq!(state_of(&app, loser.x), kept);
        assert_eq!(live_at(&app, project, &loser.p), 1);
        assert_eq!(docs_at(&app, project, &loser.p), vec![loser.x]);
        assert_eq!(shared_path(&app, project), None);
        let _ = app.reconcile_moves();
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            surface_missing_docs(&mut state, project, &mut out);
            assert_eq!(detached_events(&out, loser.y), 0, "{out:?}");
        }
        assert_eq!(format!("{:?}", app.document(loser.y)), detached);
        std::fs::write(&loser.p, "X2\n").unwrap();
        let out = inject(&app, project, &[modified(&loser.p)]);
        assert_eq!(state_of(&app, loser.x).text, "X2\n", "{out:?}");
        assert_eq!(format!("{:?}", app.document(loser.y)), detached, "{out:?}");
        let _ = app.reconcile_moves();
        assert_eq!(format!("{:?}", app.document(loser.y)), detached);
        assert_eq!(live_at(&app, project, &loser.p), 1);
        let _ = app.close_document(project, loser.x, crate::types::DirtyPolicy::Discard);
        let reconciled = app.reconcile_moves();
        assert!(reconciled.is_ok());
        assert_eq!(format!("{:?}", app.document(loser.y)), detached);
        assert_eq!(live_at(&app, project, &loser.p), 0);
        let fresh = app.open_document(project, &loser.p).expect("a fresh open");
        assert_ne!(fresh, loser.y, "the detached document is not re-attached");
        assert_eq!(state_of(&app, fresh).text, "X2\n");
        assert_eq!(state_of(&app, fresh).view, ConflictView::Clean);
    }

    #[test]
    fn w83_open_document_at_the_former_path_of_a_detached_loser_returns_the_live_keeper() {
        let mut wrong = Vec::new();
        for i in 0..16 {
            let (app, project, loser) = detached_loser();
            match app.open_document(project, &loser.p) {
                Ok(doc) if doc == loser.x => {}
                Ok(doc) => wrong.push(format!(
                    "project {i}: returned document {} {:?}",
                    doc.as_u64(),
                    state_of(&app, doc)
                )),
                Err(e) => wrong.push(format!("project {i}: {e}")),
            }
            let _ = app.close_project(project, crate::types::DirtyPolicy::Discard);
        }
        assert!(
            wrong.is_empty(),
            "open_document at the keeper's path did not return the keeper: {wrong:?}"
        );
    }

    #[test]
    fn w83_a_save_from_a_detached_loser_is_refused_and_leaves_the_keepers_file() {
        let (app, project, loser) = detached_loser();
        assert_eq!(
            app.save_document(loser.y).map_err(|e| e.code),
            Err(scode_proto::ErrorCode::Conflict)
        );
        app.resolve_conflict(loser.y, ConflictResolution::KeepMine)
            .expect("keep mine");
        let refused = app
            .save_document(loser.y)
            .map_err(|e| (e.code, e.message.clone()));
        assert_eq!(
            refused.as_ref().err().map(|(code, _)| *code),
            Some(scode_proto::ErrorCode::Conflict),
            "a consented save from a detached document must not write over the keeper's file"
        );
        assert!(
            refused
                .as_ref()
                .err()
                .is_some_and(|(_, message)| message.contains("p.txt")),
            "the refusal names the former path: {refused:?}"
        );
        assert_eq!(disk(&loser.p), "X\n");
        assert_eq!(state_of(&app, loser.x).text, "X\n");
        assert_eq!(state_of(&app, loser.x).view, ConflictView::Clean);
        assert_eq!(live_at(&app, project, &loser.p), 1);
        assert_eq!(shared_path(&app, project), None);
        let saved = app.save_as(project, loser.y, &loser.root.join("saved.txt"), false);
        assert!(saved.is_ok(), "{saved:?}");
        let info = app.document(loser.y).unwrap();
        assert!(
            info.path == loser.root.join("saved.txt")
                && info.detached_origin.is_none()
                && !info.dirty,
            "save_as gives the detached document its path back: {info:?}"
        );
        assert_eq!(disk(&loser.root.join("saved.txt")), "Y\n");
        assert_eq!(disk(&loser.p), "X\n");
    }

    #[test]
    fn w83_follow_move_onto_the_former_path_of_a_detached_document_closes_the_keeper_and_leaves_it_detached()
     {
        let mut wrong = Vec::new();
        for i in 0..16 {
            let (app, project, loser) = detached_loser();
            let detached = format!("{:?}", app.document(loser.y));
            let z_path = loser.root.join("z.txt");
            std::fs::write(&z_path, "Z\n").unwrap();
            let z = open(&app, project, &z_path);
            std::fs::remove_file(&z_path).unwrap();
            let first = inject(&app, project, &[removed(&z_path)]);
            assert_eq!(
                state_of(&app, z).view,
                ConflictView::DeletedOnDisk,
                "{first:?}"
            );
            app.follow_move(z, &loser.p)
                .expect("follow onto the keeper's path");
            let events = super::w26_tests::drain_events(&app);
            let closed = events
                .iter()
                .filter(|e| matches!(e, AppEvent::DocumentClosed { doc, .. } if *doc == loser.x))
                .count();
            let seen = (
                closed,
                app.document(loser.x).is_err(),
                app.document(loser.y).is_ok(),
                live_at(&app, project, &loser.p),
                state_of(&app, z),
            );
            let want = (
                1,
                true,
                true,
                1,
                DocState {
                    path: loser.p.clone(),
                    view: ConflictView::Clean,
                    text: "X\n".to_string(),
                    deleted: false,
                },
            );
            if seen != want || format!("{:?}", app.document(loser.y)) != detached {
                wrong.push(format!(
                    "project {i}: {seen:?} loser {:?}",
                    app.document(loser.y)
                ));
            }
            let _ = app.close_project(project, crate::types::DirtyPolicy::Discard);
        }
        assert!(
            wrong.is_empty(),
            "follow_move onto the former path of a detached document: {wrong:?}"
        );
    }
}

#[cfg(test)]
mod w85_tests {
    use super::*;
    use crate::types::DirtyPolicy;

    fn fixture(files: &[(&str, &str)]) -> (App, PathBuf, ProjectHandle) {
        let (app, root, project) = super::w26_tests::w26_fixture();
        for (rel, text) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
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

    type Ev = (FsEventKind, PathBuf, Option<PathBuf>);

    fn renamed(from: &Path, to: &Path) -> Ev {
        (
            FsEventKind::Renamed,
            to.to_path_buf(),
            Some(from.to_path_buf()),
        )
    }

    fn modified(path: &Path) -> Ev {
        (FsEventKind::Modified, path.to_path_buf(), None)
    }

    fn removed(path: &Path) -> Ev {
        (FsEventKind::Removed, path.to_path_buf(), None)
    }

    fn created(path: &Path) -> Ev {
        (FsEventKind::Created, path.to_path_buf(), None)
    }

    fn to_fs_events(events: &[Ev]) -> Vec<FsEvent> {
        events
            .iter()
            .map(|(kind, path, old)| FsEvent {
                kind: *kind,
                path: path.clone(),
                old_path: old.clone(),
                cookie: None,
            })
            .collect()
    }

    fn inject(app: &App, project: ProjectHandle, events: &[Ev]) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_batch(&mut state, project, &to_fs_events(events), &mut out);
        out
    }

    fn queue(app: &App, project: ProjectHandle, events: &[Ev]) {
        let mut state = app.state.lock();
        let proj = state.projects.get_mut(&project).unwrap();
        for event in to_fs_events(events) {
            proj.pending_fs_events.push_back(event);
        }
    }

    fn pending(app: &App, project: ProjectHandle) -> usize {
        app.state
            .lock()
            .projects
            .get(&project)
            .map_or(0, |p| p.pending_fs_events.len())
    }

    fn poll_all(app: &App, project: ProjectHandle) -> Vec<AppEvent> {
        let mut out = Vec::new();
        while pending(app, project) > 0 {
            out.extend(app.poll_events(Duration::from_millis(20)));
        }
        out
    }

    fn open(app: &App, project: ProjectHandle, path: &Path) -> DocHandle {
        app.open_document(project, path).expect("open doc")
    }

    #[derive(Clone, Debug, PartialEq)]
    struct DocState {
        path: PathBuf,
        view: ConflictView,
        text: String,
        deleted: bool,
    }

    fn state_of(app: &App, doc: DocHandle) -> DocState {
        let info = app.document(doc).expect("info");
        let deleted = app
            .state
            .lock()
            .docs
            .get(&doc)
            .is_some_and(|entry| entry.file_state.deleted);
        DocState {
            path: info.path.clone(),
            view: info.conflict,
            text: app.document_text(doc).unwrap_or_default(),
            deleted,
        }
    }

    fn live_at(app: &App, project: ProjectHandle, path: &Path) -> usize {
        app.state
            .lock()
            .docs
            .values()
            .filter(|entry| {
                entry.project == project
                    && !entry.path.as_os_str().is_empty()
                    && entry.path == path
                    && !entry.file_state.deleted
            })
            .count()
    }

    fn docs_at(app: &App, project: ProjectHandle, path: &Path) -> Vec<DocHandle> {
        let mut docs: Vec<DocHandle> = app
            .state
            .lock()
            .docs
            .values()
            .filter(|entry| {
                entry.project == project && !entry.path.as_os_str().is_empty() && entry.path == path
            })
            .map(|entry| entry.handle)
            .collect();
        docs.sort_by_key(|handle| handle.as_u64());
        docs
    }

    fn disk(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    fn violations(app: &App, project: ProjectHandle, docs: &[DocHandle]) -> Vec<String> {
        let mut bad = Vec::new();
        if let Some(path) = shared_document_path(&app.state.lock(), project) {
            bad.push(format!("two live documents at {}", path.display()));
        }
        for doc in docs {
            let s = state_of(app, *doc);
            if s.path.exists() {
                if !s.deleted && s.view == ConflictView::Clean && s.text != disk(&s.path) {
                    bad.push(format!("a clean document differs from its file: {s:?}"));
                }
            } else if s.view != ConflictView::DeletedOnDisk {
                bad.push(format!("a missing file is not surfaced: {s:?}"));
            }
        }
        bad
    }

    fn offers(out: &[AppEvent], doc: DocHandle) -> Vec<Vec<String>> {
        out.iter()
            .filter_map(|e| match e {
                AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => Some(
                    candidates
                        .iter()
                        .map(|c| c.path.display().to_string())
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    }

    fn detached_events(out: &[AppEvent], doc: DocHandle) -> Vec<String> {
        out.iter()
            .filter(|e| {
                let text = format!("{e:?}");
                text.starts_with("DocumentDetached") && text.contains(&format!("doc: {doc:?}"))
            })
            .map(|e| format!("{e:?}"))
            .collect()
    }

    fn detached_from(info: &crate::types::DocumentInfo, origin: &Path) -> bool {
        info.path.as_os_str().is_empty()
            && info.dirty
            && info.conflict == ConflictView::Clean
            && format!("{info:?}")
                .contains(&format!("detached_origin: Some(\"{}\")", origin.display()))
    }

    fn events_naming(out: &[AppEvent], doc: DocHandle) -> Vec<String> {
        out.iter()
            .filter(|e| format!("{e:?}").contains(&format!("doc: {doc:?}")))
            .map(|e| format!("{e:?}").chars().take(60).collect())
            .collect()
    }

    fn landed(app: &App, docs: &[(&DocHandle, &Path, &str)]) -> Vec<String> {
        docs.iter()
            .filter_map(|(doc, at, text)| {
                let s = state_of(app, **doc);
                (s.path != *at || s.deleted || s.view != ConflictView::Clean || s.text != *text)
                    .then(|| format!("not on {}: {s:?}", at.display()))
            })
            .collect()
    }

    fn mv(root: &Path, from: &str, to: &str) -> Ev {
        let (from, to) = (root.join(from), root.join(to));
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::rename(&from, &to).unwrap();
        renamed(&from, &to)
    }

    fn chunked(
        app: &App,
        project: ProjectHandle,
        root: &Path,
        events: &[Ev],
        lead: usize,
        salt: usize,
    ) -> Vec<AppEvent> {
        let mut queued: Vec<Ev> = Vec::new();
        for i in 0..256 - lead {
            let path = root.join(format!("w85-fill-{salt}-{i:03}.txt"));
            std::fs::write(&path, "n\n").unwrap();
            queued.push(created(&path));
        }
        queued.extend(events.iter().take(lead).cloned());
        while queued.len() < 256 + events.len() - lead {
            let n = queued.len();
            let path = root.join(format!("w85-tail-{salt}-{n:03}.txt"));
            std::fs::write(&path, "n\n").unwrap();
            queued.push(created(&path));
        }
        queued.extend(events.iter().skip(lead).cloned());
        queue(app, project, &queued);
        poll_all(app, project)
    }

    const NESTED: [(&str, &str); 2] = [("sub/inner/f.txt", "F\n"), ("sub/g.txt", "G\n")];

    fn nested_ops(root: &Path) -> Vec<Ev> {
        vec![mv(root, "sub/inner", "x"), mv(root, "sub", "sub2")]
    }

    fn nested_landing(app: &App, root: &Path, f: DocHandle, g: DocHandle) -> Vec<String> {
        landed(
            app,
            &[
                (&f, &root.join("x/f.txt"), "F\n"),
                (&g, &root.join("sub2/g.txt"), "G\n"),
            ],
        )
    }

    #[test]
    fn w85_nested_folder_renames_apply_in_batch_order_in_one_chunk() {
        let (app, root, project) = fixture(&NESTED);
        let (f, g) = (
            open(&app, project, &root.join("sub/inner/f.txt")),
            open(&app, project, &root.join("sub/g.txt")),
        );
        let events = nested_ops(&root);
        let out = inject(&app, project, &events);
        assert!(
            nested_landing(&app, &root, f, g).is_empty(),
            "{out:?} f={:?} g={:?}",
            state_of(&app, f),
            state_of(&app, g)
        );
        assert!(offers(&out, f).is_empty(), "{out:?}");
        assert!(violations(&app, project, &[f, g]).is_empty(), "{out:?}");
    }

    #[test]
    fn w85_nested_folder_renames_apply_in_batch_order_over_two_poll_chunks() {
        for lead in 0..=2usize {
            let (app, root, project) = fixture(&NESTED);
            let (f, g) = (
                open(&app, project, &root.join("sub/inner/f.txt")),
                open(&app, project, &root.join("sub/g.txt")),
            );
            let events = nested_ops(&root);
            let out = chunked(&app, project, &root, &events, lead, lead);
            assert!(
                nested_landing(&app, &root, f, g).is_empty(),
                "split after {lead}: {out:?}"
            );
            assert!(
                violations(&app, project, &[f, g]).is_empty(),
                "split after {lead}: {out:?}"
            );
            let _ = app.close_project(project, DirtyPolicy::Discard);
        }
    }

    #[test]
    fn w85_a_reversed_nested_batch_is_another_history_and_keeps_the_invariants() {
        let (app, root, project) = fixture(&NESTED);
        let (f, g) = (
            open(&app, project, &root.join("sub/inner/f.txt")),
            open(&app, project, &root.join("sub/g.txt")),
        );
        let mut events = nested_ops(&root);
        events.reverse();
        let out = inject(&app, project, &events);
        assert_eq!(
            state_of(&app, f),
            DocState {
                path: root.join("sub2/inner/f.txt"),
                view: ConflictView::DeletedOnDisk,
                text: "F\n".to_string(),
                deleted: true,
            },
            "the folder rename came first in this batch: {out:?}"
        );
        assert_eq!(
            offers(&out, f),
            vec![vec![root.join("x/f.txt").display().to_string()]],
            "{out:?}"
        );
        assert!(
            landed(&app, &[(&g, &root.join("sub2/g.txt"), "G\n")]).is_empty(),
            "{out:?}"
        );
        assert!(violations(&app, project, &[f, g]).is_empty(), "{out:?}");
    }

    const INTO_FOLDER: [(&str, &str); 2] = [("f.txt", "F\n"), ("sub/g.txt", "G\n")];

    #[test]
    fn w85_a_file_moved_into_a_folder_then_the_folder_renamed_lands_in_the_folders_new_name() {
        let ops = |root: &Path| vec![mv(root, "f.txt", "sub/h.txt"), mv(root, "sub", "sub2")];
        let landing = |app: &App, root: &Path, f: DocHandle, g: DocHandle| {
            landed(
                app,
                &[
                    (&f, &root.join("sub2/h.txt"), "F\n"),
                    (&g, &root.join("sub2/g.txt"), "G\n"),
                ],
            )
        };
        let (app, root, project) = fixture(&INTO_FOLDER);
        let (f, g) = (
            open(&app, project, &root.join("f.txt")),
            open(&app, project, &root.join("sub/g.txt")),
        );
        let out = inject(&app, project, &ops(&root));
        assert!(
            landing(&app, &root, f, g).is_empty(),
            "{out:?} f={:?} g={:?}",
            state_of(&app, f),
            state_of(&app, g)
        );
        assert!(offers(&out, f).is_empty(), "{out:?}");
        assert!(violations(&app, project, &[f, g]).is_empty(), "{out:?}");
        let _ = app.close_project(project, DirtyPolicy::Discard);
        for lead in 0..=2usize {
            let (app, root, project) = fixture(&INTO_FOLDER);
            let (f, g) = (
                open(&app, project, &root.join("f.txt")),
                open(&app, project, &root.join("sub/g.txt")),
            );
            let out = chunked(&app, project, &root, &ops(&root), lead, 10 + lead);
            assert!(
                landing(&app, &root, f, g).is_empty(),
                "split after {lead}: {out:?}"
            );
            let _ = app.close_project(project, DirtyPolicy::Discard);
        }
    }

    #[test]
    fn w85_a_folder_moved_into_another_folder_then_the_outer_folder_renamed_lands_in_its_new_name()
    {
        let (app, root, project) = fixture(&[
            ("sub/f.txt", "F\n"),
            ("sub/g.txt", "G\n"),
            ("other/h.txt", "H\n"),
        ]);
        let (f, g, h) = (
            open(&app, project, &root.join("sub/f.txt")),
            open(&app, project, &root.join("sub/g.txt")),
            open(&app, project, &root.join("other/h.txt")),
        );
        let events = vec![mv(&root, "sub", "other/inner"), mv(&root, "other", "sub2")];
        let out = inject(&app, project, &events);
        let bad = landed(
            &app,
            &[
                (&f, &root.join("sub2/inner/f.txt"), "F\n"),
                (&g, &root.join("sub2/inner/g.txt"), "G\n"),
                (&h, &root.join("sub2/h.txt"), "H\n"),
            ],
        );
        assert!(bad.is_empty(), "{bad:?} {out:?}");
        assert!(violations(&app, project, &[f, g, h]).is_empty(), "{out:?}");
    }

    const FOLDER_SWAP: [(&str, &str); 4] = [
        ("sub/f.txt", "F1\n"),
        ("sub/g.txt", "G1\n"),
        ("other/f.txt", "F2\n"),
        ("other/g.txt", "G2\n"),
    ];

    fn swap_docs(
        app: &App,
        project: ProjectHandle,
        root: &Path,
    ) -> (DocHandle, DocHandle, DocHandle, DocHandle) {
        (
            open(app, project, &root.join("sub/f.txt")),
            open(app, project, &root.join("sub/g.txt")),
            open(app, project, &root.join("other/f.txt")),
            open(app, project, &root.join("other/g.txt")),
        )
    }

    fn inner_swap_landing(
        app: &App,
        root: &Path,
        docs: &(DocHandle, DocHandle, DocHandle, DocHandle),
    ) -> Vec<String> {
        let (f1, g1, f2, g2) = docs;
        landed(
            app,
            &[
                (f1, &root.join("other/g.txt"), "F1\n"),
                (g1, &root.join("other/f.txt"), "G1\n"),
                (f2, &root.join("sub/f.txt"), "F2\n"),
                (g2, &root.join("sub/g.txt"), "G2\n"),
            ],
        )
    }

    fn inner_swap_ops(root: &Path) -> Vec<Ev> {
        std::fs::rename(root.join("sub/f.txt"), root.join("sub/t.txt")).unwrap();
        std::fs::rename(root.join("sub/g.txt"), root.join("sub/f.txt")).unwrap();
        std::fs::rename(root.join("sub/t.txt"), root.join("sub/g.txt")).unwrap();
        std::fs::rename(root.join("sub"), root.join("T")).unwrap();
        std::fs::rename(root.join("other"), root.join("sub")).unwrap();
        std::fs::rename(root.join("T"), root.join("other")).unwrap();
        vec![
            renamed(&root.join("sub/f.txt"), &root.join("sub/g.txt")),
            renamed(&root.join("sub/g.txt"), &root.join("sub/f.txt")),
            renamed(&root.join("sub"), &root.join("other")),
            renamed(&root.join("other"), &root.join("sub")),
        ]
    }

    #[test]
    fn w85_a_folder_swap_with_an_inner_file_swap_lands_each_document_on_its_own_file() {
        let (app, root, project) = fixture(&FOLDER_SWAP);
        let docs = swap_docs(&app, project, &root);
        let events = inner_swap_ops(&root);
        assert_eq!(
            disk(&root.join("other/g.txt")),
            "F1\n",
            "the disk holds the swapped files"
        );
        let out = inject(&app, project, &events);
        let bad = inner_swap_landing(&app, &root, &docs);
        assert!(
            bad.is_empty(),
            "{bad:?} {out:?} docs={:?}",
            state_of(&app, docs.0)
        );
        assert!(
            violations(&app, project, &[docs.0, docs.1, docs.2, docs.3]).is_empty(),
            "{out:?}"
        );
        let _ = app.close_project(project, DirtyPolicy::Discard);
        for lead in 0..=4usize {
            let (app, root, project) = fixture(&FOLDER_SWAP);
            let docs = swap_docs(&app, project, &root);
            let events = inner_swap_ops(&root);
            let out = chunked(&app, project, &root, &events, lead, 20 + lead);
            let bad = inner_swap_landing(&app, &root, &docs);
            assert!(bad.is_empty(), "split after {lead}: {bad:?} {out:?}");
            let _ = app.close_project(project, DirtyPolicy::Discard);
        }
    }

    fn file_out_ops(root: &Path) -> Vec<Ev> {
        std::fs::rename(root.join("sub"), root.join("T")).unwrap();
        std::fs::rename(root.join("other"), root.join("sub")).unwrap();
        std::fs::rename(root.join("T"), root.join("other")).unwrap();
        std::fs::rename(root.join("other/g.txt"), root.join("h.txt")).unwrap();
        vec![
            renamed(&root.join("sub"), &root.join("other")),
            renamed(&root.join("other"), &root.join("sub")),
            renamed(&root.join("other/g.txt"), &root.join("h.txt")),
        ]
    }

    #[test]
    fn w85_a_folder_swap_then_a_file_moved_out_of_the_swapped_folder_lands_on_its_own_document() {
        let (app, root, project) = fixture(&FOLDER_SWAP);
        let docs = swap_docs(&app, project, &root);
        let events = file_out_ops(&root);
        assert_eq!(disk(&root.join("h.txt")), "G1\n");
        let out = inject(&app, project, &events);
        let (f1, g1, f2, g2) = docs;
        let bad = landed(
            &app,
            &[
                (&f1, &root.join("other/f.txt"), "F1\n"),
                (&g1, &root.join("h.txt"), "G1\n"),
                (&f2, &root.join("sub/f.txt"), "F2\n"),
                (&g2, &root.join("sub/g.txt"), "G2\n"),
            ],
        );
        assert!(
            bad.is_empty(),
            "{bad:?} {out:?} g1={:?} g2={:?}",
            state_of(&app, g1),
            state_of(&app, g2)
        );
        assert!(
            violations(&app, project, &[f1, g1, f2, g2]).is_empty(),
            "{out:?}"
        );
        let _ = app.close_project(project, DirtyPolicy::Discard);
        for lead in 0..=3usize {
            let (app, root, project) = fixture(&FOLDER_SWAP);
            let docs = swap_docs(&app, project, &root);
            let events = file_out_ops(&root);
            let out = chunked(&app, project, &root, &events, lead, 30 + lead);
            let (f1, g1, f2, g2) = docs;
            let bad = landed(
                &app,
                &[
                    (&f1, &root.join("other/f.txt"), "F1\n"),
                    (&g1, &root.join("h.txt"), "G1\n"),
                    (&f2, &root.join("sub/f.txt"), "F2\n"),
                    (&g2, &root.join("sub/g.txt"), "G2\n"),
                ],
            );
            assert!(bad.is_empty(), "split after {lead}: {bad:?} {out:?}");
            let _ = app.close_project(project, DirtyPolicy::Discard);
        }
    }

    struct Detached {
        root: PathBuf,
        p: PathBuf,
        o: PathBuf,
        x: DocHandle,
        y: DocHandle,
        w: DocHandle,
    }

    fn carry_onto_and_end(
        app: &App,
        project: ProjectHandle,
        carries: &[(DocHandle, PathBuf, PathBuf)],
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut batch = FsBatch::new(&state, project);
        for (doc, from, to) in carries {
            repath_doc_state(&mut state, project, *doc, from, to);
            batch.repathed.insert(*doc);
            batch.carried.insert(*doc, to.clone());
            batch.arrivals.push(*doc);
            batch.repathed_any = true;
            batch.touch(*doc, Touch::Observe);
            batch.tails.push((*doc, from.clone(), to.clone()));
        }
        let mut out = Vec::new();
        let work = batch.plan(&mut state, false, &mut out);
        drop(state);
        if let Some(work) = work {
            let mut state = app.state.lock();
            work.resolve().apply(&mut state, &mut out);
        }
        out
    }

    fn detached_loser(files: &[(&str, &str)]) -> (App, ProjectHandle, Detached) {
        let (app, root, project) = fixture(files);
        let (p, o, k) = (root.join("p.txt"), root.join("o.txt"), root.join("k.txt"));
        let (x, y, w) = (
            open(&app, project, &p),
            open(&app, project, &o),
            open(&app, project, &k),
        );
        let out = carry_onto_and_end(
            &app,
            project,
            &[(y, o.clone(), p.clone()), (w, k.clone(), o.clone())],
        );
        let info = app.document(y).expect("the loser stays open");
        assert!(
            info.path.as_os_str().is_empty()
                && format!("{info:?}")
                    .contains(&format!("detached_origin: Some(\"{}\")", p.display()))
                && info.dirty
                && info.conflict == ConflictView::Clean
                && app.document_text(y).unwrap() == "Y\n",
            "fixture: the loser is detached: {info:?} {out:?}"
        );
        assert_eq!(
            detached_events(&out, y),
            vec![format!(
                "DocumentDetached {{ project: {:?}, doc: {:?}, origin: {:?} }}",
                project, y, p
            )],
            "{out:?}"
        );
        assert_eq!(live_at(&app, project, &p), 1);
        (
            app,
            project,
            Detached {
                root,
                p,
                o,
                x,
                y,
                w,
            },
        )
    }

    const LOSER_FILES: [(&str, &str); 3] = [("p.txt", "X\n"), ("o.txt", "Y\n"), ("k.txt", "W\n")];

    #[test]
    fn w85_a_loser_of_the_release_with_no_free_origin_is_detached_once_and_nothing_observes_it_afterwards()
     {
        let (app, project, d) = detached_loser(&LOSER_FILES);
        let detached = format!("{:?}", app.document(d.y));
        let (sx, sw) = (state_of(&app, d.x), state_of(&app, d.w));
        assert_eq!(sx.path, d.p);
        assert_eq!(sw.path, d.o);
        assert_eq!(
            docs_at(&app, project, &d.p),
            vec![d.x],
            "the keeper alone names the path"
        );
        assert_eq!(docs_at(&app, project, &d.o), vec![d.w]);
        let reconciled = app.reconcile_moves();
        assert!(reconciled.is_ok());
        assert_eq!(format!("{:?}", app.document(d.y)), detached);
        let q = d.root.join("q.txt");
        std::fs::write(&q, "Q\n").unwrap();
        std::fs::rename(&q, &d.p).unwrap();
        let out = inject(&app, project, &[renamed(&q, &d.p)]);
        assert_eq!(state_of(&app, d.x).text, "Q\n", "{out:?}");
        assert_eq!(format!("{:?}", app.document(d.y)), detached, "{out:?}");
        assert!(
            events_naming(&out, d.y).is_empty(),
            "the detached document is not observed: {out:?}"
        );
        assert_eq!(live_at(&app, project, &d.p), 1);
        std::fs::remove_file(&d.p).unwrap();
        let out = inject(&app, project, &[removed(&d.p)]);
        assert_eq!(
            state_of(&app, d.x).view,
            ConflictView::DeletedOnDisk,
            "{out:?}"
        );
        assert_eq!(format!("{:?}", app.document(d.y)), detached, "{out:?}");
        assert!(events_naming(&out, d.y).is_empty(), "{out:?}");
        let out = inject(&app, project, &[created(&d.p)]);
        std::fs::write(&d.p, "X2\n").unwrap();
        let out = [out, inject(&app, project, &[modified(&d.p)])].concat();
        assert_eq!(state_of(&app, d.x).view, ConflictView::Clean, "{out:?}");
        assert_eq!(format!("{:?}", app.document(d.y)), detached, "{out:?}");
        assert!(events_naming(&out, d.y).is_empty(), "{out:?}");
    }

    #[test]
    fn w85_nothing_heals_reoffers_or_observes_a_detached_document() {
        let (app, project, d) = detached_loser(&LOSER_FILES);
        let detached = format!("{:?}", app.document(d.y));
        let _ = app.reconcile_moves();
        {
            let mut state = app.state.lock();
            let mut out = Vec::new();
            surface_missing_docs(&mut state, project, &mut out);
            assert!(events_naming(&out, d.y).is_empty(), "{out:?}");
        }
        let found = d.root.join("found.txt");
        std::fs::write(&found, "Y\n").unwrap();
        assert_eq!(
            app.follow_move(d.y, &found).map_err(|e| e.code),
            Err(scode_proto::ErrorCode::Conflict),
            "a detached document has no move to follow"
        );
        assert_eq!(
            app.dismiss_move_candidates(d.y).map_err(|e| e.code),
            Err(scode_proto::ErrorCode::Conflict)
        );
        assert_eq!(
            app.reload_document(d.y).map_err(|e| e.code),
            Err(scode_proto::ErrorCode::NotFound),
            "there is no file to reload from"
        );
        assert_eq!(format!("{:?}", app.document(d.y)), detached);
        assert_eq!(
            app.close_document(project, d.y, DirtyPolicy::Prompt)
                .map_err(|e| e.code),
            Err(scode_proto::ErrorCode::Conflict),
            "closing a detached document prompts like a dirty one"
        );
        assert_eq!(
            app.close_document(project, d.y, DirtyPolicy::SaveAll)
                .map_err(|e| e.code),
            Err(scode_proto::ErrorCode::Conflict),
            "SaveAll cannot save a detached document"
        );
        assert_eq!(format!("{:?}", app.document(d.y)), detached);
        let report = app.save_all(project).expect("save all");
        assert_eq!(report.saved.len(), 0);
        assert_eq!(report.failed.len(), 1, "{report:?}");
        assert_eq!(report.failed[0].0, d.p, "reported under its former path");
        assert_eq!(format!("{:?}", app.document(d.y)), detached);
        app.close_document(project, d.y, DirtyPolicy::Discard)
            .expect("discard closes it");
        assert!(app.document(d.y).is_err());
        assert_eq!(state_of(&app, d.x).path, d.p);
    }

    #[test]
    fn w85_a_detached_document_gains_a_path_through_save_as_only() {
        let (app, project, d) = detached_loser(&LOSER_FILES);
        let detached = format!("{:?}", app.document(d.y));
        assert_eq!(
            app.save_document(d.y).map_err(|e| e.code),
            Err(scode_proto::ErrorCode::Conflict)
        );
        assert_eq!(disk(&d.p), "X\n");
        assert_eq!(format!("{:?}", app.document(d.y)), detached);
        let target = d.root.join("again.txt");
        std::fs::write(&target, "OLD\n").unwrap();
        assert_eq!(
            app.save_as(project, d.y, &target, false)
                .map_err(|e| e.code),
            Err(scode_proto::ErrorCode::Conflict),
            "an existing target needs overwrite"
        );
        let saved = app.save_as(project, d.y, &target, true).expect("save as");
        assert_eq!(saved.path, target);
        assert_eq!(disk(&target), "Y\n");
        let info = app.document(d.y).unwrap();
        assert!(
            info.path == target
                && format!("{info:?}").contains("detached_origin: None")
                && !info.dirty,
            "{info:?}"
        );
        assert_eq!(live_at(&app, project, &target), 1);
        assert_eq!(state_of(&app, d.x).path, d.p);
        assert_eq!(disk(&d.p), "X\n");
        app.close_document(project, d.y, DirtyPolicy::Prompt)
            .expect("no longer dirty");
    }

    #[test]
    fn w85_rename_file_cannot_carry_a_detached_document_and_delete_file_leaves_it_alone() {
        let (app, project, d) = detached_loser(&LOSER_FILES);
        let detached = format!("{:?}", app.document(d.y));
        let z = d.root.join("z.txt");
        let report = app
            .rename_file(project, &d.p, &z)
            .expect("rename the keeper's file");
        assert_eq!(report.to.as_deref(), Some(z.as_path()));
        assert_eq!(state_of(&app, d.x).path, z);
        assert_eq!(format!("{:?}", app.document(d.y)), detached);
        let out = inject(&app, project, &[renamed(&d.p, &z)]);
        assert!(events_naming(&out, d.y).is_empty(), "{out:?}");
        assert_eq!(live_at(&app, project, &z), 1);
        assert_eq!(
            app.save_document(d.x).map(|_| ()).map_err(|e| e.code),
            Ok(())
        );
        assert_eq!(format!("{:?}", app.document(d.y)), detached);
        let deleted = app.delete_file(project, &z, DirtyPolicy::Discard);
        assert!(deleted.is_ok(), "{deleted:?}");
        assert!(app.document(d.x).is_err());
        assert_eq!(
            format!("{:?}", app.document(d.y)),
            detached,
            "the detached document is not at the deleted path"
        );
        assert_eq!(app.document(d.w).map(|i| i.path), Ok(d.o.clone()));
    }

    #[test]
    fn w85_open_document_at_the_former_path_is_the_keeper_then_a_fresh_open_once_the_keeper_closes()
    {
        let (app, project, d) = detached_loser(&LOSER_FILES);
        assert_eq!(app.open_document(project, &d.p), Ok(d.x));
        app.close_document(project, d.x, DirtyPolicy::Discard)
            .expect("close the keeper");
        let fresh = app.open_document(project, &d.p).expect("a fresh open");
        assert_ne!(fresh, d.y);
        assert_eq!(
            state_of(&app, fresh),
            DocState {
                path: d.p.clone(),
                view: ConflictView::Clean,
                text: "X\n".to_string(),
                deleted: false
            }
        );
        assert_eq!(docs_at(&app, project, &d.p), vec![fresh]);
        let _ = app.reconcile_moves();
        assert!(
            app.document(d.y).is_ok()
                && detached_from(&app.document(d.y).expect("still open"), &d.p)
        );
    }

    #[test]
    fn w85_a_detached_document_is_not_written_into_the_session() {
        let (app, project, d) = detached_loser(&LOSER_FILES);
        let tabs = {
            let mut state = app.state.lock();
            crate::write_session_locked(&mut state, project);
            let session_path = state.paths.session_file(&d.root);
            let loaded =
                scode_workspace::Session::load(state.fs.as_ref(), &session_path).expect("session");
            loaded.session.window.open_tabs
        };
        let paths: Vec<String> = tabs.iter().map(|t| t.path.display().to_string()).collect();
        assert!(!paths.iter().any(|p| p.is_empty()), "{paths:?}");
        assert_eq!(
            paths.len(),
            2,
            "the keeper and the returned document: {paths:?}"
        );
        let report = app
            .close_project(project, DirtyPolicy::Prompt)
            .expect("close report");
        assert!(!report.closed, "{report:?}");
        assert_eq!(
            report.dirty_blocked,
            vec![d.p.clone()],
            "the detached document blocks under its former path"
        );
        app.close_project(project, DirtyPolicy::Discard)
            .expect("discard closes");
    }
}

#[cfg(test)]
mod w87_tests {
    use super::*;
    use crate::types::DirtyPolicy;

    fn fixture(files: &[(&str, &str)]) -> (App, PathBuf, ProjectHandle) {
        let (app, root, project) = super::w26_tests::w26_fixture();
        for (rel, text) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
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

    fn renamed(from: &Path, to: &Path) -> FsEvent {
        FsEvent::renamed(from, to)
    }

    fn removed(path: &Path) -> FsEvent {
        FsEvent::removed(path)
    }

    fn created(path: &Path) -> FsEvent {
        FsEvent::created(path)
    }

    fn modified(path: &Path) -> FsEvent {
        FsEvent::modified(path)
    }

    fn inject(app: &App, project: ProjectHandle, events: &[FsEvent]) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_batch(&mut state, project, events, &mut out);
        out
    }

    fn queue(app: &App, project: ProjectHandle, events: &[FsEvent]) {
        let mut state = app.state.lock();
        let proj = state.projects.get_mut(&project).unwrap();
        for event in events {
            proj.pending_fs_events.push_back(event.clone());
        }
    }

    fn pending(app: &App, project: ProjectHandle) -> usize {
        app.state
            .lock()
            .projects
            .get(&project)
            .map_or(0, |p| p.pending_fs_events.len())
    }

    fn emission(app: &App, project: ProjectHandle, events: &[FsEvent]) -> Vec<AppEvent> {
        queue(app, project, events);
        let mut out = Vec::new();
        while pending(app, project) > 0 {
            out.extend(app.poll_events(Duration::from_millis(20)));
        }
        out
    }

    fn open(app: &App, project: ProjectHandle, path: &Path) -> DocHandle {
        app.open_document(project, path).expect("open doc")
    }

    #[derive(Clone, Debug, PartialEq)]
    struct DocState {
        path: PathBuf,
        view: ConflictView,
        text: String,
        dirty: bool,
        deleted: bool,
    }

    fn state_of(app: &App, doc: DocHandle) -> DocState {
        let info = app.document(doc).expect("info");
        let deleted = app
            .state
            .lock()
            .docs
            .get(&doc)
            .is_some_and(|entry| entry.file_state.deleted);
        DocState {
            path: info.path.clone(),
            view: info.conflict,
            text: app.document_text(doc).unwrap_or_default(),
            dirty: info.dirty,
            deleted,
        }
    }

    fn clean(path: &Path, text: &str) -> DocState {
        DocState {
            path: path.to_path_buf(),
            view: ConflictView::Clean,
            text: text.to_string(),
            dirty: false,
            deleted: false,
        }
    }

    fn disk(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    fn landed(app: &App, docs: &[(&DocHandle, &Path, &str)]) -> Vec<String> {
        docs.iter()
            .filter_map(|(doc, at, text)| {
                let s = state_of(app, **doc);
                (s.path != *at || s.deleted || s.view != ConflictView::Clean || s.text != *text)
                    .then(|| format!("not on {}: {s:?}", at.display()))
            })
            .collect()
    }

    fn violations(app: &App, project: ProjectHandle, docs: &[DocHandle]) -> Vec<String> {
        let mut bad = Vec::new();
        if let Some(path) = shared_document_path(&app.state.lock(), project) {
            bad.push(format!("two live documents at {}", path.display()));
        }
        for doc in docs {
            let s = state_of(app, *doc);
            if s.path.exists() {
                if !s.dirty
                    && !s.deleted
                    && s.view == ConflictView::Clean
                    && s.text != disk(&s.path)
                {
                    bad.push(format!("a clean document differs from its file: {s:?}"));
                }
            } else if s.view != ConflictView::DeletedOnDisk {
                bad.push(format!("a missing file is not surfaced: {s:?}"));
            }
        }
        bad
    }

    fn offers(out: &[AppEvent], doc: DocHandle) -> Vec<Vec<String>> {
        out.iter()
            .filter_map(|e| match e {
                AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => Some(
                    candidates
                        .iter()
                        .map(|c| c.path.display().to_string())
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    }

    fn batch_in_progress(app: &App, project: ProjectHandle) -> bool {
        FsBatch::in_progress(&app.state.lock(), project).is_some()
    }

    fn mv(root: &Path, from: &str, to: &str) {
        let (from, to) = (root.join(from), root.join(to));
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::rename(&from, &to).unwrap();
    }

    fn swap_dirs(root: &Path, a: &str, b: &str, temp: &str) -> Vec<FsEvent> {
        mv(root, a, temp);
        mv(root, b, a);
        mv(root, temp, b);
        vec![
            renamed(&root.join(a), &root.join(b)),
            renamed(&root.join(b), &root.join(a)),
        ]
    }

    #[test]
    fn w87_a_swap_whose_second_half_selects_nothing_does_not_capture_a_file_moved_into_the_swapped_folder_later()
     {
        let (app, root, project) = fixture(&[
            ("a.txt", "A\n"),
            ("b.txt", "B\n"),
            ("sub/inner/h.txt", "H\n"),
            ("other/k.txt", "K\n"),
        ]);
        let (a, b, h) = (
            open(&app, project, &root.join("a.txt")),
            open(&app, project, &root.join("b.txt")),
            open(&app, project, &root.join("sub/inner/h.txt")),
        );
        let mut events = swap_dirs(&root, "sub/inner", "other", "T");
        mv(&root, "b.txt", "other/n.txt");
        events.push(renamed(&root.join("b.txt"), &root.join("other/n.txt")));
        assert_eq!(disk(&root.join("other/n.txt")), "B\n");
        let out = inject(&app, project, &events);
        let bad = landed(
            &app,
            &[
                (&a, &root.join("a.txt"), "A\n"),
                (&b, &root.join("other/n.txt"), "B\n"),
                (&h, &root.join("other/h.txt"), "H\n"),
            ],
        );
        assert!(bad.is_empty(), "{bad:?} {out:?}");
        assert!(offers(&out, b).is_empty(), "{out:?}");
        assert!(violations(&app, project, &[a, b, h]).is_empty(), "{out:?}");
    }

    #[test]
    fn w87_a_swap_whose_second_half_selects_nothing_does_not_capture_a_file_carried_through_the_swapped_folder_by_a_rotation()
     {
        let (app, root, project) = fixture(&[
            ("a.txt", "A\n"),
            ("b.txt", "B\n"),
            ("sub/f.txt", "F\n"),
            ("sub/inner/h.txt", "H\n"),
            ("other/k.txt", "K\n"),
            ("d.txt", "D\n"),
        ]);
        let (a, b, f, k) = (
            open(&app, project, &root.join("a.txt")),
            open(&app, project, &root.join("b.txt")),
            open(&app, project, &root.join("sub/f.txt")),
            open(&app, project, &root.join("other/k.txt")),
        );
        let mut events = swap_dirs(&root, "sub/inner", "other", "T");
        mv(&root, "d.txt", "other/m.txt");
        mv(&root, "sub/f.txt", "t.txt");
        mv(&root, "other/m.txt", "sub/f.txt");
        mv(&root, "sub/inner/k.txt", "other/m.txt");
        mv(&root, "t.txt", "sub/inner/k.txt");
        events.push(renamed(&root.join("d.txt"), &root.join("sub/f.txt")));
        events.push(renamed(
            &root.join("sub/f.txt"),
            &root.join("sub/inner/k.txt"),
        ));
        events.push(renamed(
            &root.join("sub/inner/k.txt"),
            &root.join("other/m.txt"),
        ));
        assert_eq!(disk(&root.join("sub/inner/k.txt")), "F\n");
        assert_eq!(disk(&root.join("other/m.txt")), "K\n");
        let out = inject(&app, project, &events);
        let bad = landed(
            &app,
            &[
                (&a, &root.join("a.txt"), "A\n"),
                (&b, &root.join("b.txt"), "B\n"),
                (&f, &root.join("sub/inner/k.txt"), "F\n"),
                (&k, &root.join("other/m.txt"), "K\n"),
            ],
        );
        assert!(bad.is_empty(), "{bad:?} {out:?}");
        assert!(offers(&out, f).is_empty(), "{out:?}");
        assert!(
            violations(&app, project, &[a, b, f, k]).is_empty(),
            "{out:?}"
        );
    }

    const FOLDER_SWAP: [(&str, &str); 4] = [
        ("sub/f.txt", "F1\n"),
        ("sub/g.txt", "G1\n"),
        ("other/f.txt", "F2\n"),
        ("other/g.txt", "G2\n"),
    ];

    struct Swapped {
        root: PathBuf,
        f1: DocHandle,
        g1: DocHandle,
        f2: DocHandle,
        g2: DocHandle,
    }

    fn swapped_docs(app: &App, project: ProjectHandle, root: &Path) -> Swapped {
        Swapped {
            root: root.to_path_buf(),
            f1: open(app, project, &root.join("sub/f.txt")),
            g1: open(app, project, &root.join("sub/g.txt")),
            f2: open(app, project, &root.join("other/f.txt")),
            g2: open(app, project, &root.join("other/g.txt")),
        }
    }

    fn swap_then_file_out(root: &Path) -> Vec<FsEvent> {
        let events = swap_dirs(root, "sub", "other", "T");
        mv(root, "other/g.txt", "h.txt");
        events
    }

    fn swap_then_file_out_landing(app: &App, s: &Swapped) -> Vec<String> {
        let root = &s.root;
        landed(
            app,
            &[
                (&s.f1, &root.join("other/f.txt"), "F1\n"),
                (&s.g1, &root.join("h.txt"), "G1\n"),
                (&s.f2, &root.join("sub/f.txt"), "F2\n"),
                (&s.g2, &root.join("sub/g.txt"), "G2\n"),
            ],
        )
    }

    #[test]
    fn w87_a_stale_source_naming_the_pre_swap_path_carries_the_moved_files_document_and_leaves_the_other_folders_document()
     {
        let (app, root, project) = fixture(&FOLDER_SWAP);
        let s = swapped_docs(&app, project, &root);
        let mut events = swap_then_file_out(&root);
        events.push(renamed(&root.join("sub/g.txt"), &root.join("h.txt")));
        assert_eq!(disk(&root.join("h.txt")), "G1\n");
        assert_eq!(disk(&root.join("sub/g.txt")), "G2\n");
        let out = inject(&app, project, &events);
        let bad = swap_then_file_out_landing(&app, &s);
        assert!(
            bad.is_empty(),
            "{bad:?} {out:?} g1={:?} g2={:?}",
            state_of(&app, s.g1),
            state_of(&app, s.g2)
        );
        assert!(offers(&out, s.g1).is_empty(), "{out:?}");
        assert!(
            violations(&app, project, &[s.f1, s.g1, s.f2, s.g2]).is_empty(),
            "{out:?}"
        );
    }

    #[test]
    fn w87_a_stale_source_under_the_removed_temp_folder_carries_the_moved_files_document() {
        let (app, root, project) = fixture(&FOLDER_SWAP);
        let s = swapped_docs(&app, project, &root);
        let mut events = swap_then_file_out(&root);
        events.push(removed(&root.join("T")));
        events.push(renamed(&root.join("T/g.txt"), &root.join("h.txt")));
        let out = inject(&app, project, &events);
        let bad = swap_then_file_out_landing(&app, &s);
        assert!(bad.is_empty(), "{bad:?} {out:?}");
        assert!(offers(&out, s.g1).is_empty(), "{out:?}");
        assert!(
            violations(&app, project, &[s.f1, s.g1, s.f2, s.g2]).is_empty(),
            "{out:?}"
        );
    }

    #[test]
    fn w87_a_bare_created_after_a_swap_is_a_candidate_never_a_carry() {
        let (app, root, project) = fixture(&FOLDER_SWAP);
        let s = swapped_docs(&app, project, &root);
        let mut events = swap_then_file_out(&root);
        events.push(created(&root.join("h.txt")));
        let out = inject(&app, project, &events);
        assert_eq!(
            state_of(&app, s.g2),
            clean(&root.join("sub/g.txt"), "G2\n"),
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, s.f1),
            clean(&root.join("other/f.txt"), "F1\n"),
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, s.g1),
            DocState {
                path: root.join("other/g.txt"),
                view: ConflictView::DeletedOnDisk,
                text: "G1\n".to_string(),
                dirty: false,
                deleted: true,
            },
            "{out:?}"
        );
        assert_eq!(
            offers(&out, s.g1),
            vec![vec![root.join("h.txt").display().to_string()]],
            "{out:?}"
        );
        app.follow_move(s.g1, &root.join("h.txt"))
            .expect("the explicit follow completes the move");
        let _ = super::w26_tests::drain_events(&app);
        assert!(swap_then_file_out_landing(&app, &s).is_empty(), "{out:?}");
    }

    #[test]
    fn w87_a_rename_repeating_the_kernel_cookie_of_the_swap_completes_nothing() {
        let (app, root, project) = fixture(&FOLDER_SWAP);
        let s = swapped_docs(&app, project, &root);
        let events = [
            renamed(&root.join("sub"), &root.join("other")).with_cookie(Some(7)),
            renamed(&root.join("other"), &root.join("sub")).with_cookie(Some(8)),
            renamed(&root.join("sub/g.txt"), &root.join("h.txt")).with_cookie(Some(7)),
        ];
        mv(&root, "sub", "T");
        mv(&root, "other", "sub");
        mv(&root, "T", "other");
        mv(&root, "other/g.txt", "h.txt");
        let out = inject(&app, project, &events);
        assert_eq!(
            state_of(&app, s.g2),
            clean(&root.join("sub/g.txt"), "G2\n"),
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, s.g1).view,
            ConflictView::DeletedOnDisk,
            "{out:?}"
        );
        assert_eq!(
            offers(&out, s.g1),
            vec![vec![root.join("h.txt").display().to_string()]],
            "{out:?}"
        );
    }

    #[test]
    fn w87_identical_files_after_a_swap_keep_the_path_based_carry_and_offer_the_other() {
        let (app, root, project) = fixture(&[
            ("sub/f.txt", "F1\n"),
            ("sub/g.txt", "G\n"),
            ("other/f.txt", "F2\n"),
            ("other/g.txt", "G\n"),
        ]);
        let s = swapped_docs(&app, project, &root);
        let mut events = swap_then_file_out(&root);
        events.push(renamed(&root.join("sub/g.txt"), &root.join("h.txt")));
        let out = inject(&app, project, &events);
        assert_eq!(
            state_of(&app, s.g2),
            clean(&root.join("h.txt"), "G\n"),
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, s.g1).view,
            ConflictView::DeletedOnDisk,
            "{out:?}"
        );
        assert_eq!(
            offers(&out, s.g1),
            vec![vec![
                root.join("h.txt").display().to_string(),
                root.join("sub/g.txt").display().to_string(),
            ]],
            "{out:?}"
        );
        assert_eq!(
            state_of(&app, s.f1),
            clean(&root.join("other/f.txt"), "F1\n"),
            "{out:?}"
        );
    }

    fn file_swap_disk(root: &Path) {
        let (a, b, t) = (root.join("a.txt"), root.join("b.txt"), root.join("t"));
        std::fs::rename(&a, &t).unwrap();
        std::fs::rename(&b, &a).unwrap();
        std::fs::rename(&t, &b).unwrap();
    }

    #[test]
    fn w87_an_unpaired_half_of_a_swap_waits_for_one_more_emission_and_its_other_half_completes_it()
    {
        for dirty in [false, true] {
            let (app, root, project) =
                fixture(&[("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")]);
            let (a, b) = (
                open(&app, project, &root.join("a.txt")),
                open(&app, project, &root.join("b.txt")),
            );
            let a_text = if dirty { "A\nEDIT\n" } else { "A\n" };
            if dirty {
                app.document_edited(a, a_text).expect("type");
            }
            let (pa, pb) = (root.join("a.txt"), root.join("b.txt"));
            file_swap_disk(&root);
            let first = emission(&app, project, &[renamed(&pa, &pb)]);
            assert_eq!(
                state_of(&app, a),
                DocState {
                    path: pa.clone(),
                    view: ConflictView::Clean,
                    text: a_text.to_string(),
                    dirty,
                    deleted: false,
                },
                "dirty={dirty}: the first half waits with the document unobserved: {first:?}"
            );
            assert_eq!(
                state_of(&app, b),
                clean(&pb, "B\n"),
                "dirty={dirty}: {first:?}"
            );
            assert!(batch_in_progress(&app, project), "dirty={dirty}");
            let second = emission(&app, project, &[renamed(&pb, &pa)]);
            assert_eq!(
                state_of(&app, a),
                DocState {
                    path: pb.clone(),
                    view: ConflictView::Clean,
                    text: a_text.to_string(),
                    dirty,
                    deleted: false,
                },
                "dirty={dirty}: a={:?} {second:?}",
                state_of(&app, a)
            );
            assert_eq!(
                state_of(&app, b),
                clean(&pa, "B\n"),
                "dirty={dirty}: b={:?} {second:?}",
                state_of(&app, b)
            );
            assert!(!batch_in_progress(&app, project), "dirty={dirty}");
            let bad = violations(&app, project, &[a, b]);
            assert!(
                bad.is_empty(),
                "dirty={dirty}: {bad:?} a={:?} b={:?}",
                state_of(&app, a),
                state_of(&app, b)
            );
            assert!(
                first
                    .iter()
                    .chain(second.iter())
                    .all(|event| !matches!(event, AppEvent::Conflict { doc, .. } if *doc == a)),
                "dirty={dirty}: no conflict for the waiting document: {first:?} {second:?}"
            );
            let _ = app.close_project(project, DirtyPolicy::Discard);
        }
    }

    #[test]
    fn w87_an_unpaired_half_never_applies_alone_and_is_dropped_after_one_more_emission() {
        let (app, root, project) = fixture(&[("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")]);
        let (a, b) = (
            open(&app, project, &root.join("a.txt")),
            open(&app, project, &root.join("b.txt")),
        );
        let (pa, pb) = (root.join("a.txt"), root.join("b.txt"));
        file_swap_disk(&root);
        let first = emission(&app, project, &[renamed(&pa, &pb)]);
        assert_eq!(state_of(&app, a).path, pa, "{first:?}");
        assert_eq!(state_of(&app, b).path, pb, "{first:?}");
        let second = emission(&app, project, &[modified(&root.join("c.txt"))]);
        assert_eq!(state_of(&app, a).path, pa, "{second:?}");
        assert_eq!(state_of(&app, b).path, pb, "{second:?}");
        assert!(
            !state_of(&app, a).deleted && !state_of(&app, b).deleted,
            "{second:?}"
        );
        assert!(!batch_in_progress(&app, project), "{second:?}");
    }

    #[test]
    fn w87_the_halves_of_a_folder_swap_in_two_emissions_land_each_document_on_its_own_file() {
        let (app, root, project) = fixture(&FOLDER_SWAP);
        let s = swapped_docs(&app, project, &root);
        mv(&root, "sub", "T");
        mv(&root, "other", "sub");
        mv(&root, "T", "other");
        let first = emission(
            &app,
            project,
            &[renamed(&root.join("sub"), &root.join("other"))],
        );
        assert_eq!(
            state_of(&app, s.f1),
            clean(&root.join("sub/f.txt"), "F1\n"),
            "{first:?}"
        );
        assert_eq!(
            state_of(&app, s.g1),
            clean(&root.join("sub/g.txt"), "G1\n"),
            "{first:?}"
        );
        let second = emission(
            &app,
            project,
            &[renamed(&root.join("other"), &root.join("sub"))],
        );
        let bad = landed(
            &app,
            &[
                (&s.f1, &root.join("other/f.txt"), "F1\n"),
                (&s.g1, &root.join("other/g.txt"), "G1\n"),
                (&s.f2, &root.join("sub/f.txt"), "F2\n"),
                (&s.g2, &root.join("sub/g.txt"), "G2\n"),
            ],
        );
        assert!(bad.is_empty(), "{bad:?} {second:?}");
        assert!(
            violations(&app, project, &[s.f1, s.g1, s.f2, s.g2]).is_empty(),
            "{second:?}"
        );
        assert!(!batch_in_progress(&app, project), "{second:?}");
    }

    #[test]
    fn w87_an_inner_file_swap_split_over_two_emissions_before_a_folder_swap_lands_each_document_on_its_own_file()
     {
        let (app, root, project) = fixture(&FOLDER_SWAP);
        let s = swapped_docs(&app, project, &root);
        std::fs::rename(root.join("sub/f.txt"), root.join("sub/t.txt")).unwrap();
        std::fs::rename(root.join("sub/g.txt"), root.join("sub/f.txt")).unwrap();
        std::fs::rename(root.join("sub/t.txt"), root.join("sub/g.txt")).unwrap();
        mv(&root, "sub", "T");
        mv(&root, "other", "sub");
        mv(&root, "T", "other");
        let first = emission(
            &app,
            project,
            &[renamed(&root.join("sub/f.txt"), &root.join("sub/g.txt"))],
        );
        assert_eq!(
            state_of(&app, s.f1),
            clean(&root.join("sub/f.txt"), "F1\n"),
            "{first:?}"
        );
        let second = emission(
            &app,
            project,
            &[
                renamed(&root.join("sub/g.txt"), &root.join("sub/f.txt")),
                renamed(&root.join("sub"), &root.join("other")),
                renamed(&root.join("other"), &root.join("sub")),
            ],
        );
        let bad = landed(
            &app,
            &[
                (&s.f1, &root.join("other/g.txt"), "F1\n"),
                (&s.g1, &root.join("other/f.txt"), "G1\n"),
                (&s.f2, &root.join("sub/f.txt"), "F2\n"),
                (&s.g2, &root.join("sub/g.txt"), "G2\n"),
            ],
        );
        assert!(bad.is_empty(), "{bad:?} {second:?}");
        assert!(
            violations(&app, project, &[s.f1, s.g1, s.f2, s.g2]).is_empty(),
            "{second:?}"
        );
    }

    #[test]
    fn w87_a_folder_swap_whose_second_half_is_the_next_emission_completes_after_the_inner_swap() {
        let (app, root, project) = fixture(&FOLDER_SWAP);
        let s = swapped_docs(&app, project, &root);
        std::fs::rename(root.join("sub/f.txt"), root.join("sub/t.txt")).unwrap();
        std::fs::rename(root.join("sub/g.txt"), root.join("sub/f.txt")).unwrap();
        std::fs::rename(root.join("sub/t.txt"), root.join("sub/g.txt")).unwrap();
        mv(&root, "sub", "T");
        mv(&root, "other", "sub");
        mv(&root, "T", "other");
        mv(&root, "other/g.txt", "h.txt");
        let first = emission(
            &app,
            project,
            &[
                renamed(&root.join("sub/f.txt"), &root.join("sub/g.txt")),
                renamed(&root.join("sub/g.txt"), &root.join("sub/f.txt")),
                removed(&root.join("T")),
                renamed(&root.join("sub"), &root.join("other")),
            ],
        );
        assert_eq!(
            state_of(&app, s.f1),
            clean(&root.join("sub/g.txt"), "F1\n"),
            "{first:?}"
        );
        let second = emission(
            &app,
            project,
            &[
                renamed(&root.join("other"), &root.join("sub")),
                removed(&root.join("T")),
                renamed(&root.join("T/g.txt"), &root.join("h.txt")),
            ],
        );
        let bad = landed(
            &app,
            &[
                (&s.f1, &root.join("h.txt"), "F1\n"),
                (&s.g1, &root.join("other/f.txt"), "G1\n"),
                (&s.f2, &root.join("sub/f.txt"), "F2\n"),
                (&s.g2, &root.join("sub/g.txt"), "G2\n"),
            ],
        );
        assert!(bad.is_empty(), "{bad:?} {second:?}");
        assert!(
            violations(&app, project, &[s.f1, s.g1, s.f2, s.g2]).is_empty(),
            "{second:?}"
        );
    }
}

#[cfg(test)]
mod audit_v3_tests {
    use super::*;
    use crate::ConflictResolution;

    #[test]
    fn h1_rescan_needed_rechecks_open_documents_and_surfaces_an_unseen_write() {
        let (app, root, project) = super::w26_tests::w26_fixture();
        let path = root.join("doc.txt");
        std::fs::write(&path, "v1").unwrap();
        let doc = app.open_document(project, &path).unwrap();
        app.document_edited(doc, "mine").unwrap();
        let clean_path = root.join("clean.txt");
        std::fs::write(&clean_path, "c1").unwrap();
        let clean = app.open_document(project, &clean_path).unwrap();
        app.state
            .lock()
            .projects
            .get_mut(&project)
            .unwrap()
            .watcher
            .take();
        std::fs::write(&path, "v2-external").unwrap();
        std::fs::write(&clean_path, "c2").unwrap();
        let mut state = app.state.lock();
        let mut out = Vec::new();
        recheck_open_docs(&mut state, project, &mut out);
        let entry = state.docs.get(&doc).unwrap();
        assert_eq!(entry.file_state.conflict(), ConflictView::ChangedOnDisk);
        assert_eq!(entry.doc.text(), "mine");
        assert!(out
            .iter()
            .any(|e| matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::ChangedOnDisk } if *d == doc)));
        let entry = state.docs.get(&clean).unwrap();
        assert_eq!(
            entry.doc.text(),
            "c2",
            "the clean document was not reloaded"
        );
        assert!(
            out.iter()
                .any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == clean))
        );
        drop(state);
        let refused = app.save_document(doc).unwrap_err();
        assert_eq!(refused.code, ScodeError::conflict("").code);
        app.resolve_conflict(doc, ConflictResolution::KeepMine)
            .unwrap();
        app.save_document(doc).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
    }
}
