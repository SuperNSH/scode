//! `IgnoreIndex`: fallback engine on the `ignore` parallel walker with
//! an in-crate subsequence scorer (see `scorer`), a small in-memory
//! frecency map, and a notify OS watcher (W8 H4: the same root-pinned
//! `notify`/`notify-debouncer-full` pair `scode-workspace` uses; the
//! previous polling snapshot cost 904 ms per subscribe and ~114 % of a
//! core idling on 100k files).

use crate::{
    EngineId, FileIndex, IndexEvent, IndexEventKind, IndexStats, MatchSource, PathMatch,
    RawWatchItem, WatchHandle, current_rss_bytes, err, scorer, sort_matches, watch_channel,
};
use ignore::{DirEntry, WalkBuilder, WalkState};
use notify::event::{ModifyKind, RenameMode};
use notify::{EventKind, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};
use parking_lot::{Mutex, RwLock};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use std::cmp::Ordering as CmpOrdering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    mpsc,
};
use std::time::Duration;

/// One indexed entry. The relative path is a single boxed allocation
/// (no per-entry `String` copies beyond the path itself).
#[derive(Debug, Clone)]
struct Entry {
    rel: Box<Path>,
    is_dir: bool,
    bytes: u64,
}

/// Top-k candidate kept by reference (no per-candidate allocation).
/// Ordering is reversed so the heap's maximum is the worst kept entry.
struct Candidate<'a> {
    score: f32,
    frecency: u32,
    rel: &'a Path,
}

fn best_cmp(a: &Candidate<'_>, b: &Candidate<'_>) -> CmpOrdering {
    b.score
        .total_cmp(&a.score)
        .then_with(|| b.frecency.cmp(&a.frecency))
        .then_with(|| a.rel.cmp(b.rel))
}

impl PartialEq for Candidate<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.score.total_cmp(&other.score) == CmpOrdering::Equal
            && self.frecency == other.frecency
            && self.rel == other.rel
    }
}
impl Eq for Candidate<'_> {}
impl PartialOrd for Candidate<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}
impl Ord for Candidate<'_> {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        best_cmp(other, self)
    }
}

#[derive(Default)]
struct Inner {
    entries: Vec<Entry>,
    frecency: HashMap<PathBuf, u32>,
    warnings: Vec<String>,
}

struct Shared {
    inner: RwLock<Inner>,
    /// O(1) stats counters maintained at flush time (W9 LOW-7:
    /// `stats()` previously recount+resummed every entry per call).
    stat_files: AtomicUsize,
    stat_dirs: AtomicUsize,
    stat_bytes: AtomicU64,
    files_added: AtomicUsize,
    complete: AtomicBool,
    cancelled: AtomicBool,
    capped: AtomicBool,
    cap: usize,
    root: PathBuf,
}

/// File index backed by the `ignore` walker. Same trait semantics as
/// the fff engine; no persistence (`reset_persistent` only clears
/// the in-memory frecency map).
pub struct IgnoreIndex {
    root: PathBuf,
    shared: Arc<Shared>,
    build_handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

pub(crate) const SKIP_DIR_NAMES: [&str; 6] =
    [".git", ".hg", ".svn", "node_modules", "target", ".nsh"];

/// Bound on entries examined when scanning one just-created
/// directory for missed immediate creations (W14 MEDIUM-1);
/// exceeding it emits a Rescan instead of scanning unboundedly.
const MAX_CREATED_DIR_SCAN: usize = 1000;

pub(crate) fn walker_builder(root: &Path) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    // M2: dotfiles/dot-dirs are indexed (they are ordinary workspace
    // files: .github/, .cargo/, .gitignore, ...); only the explicit
    // SKIP_DIR_NAMES are pruned, so `.git` contents never leak in.
    builder
        .follow_links(false)
        .threads(0)
        .hidden(false)
        .git_ignore(true)
        .require_git(false)
        .git_global(true)
        .git_exclude(true)
        .ignore(true)
        .parents(true);
    builder
}

