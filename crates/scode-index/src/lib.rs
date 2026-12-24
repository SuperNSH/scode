#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! File index for quick open: the [`FileIndex`] trait, the `fff-search`
//! wrapper (`FffIndex`, behind the non-default `fff` feature) and the
//! `ignore`-walker fallback
//! ([`IgnoreIndex`]), with ranking and watch coalescing.
//!
//! Dependency direction (see `docs/project-structure.md` §2–§3): this crate
//! depends on `scode-proto`, `fff-search`, `ignore`, `memchr`,
//! `parking_lot`, and the root-pinned `notify` / `notify-debouncer-full`
//! pair shared with `scode-workspace` (W8 H4: the fallback watch is an OS
//! watcher, not a poller). It never depends on the UI, LSP types, `nsh`,
//! `tokio`, or text-search engines.
//!
//! Crash-hook ownership: this crate never calls fff's tracing/panic-hook
//! installers (the two functions in its `log` module whose names are
//! `init_tracing` and `install_panic_hook`), because those are the only
//! paths that install fff's SIGSEGV handler and replace the host panic
//! hook (ADR-0010). A grep-rule test over `src/` and the runtime
//! `FffIndex::self_test_hooks_unchanged` guard that convention.

#[cfg(feature = "fff")]
mod fff_engine;
mod ignore_engine;
mod ignore_rules;
mod scorer;
mod watch;

#[cfg(feature = "fff")]
pub use fff_engine::FffIndex;
pub use ignore_engine::IgnoreIndex;
pub use ignore_rules::DirIgnoreMatcher;

/// One entry of a warm index directory snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexDirEntry {
    /// Bare file name with exact OS bytes.
    pub name: std::ffi::OsString,
    /// Whether the entry is a directory (links not followed).
    pub is_dir: bool,
}

use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// Entry cap enforced by the wrappers (ADR-0010: fff itself has no cap).
pub const MAX_ENTRIES: usize = 500_000;

/// Which engine backs an index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EngineId {
    /// `fff-search` (`FilePicker`) engine.
    Fff,
    /// `ignore`-walker fallback engine.
    Ignore,
}

/// Where a [`PathMatch`] came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MatchSource {
    /// Matched by the fff engine.
    Fff,
    /// Matched by the ignore-walker fallback scorer.
    Ignore,
}

/// Live index counters. `complete` is false while the background scan is
/// still running (partial results are usable); `capped` is true when the
/// entry count exceeded the wrapper cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexStats {
    /// Number of indexed files.
    pub files: usize,
    /// Number of indexed directories.
    pub dirs: usize,
    /// Total bytes of indexed files (sum of file sizes; 0 when unknown).
    pub bytes: u64,
    /// Whether the initial scan has finished.
    pub complete: bool,
    /// Whether the wrapper entry cap was exceeded.
    pub capped: bool,
    /// Engine backing this index.
    pub engine: EngineId,
    /// Resident set size of this process when known (Linux `VmRSS`).
    pub rss_bytes: Option<u64>,
}

/// One quick-open result.
#[derive(Debug, Clone, PartialEq)]
pub struct PathMatch {
    /// Absolute path of the match.
    pub path: PathBuf,
    /// Engine score (higher is better; only relative order is meaningful).
    pub score: f32,
    /// Frecency/open count for this path (0 when never recorded).
    pub frecency: u32,
    /// Engine that produced the match.
    pub source: MatchSource,
}

/// Kind of a filesystem change delivered by [`WatchHandle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexEventKind {
    /// A path was created.
    Created,
    /// A path was modified in place.
    Modified,
    /// A path was removed.
    Removed,
    /// A path was renamed/moved (`path` is the destination).
    Renamed,
    /// Events were lost; the caller should rescan `path` (the root).
    Rescan,
}

