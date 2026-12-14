//! `IgnoreIndex`: fallback engine on the `ignore` parallel walker with
//! an in-crate subsequence scorer (see `scorer`), a small in-memory
//! frecency map, and a polling watcher (no OS watcher dependency is
//! allowed for this crate; polling is the documented fallback cost).

use crate::{
    EngineId, FileIndex, IndexEvent, IndexEventKind, IndexStats, MatchSource, PathMatch,
    WatchHandle, current_rss_bytes, scorer, sort_matches, watch_channel,
};
use ignore::{DirEntry, WalkBuilder, WalkState};
use parking_lot::{Mutex, RwLock};
use scode_proto::ScodeResult;
use std::cmp::Ordering as CmpOrdering;
use std::collections::{BTreeMap, BinaryHeap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, UNIX_EPOCH};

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

const SKIP_DIR_NAMES: [&str; 6] = [".git", ".hg", ".svn", "node_modules", "target", ".nsh"];

fn walker_builder(root: &Path) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .follow_links(false)
        .threads(0)
        .hidden(true)
        .git_ignore(true)
        .require_git(false)
        .git_global(true)
        .git_exclude(true)
        .ignore(true)
        .parents(true);
    builder
}

fn is_skipped_dir(rel: &Path) -> bool {
    rel.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| SKIP_DIR_NAMES.contains(&s))
    })
}

fn modified_secs(entry: &DirEntry) -> u64 {
    entry
        .metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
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
            files_added: AtomicUsize::new(0),
            complete: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            capped: AtomicBool::new(false),
            cap: cap.max(1),
            root: canonical.clone(),
        });
        let thread_shared = Arc::clone(&shared);
        let handle = std::thread::spawn(move || {
            let walker = walker_builder(&thread_shared.root).build_parallel();
            let mut builder = CollectorBuilder {
                shared: Arc::clone(&thread_shared),
            };
            walker.visit(&mut builder);
            thread_shared.complete.store(true, Ordering::Release);
        });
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
        let (raw_tx, handle, alive) = watch_channel();
        let root = self.root.clone();
        // Baseline snapshot synchronously at subscribe time so a write
        // racing thread spawn cannot be absorbed into the baseline.
        let mut prev = snapshot_map(&root);
        std::thread::spawn(move || {
            while alive.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(50));
                if !alive.load(Ordering::Acquire) {
                    break;
                }
                let next = snapshot_map(&root);
                let events = diff_snapshots(&root, &prev, &next);
                prev = next;
                let mut disconnected = false;
                for ev in events {
                    if raw_tx.send(ev).is_err() {
                        disconnected = true;
                        break;
                    }
                }
                if disconnected {
                    break;
                }
            }
        });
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
        let inner = self.shared.inner.read();
        let files = inner.entries.iter().filter(|e| !e.is_dir).count();
        let dirs = inner.entries.iter().filter(|e| e.is_dir).count();
        let bytes: u64 = inner.entries.iter().map(|e| e.bytes).sum();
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Meta {
    bytes: u64,
    modified: u64,
    is_dir: bool,
}

fn snapshot_map(root: &Path) -> BTreeMap<PathBuf, Meta> {
    let mut out = BTreeMap::new();
    let walker = walker_builder(root).build();
    for entry in walker {
        let Ok(entry) = entry else {
            continue;
        };
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir && is_skipped_dir(rel) {
            continue;
        }
        // Files under skipped dirs from a previous snapshot are dropped
        // by virtue of the directory entry being skipped here; nested
        // entries are still visited by the sequential walker, so also
        // skip any rel under a skipped component.
        if is_skipped_dir(rel) {
            continue;
        }
        out.insert(
            rel.to_path_buf(),
            Meta {
                bytes: if is_dir {
                    0
                } else {
                    entry.metadata().map(|m| m.len()).unwrap_or(0)
                },
                modified: if is_dir { 0 } else { modified_secs(&entry) },
                is_dir,
            },
        );
    }
    out
}

fn diff_snapshots(
    root: &Path,
    prev: &BTreeMap<PathBuf, Meta>,
    next: &BTreeMap<PathBuf, Meta>,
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
        let mut prev = BTreeMap::new();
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
        let mut next = BTreeMap::new();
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
}