pub(crate) fn is_skipped_dir(rel: &Path) -> bool {
    rel.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| SKIP_DIR_NAMES.contains(&s))
    })
}

struct Collector {
    shared: Arc<Shared>,
    local: Vec<Entry>,
}

impl Collector {
    fn flush(&mut self) {
        if self.local.is_empty() {
            return;
        }
        let taken = std::mem::take(&mut self.local);
        // Maintain the O(1) stats counters for this batch
        // (saturating byte total, mirroring the old stats fold).
        let mut files = 0usize;
        let mut dirs = 0usize;
        let mut bytes = 0u64;
        for entry in &taken {
            bytes = bytes.saturating_add(entry.bytes);
            if entry.is_dir {
                dirs += 1;
            } else {
                files += 1;
            }
        }
        self.shared.stat_files.fetch_add(files, Ordering::Relaxed);
        self.shared.stat_dirs.fetch_add(dirs, Ordering::Relaxed);
        let _ = self
            .shared
            .stat_bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_add(bytes))
            });
        self.shared.inner.write().entries.extend(taken);
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        // Per-thread buffers must flush on drop or the tail (<512
        // entries per thread) would be lost when the walk ends.
        self.flush();
    }
}

impl ignore::ParallelVisitor for Collector {
    fn visit(&mut self, entry: Result<DirEntry, ignore::Error>) -> WalkState {
        if self.shared.cancelled.load(Ordering::Acquire) {
            return WalkState::Quit;
        }
        let Ok(entry) = entry else {
            return WalkState::Continue;
        };
        let Ok(rel) = entry.path().strip_prefix(&self.shared.root) else {
            return WalkState::Continue;
        };
        if rel.as_os_str().is_empty() {
            return WalkState::Continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir && is_skipped_dir(rel) {
            return WalkState::Skip;
        }
        if !is_dir {
            // files_added counts every accepted file (local + flushed).
            let so_far = self.shared.files_added.load(Ordering::Relaxed);
            if so_far >= self.shared.cap {
                self.flush();
                self.shared.capped.store(true, Ordering::Release);
                return WalkState::Quit;
            }
            self.shared.files_added.fetch_add(1, Ordering::Relaxed);
        }
        let bytes = if is_dir {
            0
        } else {
            entry.metadata().map(|m| m.len()).unwrap_or(0)
        };
        self.local.push(Entry {
            rel: rel.to_path_buf().into_boxed_path(),
            is_dir,
            bytes,
        });
        if self.local.len() >= 512 {
            self.flush();
        }
        WalkState::Continue
    }
}

struct CollectorBuilder {
    shared: Arc<Shared>,
}

impl<'s> ignore::ParallelVisitorBuilder<'s> for CollectorBuilder {
    fn build(&mut self) -> Box<dyn ignore::ParallelVisitor + 's> {
        Box::new(Collector {
            shared: Arc::clone(&self.shared),
            local: Vec::with_capacity(512),
        })
    }
}

impl IgnoreIndex {
    /// Opens a fallback index on `root` and starts the background walk.
    /// First entries are visible immediately (incremental, cancellable).
    pub fn open(root: &Path) -> ScodeResult<Self> {
        Self::open_inner(root, crate::MAX_ENTRIES, Vec::new())
    }

    pub(crate) fn open_with_warning(root: &Path, warning: String) -> ScodeResult<Self> {
        Self::open_inner(root, crate::MAX_ENTRIES, vec![warning])
    }

    /// Opens a fallback index with a custom entry cap and extra warnings.
    pub fn open_with_cap(root: &Path, cap: usize, warnings: Vec<String>) -> ScodeResult<Self> {
        Self::open_inner(root, cap, warnings)
    }