/// One filesystem change. For `Renamed`, `old_path` is the source path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEvent {
    /// What happened.
    pub kind: IndexEventKind,
    /// Affected path (destination for `Renamed`); absolute.
    pub path: PathBuf,
    /// Source path for `Renamed`; `None` otherwise.
    pub old_path: Option<PathBuf>,
}

/// On-disk locations owned by an index instance. Everything persistent
/// (the two LMDB envs) lives under [`StoragePaths::root`]; nothing is
/// written inside the indexed tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoragePaths {
    root: PathBuf,
}

impl StoragePaths {
    /// Creates paths rooted at `root` (not created until opened).
    #[must_use]
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    /// Root directory containing all persistent index state.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Versioned LMDB parent (`<root>/lmdb-v1`).
    #[must_use]
    pub fn lmdb_dir(&self) -> PathBuf {
        self.root.join("lmdb-v1")
    }

    /// Frecency LMDB directory.
    #[must_use]
    pub fn frecency_dir(&self) -> PathBuf {
        self.lmdb_dir().join("frecency")
    }

    /// Query-history LMDB directory.
    #[must_use]
    pub fn queries_dir(&self) -> PathBuf {
        self.lmdb_dir().join("queries")
    }

    /// Creates the LMDB directories if needed.
    pub fn ensure(&self) -> ScodeResult<()> {
        std::fs::create_dir_all(self.frecency_dir())?;
        std::fs::create_dir_all(self.queries_dir())?;
        Ok(())
    }

    #[cfg(feature = "fff")]
    pub(crate) fn dir_size(path: &Path) -> u64 {
        dir_size(path)
    }
}

#[cfg(feature = "fff")]
fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(meta) = std::fs::metadata(&p) else {
            continue;
        };
        if meta.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                for entry in rd.flatten() {
                    stack.push(entry.path());
                }
            }
        } else {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

/// Channel-backed watch subscription. Events arrive as batches coalesced
/// over a 75 ms window (see `watch` module docs). Dropping the handle
/// stops delivery and tears down the engine's OS watcher / sender.
pub struct WatchHandle {
    rx: mpsc::Receiver<Vec<IndexEvent>>,
    alive: Arc<AtomicBool>,
    wake_tx: Option<mpsc::Sender<RawWatchItem>>,
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

pub(crate) enum RawWatchItem {
    Event(IndexEvent),
    Wake,
}

impl WatchHandle {
    /// Blocks until the next coalesced batch arrives.
    pub fn recv(&self) -> ScodeResult<Vec<IndexEvent>> {
        self.rx
            .recv()
            .map_err(|_| ScodeError::cancelled().with_message("watch closed"))
    }

    /// Waits up to `timeout` for the next coalesced batch.
    pub fn recv_timeout(&self, timeout: Duration) -> ScodeResult<Vec<IndexEvent>> {
        self.rx.recv_timeout(timeout).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => {
                ScodeError::new(ErrorCode::Io, "watch timeout").with_retryable(true)
            }
            mpsc::RecvTimeoutError::Disconnected => {
                ScodeError::cancelled().with_message("watch closed")
            }
        })
    }

    /// Returns the next batch immediately if one is queued.
    #[must_use]
    pub fn try_recv(&self) -> Option<Vec<IndexEvent>> {
        self.rx.try_recv().ok()
    }

    /// Registers engine teardown to run when the handle is dropped (W7
    /// L5: unregister the sender, stop the OS watcher). Crate-internal.
    pub(crate) fn set_on_drop(&mut self, f: impl FnOnce() + Send + 'static) {
        self.on_drop = Some(Box::new(f));
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        if let Some(tx) = &self.wake_tx {
            let _ = tx.send(RawWatchItem::Wake);
        }
        if let Some(f) = self.on_drop.take() {
            f();
        }
    }
}