    fn open_inner(root: &Path, cap: usize, warnings: Vec<String>) -> ScodeResult<Self> {
        let canonical = root.canonicalize()?;
        let shared = Arc::new(Shared {
            inner: RwLock::new(Inner {
                entries: Vec::new(),
                frecency: HashMap::new(),
                warnings,
            }),
            stat_files: AtomicUsize::new(0),
            stat_dirs: AtomicUsize::new(0),
            stat_bytes: AtomicU64::new(0),
            files_added: AtomicUsize::new(0),
            complete: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            capped: AtomicBool::new(false),
            cap: cap.max(1),
            root: canonical.clone(),
        });
        let thread_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("scode-idx-ignb".to_string())
            .spawn(move || {
                let walker = walker_builder(&thread_shared.root).build_parallel();
                let mut builder = CollectorBuilder {
                    shared: Arc::clone(&thread_shared),
                };
                walker.visit(&mut builder);
                thread_shared.complete.store(true, Ordering::Release);
            })
            .map_err(|e| {
                err(
                    ErrorCode::Io,
                    format!("spawn ignore build thread for {}: {e}", canonical.display()),
                )
            })?;
        Ok(Self {
            root: canonical,
            shared,
            build_handle: Mutex::new(Some(handle)),
        })
    }

    /// Root being indexed.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl FileIndex for IgnoreIndex {
    fn wait_ready(&self, timeout: Duration) -> ScodeResult<IndexStats> {
        let deadline = std::time::Instant::now() + timeout;
        while !self.shared.complete.load(Ordering::Acquire) {
            if std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(self.stats())
    }

    fn search_paths(&self, query: &str, limit: usize) -> ScodeResult<Vec<PathMatch>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let inner = self.shared.inner.read();
        // Top-k by (score desc, frecency desc, path asc) with no
        // per-candidate path allocation: a query like "mod" can match
        // most of a 100k tree, and allocating 100k PathBufs (then
        // sorting) dominated the measured p95.
        let mut heap: BinaryHeap<Candidate<'_>> = BinaryHeap::new();
        for entry in &inner.entries {
            if entry.is_dir {
                continue;
            }
            let rel_bytes = entry.rel.as_os_str().as_encoded_bytes();
            let Some(mut score) = scorer::score_query(rel_bytes, query) else {
                continue;
            };
            let frecency = inner.frecency.get(entry.rel.as_ref()).copied().unwrap_or(0);
            score += (frecency.min(100) as f32) * 0.25;
            if score <= 0.0 {
                continue;
            }
            let cand = Candidate {
                score,
                frecency,
                rel: entry.rel.as_ref(),
            };
            if heap.len() < limit {
                heap.push(cand);
            } else if let Some(worst) = heap.peek()
                && best_cmp(&cand, worst) == CmpOrdering::Less
            {
                heap.pop();
                heap.push(cand);
            }
        }
        let mut kept: Vec<Candidate<'_>> = heap.into_iter().collect();
        kept.sort_by(best_cmp);
        let out: Vec<PathMatch> = kept
            .into_iter()
            .map(|c| PathMatch {
                path: self.root.join(c.rel),
                score: c.score,
                frecency: c.frecency,
                source: MatchSource::Ignore,
            })
            .collect();
        drop(inner);
        let mut out = out;
        sort_matches(&mut out);
        Ok(out)
    }

    fn watch(&self) -> ScodeResult<WatchHandle> {
        let (raw_tx, mut handle, alive) = watch_channel();
        let root = self.root.clone();
        let (event_tx, event_rx) = mpsc::channel::<DebounceEventResult>();
        let wake_tx = event_tx.clone();
        let mut debouncer: Debouncer<notify::RecommendedWatcher, RecommendedCache> =
            new_debouncer(Duration::from_millis(75), None, event_tx).map_err(|e| {
                ScodeError::new(
                    ErrorCode::Io,
                    format!("watch create debouncer for {}: {e}", root.display()),
                )
            })?;
        debouncer
            .watch(&root, RecursiveMode::Recursive)
            .map_err(|e| {
                ScodeError::new(ErrorCode::Io, format!("watch root {}: {e}", root.display()))
                    .with_source(root.display().to_string())
            })?;
        // H4: the OS watcher runs on notify's own thread; our thread only
        // bridges debounced events, so idle cost is one blocking recv (no
        // snapshot loop). Dropping the handle signals `stop_tx`, which
        // drops the debouncer and its inotify watches immediately.
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        handle.set_on_drop(move || {
            let _ = stop_tx.send(());
            // why: notify owns the event channel behind the debouncer, so an empty batch is the only wake that reaches a thread blocked in recv on it.
            let _ = wake_tx.send(Ok(Vec::new()));
        });
        std::thread::Builder::new()
            .name("scode-idx-ignw".to_string())
            .spawn(move || {
                let mut debouncer = debouncer;
                loop {
                    if !alive.load(Ordering::Acquire) {
                        return;
                    }
                    match event_rx.recv() {
                        Ok(Ok(debounced)) => {
                            let mut events: Vec<IndexEvent> = translate(&debounced)
                                .into_iter()
                                .filter(|ev| !is_skipped_event(&root, ev))
                                .collect();
                            // W14 MEDIUM-1: files created inside a
                            // just-created directory before the
                            // backend registered a watch on it are
                            // lost. Register first, then scan
                            // (bounded) and synthesize Created for
                            // entries the batch does not mention;
                            // an over-bound scan emits Rescan.
                            let created_dirs: Vec<PathBuf> = events
                                .iter()
                                .filter(|e| e.kind == IndexEventKind::Created)
                                .map(|e| e.path.clone())
                                .filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()))
                                .collect();
                            let mut scan_truncated = false;
                            if !created_dirs.is_empty() {
                                let mut present: HashSet<PathBuf> = events
                                    .iter()
                                    .flat_map(|e| {
                                        e.old_path
                                            .iter()
                                            .chain(std::iter::once(&e.path))
                                            .cloned()
                                            .collect::<Vec<_>>()
                                    })
                                    .collect();
                                let mut synthesized: Vec<IndexEvent> = Vec::new();
                                for dir in &created_dirs {
                                    let _ = debouncer.watch(dir, RecursiveMode::NonRecursive);
                                    let (mut found, truncated) =
                                        scan_created_dir(&root, dir, &present);
                                    scan_truncated |= truncated;
                                    for ev in &found {
                                        present.insert(ev.path.clone());
                                    }
                                    synthesized.append(&mut found);
                                }
                                for ev in &synthesized {
                                    if std::fs::symlink_metadata(&ev.path).is_ok_and(|m| m.is_dir())
                                    {
                                        let _ =
                                            debouncer.watch(&ev.path, RecursiveMode::NonRecursive);
                                    }
                                }
                                events.extend(synthesized);
                            }
                            for ev in events {
                                if raw_tx.send(RawWatchItem::Event(ev)).is_err() {
                                    return;
                                }
                            }
                            if scan_truncated {
                                let rescan = IndexEvent {
                                    kind: IndexEventKind::Rescan,
                                    path: root.clone(),
                                    old_path: None,
                                };
                                if raw_tx.send(RawWatchItem::Event(rescan)).is_err() {
                                    return;
                                }
                            }
                        }
                        Ok(Err(_errors)) => {
                            let rescan = IndexEvent {
                                kind: IndexEventKind::Rescan,
                                path: root.clone(),
                                old_path: None,
                            };
                            if raw_tx.send(RawWatchItem::Event(rescan)).is_err() {
                                return;
                            }
                        }
                        Err(_) => return,
                    }
                    if matches!(
                        stop_rx.try_recv(),
                        Ok(()) | Err(mpsc::TryRecvError::Disconnected)
                    ) {
                        return;
                    }
                }
            })
            .expect("spawn ignore watch thread");
        Ok(handle)
    }

    fn record_open(&self, path: &Path) {
        let key = path
            .strip_prefix(&self.root)
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| path.to_path_buf());
        let mut inner = self.shared.inner.write();
        let entry = inner.frecency.entry(key).or_insert(0);
        *entry = entry.saturating_add(1);
    }

    fn stats(&self) -> IndexStats {
        // W9 LOW-7: O(1) counters maintained at flush time;
        // the byte total saturates (L4) in Collector::flush.
        let files = self.shared.stat_files.load(Ordering::Relaxed);
        let dirs = self.shared.stat_dirs.load(Ordering::Relaxed);
        let bytes = self.shared.stat_bytes.load(Ordering::Relaxed);
        IndexStats {
            files,
            dirs,
            bytes,
            complete: self.shared.complete.load(Ordering::Acquire),
            capped: self.shared.capped.load(Ordering::Acquire),
            engine: EngineId::Ignore,
            rss_bytes: current_rss_bytes(),
        }
    }

    fn reset_persistent(&self) -> ScodeResult<()> {
        // No on-disk state in the fallback; frecency is the only store.
        self.shared.inner.write().frecency.clear();
        Ok(())
    }

    fn close(self) -> ScodeResult<()> {
        self.shared.cancelled.store(true, Ordering::Release);
        if let Some(handle) = self.build_handle.lock().take() {
            let _ = handle.join();
        }
        Ok(())
    }

    fn warnings(&self) -> Vec<String> {
        self.shared.inner.read().warnings.clone()
    }
}