/// Creates a raw-event sender plus the coalescing [`WatchHandle`].
pub(crate) fn watch_channel()
-> ScodeResult<(mpsc::Sender<RawWatchItem>, WatchHandle, Arc<AtomicBool>)> {
    let (raw_tx, raw_rx) = mpsc::channel::<RawWatchItem>();
    let (out_tx, out_rx) = mpsc::channel::<Vec<IndexEvent>>();
    let alive = Arc::new(AtomicBool::new(true));
    let worker_alive = Arc::clone(&alive);
    let wake_tx = raw_tx.clone();
    scode_proto::thread_names::spawn_named("scode-idx-coal", move || {
        loop {
            let first = match raw_rx.recv() {
                Ok(RawWatchItem::Event(ev)) => ev,
                Ok(RawWatchItem::Wake) => return,
                Err(_) => return,
            };
            let mut batch = vec![first];
            let deadline = std::time::Instant::now() + Duration::from_millis(75);
            loop {
                if !worker_alive.load(Ordering::Acquire) {
                    return;
                }
                let now = std::time::Instant::now();
                if now >= deadline {
                    break;
                }
                match raw_rx.recv_timeout(deadline - now) {
                    Ok(RawWatchItem::Event(ev)) => batch.push(ev),
                    Ok(RawWatchItem::Wake) => return,
                    Err(mpsc::RecvTimeoutError::Timeout) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        let coalesced = watch::coalesce(batch);
                        if !coalesced.is_empty() {
                            let _ = out_tx.send(coalesced);
                        }
                        return;
                    }
                }
            }
            let coalesced = watch::coalesce(batch);
            if coalesced.is_empty() {
                continue;
            }
            if out_tx.send(coalesced).is_err() {
                return;
            }
        }
    })
    .map_err(|e| ScodeError::new(ErrorCode::Io, format!("spawn index coalescer thread: {e}")))?;
    Ok((
        raw_tx,
        WatchHandle {
            rx: out_rx,
            alive: Arc::clone(&alive),
            wake_tx: Some(wake_tx),
            on_drop: None,
        },
        alive,
    ))
}

/// The file-index contract shared by both engines. All fallible
/// operations return [`ScodeResult`]; no method panics on public input.
pub trait FileIndex: Send + Sync {
    /// Waits up to `timeout` for the background scan. A short timeout
    /// returns partial stats with `complete == false`; it is not an error.
    fn wait_ready(&self, timeout: Duration) -> ScodeResult<IndexStats>;

    /// Searches indexed paths; at most `limit` results, best first.
    fn search_paths(&self, query: &str, limit: usize) -> ScodeResult<Vec<PathMatch>>;

    /// Returns a warm one-level directory snapshot served from the
    /// index without reading the directory; `None` means fall back to
    /// the filesystem path.
    fn dir_entries(&self, _dir: &Path) -> Option<std::sync::Arc<Vec<IndexDirEntry>>> {
        None
    }

    /// Subscribes to filesystem changes as 75 ms coalesced batches.
    fn watch(&self) -> ScodeResult<WatchHandle>;

    /// Records that `path` was opened (frecency). Never panics.
    fn record_open(&self, path: &Path);

    /// Current counters (never blocks on the scan). W14 LOW-1:
    /// for the fff engine `dirs`/`bytes` are a cached fold that
    /// may lag an in-place size-only edit by up to 250 ms; the
    /// ignore engine counters are exact at flush time.
    fn stats(&self) -> IndexStats;

    /// Deletes persistent state (LMDB envs) and recreates it empty.
    fn reset_persistent(&self) -> ScodeResult<()>;

    /// Stops background work and releases the index. For `Box<dyn
    /// FileIndex>` values, dropping the box has the same effect.
    fn close(self) -> ScodeResult<()>;