impl Drop for IgnoreIndex {
    /// M3: dropping the index equals closing it — the background
    /// walk observes `cancelled` at its next entry and quits (no
    /// join, so Drop never blocks on a large tree).
    fn drop(&mut self) {
        self.shared.cancelled.store(true, Ordering::Release);
    }
}

/// Bounded recursive listing of a just-created directory
/// (W14 MEDIUM-1): returns Created events for every entry not
/// already in `present`, plus whether the bound was exceeded
/// (caller then emits Rescan). Skipped dirs are neither
/// reported nor descended; symlinked dirs are reported but
/// not descended.
pub(crate) fn scan_created_dir(
    root: &Path,
    dir: &Path,
    present: &HashSet<PathBuf>,
) -> (Vec<IndexEvent>, bool) {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
    let mut visited = 0usize;
    let mut truncated = false;
    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            visited += 1;
            if visited > MAX_CREATED_DIR_SCAN {
                truncated = true;
                break;
            }
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap_or(&path);
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            if is_dir && is_skipped_dir(rel) {
                continue;
            }
            if is_dir {
                stack.push(path.clone());
            }
            if !present.contains(&path) {
                found.push(path);
            }
        }
        if truncated {
            break;
        }
    }
    found.sort();
    found.dedup();
    (
        found
            .into_iter()
            .map(|path| IndexEvent {
                kind: IndexEventKind::Created,
                path,
                old_path: None,
            })
            .collect(),
        truncated,
    )
}

/// Translates debounced notify events into index events (same mapping
/// as the workspace watcher, so both crates agree on rename stitching).
pub(crate) fn translate(events: &[notify_debouncer_full::DebouncedEvent]) -> Vec<IndexEvent> {
    let mut out = Vec::new();
    for debounced in events {
        let event = &debounced.event;
        match &event.kind {
            EventKind::Create(_) => {
                for path in &event.paths {
                    out.push(IndexEvent {
                        kind: IndexEventKind::Created,
                        path: path.clone(),
                        old_path: None,
                    });
                }
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
                if event.paths.len() >= 2 {
                    out.push(IndexEvent {
                        kind: IndexEventKind::Renamed,
                        path: event.paths[1].clone(),
                        old_path: Some(event.paths[0].clone()),
                    });
                } else if let Some(path) = event.paths.first() {
                    out.push(IndexEvent {
                        kind: IndexEventKind::Modified,
                        path: path.clone(),
                        old_path: None,
                    });
                }
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                for path in &event.paths {
                    out.push(IndexEvent {
                        kind: IndexEventKind::Removed,
                        path: path.clone(),
                        old_path: None,
                    });
                }
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
                for path in &event.paths {
                    out.push(IndexEvent {
                        kind: IndexEventKind::Created,
                        path: path.clone(),
                        old_path: None,
                    });
                }
            }
            EventKind::Modify(_) | EventKind::Any => {
                for path in &event.paths {
                    out.push(IndexEvent {
                        kind: IndexEventKind::Modified,
                        path: path.clone(),
                        old_path: None,
                    });
                }
            }
            EventKind::Remove(_) => {
                for path in &event.paths {
                    out.push(IndexEvent {
                        kind: IndexEventKind::Removed,
                        path: path.clone(),
                        old_path: None,
                    });
                }
            }
            EventKind::Access(_) | EventKind::Other => {}
        }
    }
    out
}