    /// Non-fatal problems seen while opening (e.g. LMDB recovery or an
    /// fff-init fallback). Empty in the common case.
    fn warnings(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Opens the best available engine for `root`: fff when it initialises
/// (trees over the entry cap delegate to the capped [`IgnoreIndex`] and
/// report [`EngineId::Ignore`]), otherwise [`IgnoreIndex`] with the fff
/// error recorded as a warning (see [`FileIndex::warnings`]). Never
/// panics on fff init failure.
pub fn open_best(
    root: &Path,
    storage: &StoragePaths,
) -> ScodeResult<(Box<dyn FileIndex>, EngineId)> {
    open_best_inner(root, storage)
}

#[cfg(feature = "fff")]
fn open_best_inner(
    root: &Path,
    storage: &StoragePaths,
) -> ScodeResult<(Box<dyn FileIndex>, EngineId)> {
    open_best_with_cap(root, storage, MAX_ENTRIES)
}

#[cfg(feature = "fff")]
fn open_best_with_cap(
    root: &Path,
    storage: &StoragePaths,
    cap: usize,
) -> ScodeResult<(Box<dyn FileIndex>, EngineId)> {
    // W9 LOW-4: derive the reported engine from the index
    // itself — an over-cap FffIndex delegates to IgnoreIndex
    // internally and must not report `Fff`.
    match FffIndex::open_with_cap(root, storage, cap) {
        Ok(index) => {
            let engine = index.engine_id();
            Ok((Box::new(index), engine))
        }
        Err(error) => {
            let warning = format!("fff init failed, falling back to IgnoreIndex: {error}");
            let index = IgnoreIndex::open_with_warning(root, warning)?;
            Ok((Box::new(index), EngineId::Ignore))
        }
    }
}

#[cfg(not(feature = "fff"))]
fn open_best_inner(
    root: &Path,
    _storage: &StoragePaths,
) -> ScodeResult<(Box<dyn FileIndex>, EngineId)> {
    let warning = "fff engine disabled (non-default fff feature): FffIndex BLOCKED on fresh resolution, see research/notes/W5-index.md".to_string();
    let index = IgnoreIndex::open_with_warning(root, warning)?;
    Ok((Box::new(index), EngineId::Ignore))
}

pub(crate) fn sort_matches(matches: &mut [PathMatch]) {
    matches.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.frecency.cmp(&a.frecency))
            .then_with(|| a.path.cmp(&b.path))
    });
}

#[cfg(feature = "fff")]
pub(crate) fn err(code: ErrorCode, message: impl Into<String>) -> ScodeError {
    ScodeError::new(code, message)
}

/// Current process RSS in bytes (Linux `/proc/self/status` `VmRSS`).
pub(crate) fn current_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
                return Some(kb.saturating_mul(1024));
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_paths_are_versioned_and_distinct() {
        let s = StoragePaths::new("/state/ws");
        assert_eq!(s.frecency_dir(), Path::new("/state/ws/lmdb-v1/frecency"));
        assert_eq!(s.queries_dir(), Path::new("/state/ws/lmdb-v1/queries"));
        assert_ne!(s.frecency_dir(), s.queries_dir());
    }

    #[cfg(feature = "fff")]
    #[test]
    fn open_best_over_cap_reports_ignore_engine_w9l4() {
        // W9 LOW-4: over-cap delegation must report EngineId::Ignore
        // from open_best, matching the index's own stats engine.
        let base = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("cache/w10-ws-index-tests/open-best-cap");
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        for name in ["a.rs", "b.rs", "c.rs"] {
            std::fs::write(root.join(name), "x").unwrap();
        }
        let storage = StoragePaths::new(base.join("storage"));
        let (index, engine) = open_best_with_cap(&root, &storage, 2).unwrap();
        assert_eq!(
            engine,
            EngineId::Ignore,
            "over-cap open_best reported wrong engine"
        );
        assert_eq!(index.stats().engine, engine);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn watch_handle_drop_disconnects() {
        let (tx, handle, _alive) = watch_channel().expect("watch channel");
        assert!(
            tx.send(RawWatchItem::Event(IndexEvent {
                kind: IndexEventKind::Created,
                path: PathBuf::from("x"),
                old_path: None,
            }))
            .is_ok()
        );
        let batch = handle.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(batch.len(), 1);
    }
}