/// True when the event (or its rename source) sits under a skipped dir.
pub(crate) fn is_skipped_event(root: &Path, event: &IndexEvent) -> bool {
    let skipped = |path: &Path| {
        path.strip_prefix(root)
            .ok()
            .is_some_and(|rel| !rel.as_os_str().is_empty() && is_skipped_dir(rel))
    };
    skipped(&event.path) || event.old_path.as_deref().is_some_and(skipped)
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Meta {
    bytes: u64,
    modified: u64,
    is_dir: bool,
}

#[cfg(test)]
fn diff_snapshots(
    root: &Path,
    prev: &std::collections::BTreeMap<PathBuf, Meta>,
    next: &std::collections::BTreeMap<PathBuf, Meta>,
) -> Vec<IndexEvent> {
    let mut events = Vec::new();
    let mut removed_files: Vec<(&PathBuf, &Meta)> = Vec::new();
    let mut added_files: Vec<(&PathBuf, &Meta)> = Vec::new();
    for (rel, meta) in prev {
        match next.get(rel) {
            None => {
                if meta.is_dir {
                    events.push(IndexEvent {
                        kind: IndexEventKind::Removed,
                        path: root.join(rel),
                        old_path: None,
                    });
                } else {
                    removed_files.push((rel, meta));
                }
            }
            Some(now) if *now != *meta => events.push(IndexEvent {
                kind: IndexEventKind::Modified,
                path: root.join(rel),
                old_path: None,
            }),
            _ => {}
        }
    }
    for (rel, meta) in next {
        if !prev.contains_key(rel) {
            if meta.is_dir {
                events.push(IndexEvent {
                    kind: IndexEventKind::Created,
                    path: root.join(rel),
                    old_path: None,
                });
            } else {
                added_files.push((rel, meta));
            }
        }
    }
    // Pair unique (bytes, modified) moves into Renamed.
    let mut paired_added: Vec<bool> = vec![false; added_files.len()];
    let mut paired_removed: Vec<bool> = vec![false; removed_files.len()];
    for (ri, (r_rel, r_meta)) in removed_files.iter().enumerate() {
        let matches: Vec<usize> = added_files
            .iter()
            .enumerate()
            .filter(|(_, (_, m))| m.bytes == r_meta.bytes && m.modified == r_meta.modified)
            .map(|(i, _)| i)
            .collect();
        let removed_matches = removed_files
            .iter()
            .filter(|(_, m)| m.bytes == r_meta.bytes && m.modified == r_meta.modified)
            .count();
        if matches.len() == 1 && removed_matches == 1 {
            let ai = matches[0];
            paired_added[ai] = true;
            paired_removed[ri] = true;
            events.push(IndexEvent {
                kind: IndexEventKind::Renamed,
                path: root.join(added_files[ai].0),
                old_path: Some(root.join(*r_rel)),
            });
        }
    }
    for (i, (rel, _)) in removed_files.iter().enumerate() {
        if !paired_removed[i] {
            events.push(IndexEvent {
                kind: IndexEventKind::Removed,
                path: root.join(*rel),
                old_path: None,
            });
        }
    }
    for (i, (rel, _)) in added_files.iter().enumerate() {
        if !paired_added[i] {
            events.push(IndexEvent {
                kind: IndexEventKind::Created,
                path: root.join(*rel),
                old_path: None,
            });
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_created_modified_removed_and_renamed() {
        let root = Path::new("/r");
        let mut prev = std::collections::BTreeMap::new();
        prev.insert(
            PathBuf::from("keep.rs"),
            Meta {
                bytes: 1,
                modified: 10,
                is_dir: false,
            },
        );
        prev.insert(
            PathBuf::from("gone.rs"),
            Meta {
                bytes: 2,
                modified: 11,
                is_dir: false,
            },
        );
        prev.insert(
            PathBuf::from("old.rs"),
            Meta {
                bytes: 3,
                modified: 12,
                is_dir: false,
            },
        );
        let mut next = std::collections::BTreeMap::new();
        next.insert(
            PathBuf::from("keep.rs"),
            Meta {
                bytes: 9,
                modified: 20,
                is_dir: false,
            },
        );
        next.insert(
            PathBuf::from("new.rs"),
            Meta {
                bytes: 3,
                modified: 12,
                is_dir: false,
            },
        );
        next.insert(
            PathBuf::from("fresh.rs"),
            Meta {
                bytes: 4,
                modified: 13,
                is_dir: false,
            },
        );
        let events = diff_snapshots(root, &prev, &next);
        let has = |kind: IndexEventKind, p: &str| {
            events
                .iter()
                .any(|e| e.kind == kind && e.path == Path::new("/r").join(p))
        };
        assert!(has(IndexEventKind::Modified, "keep.rs"));
        assert!(has(IndexEventKind::Removed, "gone.rs"));
        assert!(has(IndexEventKind::Created, "fresh.rs"));
        let renamed = events
            .iter()
            .find(|e| e.kind == IndexEventKind::Renamed)
            .unwrap();
        assert_eq!(renamed.path, Path::new("/r/new.rs"));
        assert_eq!(renamed.old_path, Some(PathBuf::from("/r/old.rs")));
    }

    #[test]
    fn skipped_dirs_are_pruned() {
        assert!(is_skipped_dir(Path::new("target/debug")));
        assert!(is_skipped_dir(Path::new(".git")));
        assert!(!is_skipped_dir(Path::new("src/targets")));
    }

    fn tmp_root(label: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let base = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let root = base.join("cache/w8-ws-index-tests").join(format!(
            "{label}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.rs"), "x").unwrap();
        root
    }

    #[test]
    fn drop_cancels_background_build() {
        // M3: dropping the index cancels the build thread (no close()).
        let root = tmp_root("ignore-drop");
        let index = IgnoreIndex::open(&root).unwrap();
        let shared = Arc::clone(&index.shared);
        drop(index);
        assert!(
            shared.cancelled.load(Ordering::Acquire),
            "drop did not cancel build"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stats_bytes_saturate_instead_of_overflow() {
        // L4: stats byte totals saturate at u64::MAX.
        let root = tmp_root("ignore-stats");
        let index = IgnoreIndex::open(&root).unwrap();
        {
            // W9 LOW-7: stats counters are maintained at flush
            // time, so drive the saturating flush path directly.
            let mut collector = Collector {
                shared: Arc::clone(&index.shared),
                local: vec![
                    Entry {
                        rel: PathBuf::from("big.rs").into_boxed_path(),
                        is_dir: false,
                        bytes: u64::MAX,
                    },
                    Entry {
                        rel: PathBuf::from("b.rs").into_boxed_path(),
                        is_dir: false,
                        bytes: 1,
                    },
                ],
            };
            collector.flush();
        }
        assert_eq!(index.stats().bytes, u64::MAX);
        index.close().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }
}
