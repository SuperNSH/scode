//! `FffIndex`: wrapper over `fff_search::FilePicker` with the exact
//! options from ADR-0010, verified against the crates.io 0.12.0 source
//! (`~/.cargo/registry/src/*/fff-search-0.12.0/src/file_picker.rs`:
//! `FilePickerOptions` fields at lines 657-680, `FFFMode::Neovim`,
//! `ContentCacheBudget::zero()` in `types.rs`).

use crate::{
    EngineId, FileIndex, IndexDirEntry, IndexEvent, IndexEventKind, IndexStats, MatchSource,
    PathMatch, RawWatchItem, StoragePaths, WatchHandle, current_rss_bytes, err, ignore_engine,
    scorer, sort_matches, watch_channel,
};
use fff_search::{
    ContentCacheBudget, FFFMode, FilePicker, FilePickerOptions, FrecencyTracker,
    FuzzySearchOptions, PaginationArgs, QueryParser, QueryTracker, SharedFilePicker,
    SharedFrecency, SharedQueryTracker,
};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use notify::RecursiveMode;
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};
use parking_lot::{Mutex, RwLock};
use scode_proto::{ErrorCode, ScodeResult};
use std::cmp::Ordering as CmpOrdering;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
#[cfg(target_os = "linux")]
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const FRECENCY_ERASE_BYTES: u64 = 12 * 1024 * 1024;
const QUERY_ERASE_BYTES: u64 = 8 * 1024 * 1024;

/// Extra entries omitted by fff's hidden-file filter (W8 M2): dotfiles and
/// dot-directories are ordinary workspace files (`.github/`, `.cargo/`,
/// `.gitignore`, ...). Built by the merged pre-count/supplement walk
/// (W10: one pass counts files for the cap check and collects hidden
/// entries, replacing the separate pre-count walk plus the background
/// supplement walk); skipped dirs (`.git`, `target`, ...) stay out.
/// The stat counters are maintained at flush time for O(1) `stats()`
/// on the supplement part (W9 LOW-7).
#[derive(Default)]
struct Supplement {
    entries: RwLock<Vec<SupplementEntry>>,
    complete: AtomicBool,
    stat_files: AtomicUsize,
    stat_dirs: AtomicUsize,
    stat_bytes: AtomicU64,
}

type WatchRegistry = Arc<Mutex<Vec<(u64, mpsc::Sender<RawWatchItem>)>>>;

struct SupplementEntry {
    rel: Box<Path>,
    is_dir: bool,
    bytes: u64,
}

fn supplement_entry(rel: &Path, is_dir: bool, bytes: u64) -> SupplementEntry {
    SupplementEntry {
        rel: rel.to_path_buf().into_boxed_path(),
        is_dir,
        bytes,
    }
}

fn cmp_name_ci(a: &str, b: &str) -> CmpOrdering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.is_ascii() && bb.is_ascii() {
        for (x, y) in ab.iter().zip(bb.iter()) {
            let lx = x.to_ascii_lowercase();
            let ly = y.to_ascii_lowercase();
            if lx != ly {
                return lx.cmp(&ly);
            }
        }
        return ab.len().cmp(&bb.len());
    }
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
}

fn cmp_index_entry(a: &IndexDirEntry, b: &IndexDirEntry) -> CmpOrdering {
    b.is_dir
        .cmp(&a.is_dir)
        .then_with(|| {
            let an = a.name.to_string_lossy();
            let bn = b.name.to_string_lossy();
            cmp_name_ci(&an, &bn)
        })
        .then_with(|| a.name.as_encoded_bytes().cmp(b.name.as_encoded_bytes()))
}

struct DirMap {
    root: PathBuf,
    cap: usize,
    dirs: RwLock<HashMap<PathBuf, Arc<Vec<IndexDirEntry>>>>,
    ready: AtomicBool,
}

fn collect_dirs(root: &Path, cap: usize) -> Option<HashMap<PathBuf, Arc<Vec<IndexDirEntry>>>> {
    let mut dirs: HashMap<PathBuf, Arc<Vec<IndexDirEntry>>> = HashMap::new();
    let mut stack = vec![PathBuf::new()];
    let mut visited = 0usize;
    while let Some(rel) = stack.pop() {
        let abs = root.join(&rel);
        let mut entries = Vec::new();
        if let Ok(reader) = std::fs::read_dir(&abs) {
            for entry in reader {
                let Ok(entry) = entry else {
                    continue;
                };
                visited = visited.saturating_add(1);
                if visited > cap {
                    return None;
                }
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                let name = entry.file_name();
                let child_rel = rel.join(&name);
                if ignore_engine::is_skipped_dir(&child_rel) {
                    continue;
                }
                let is_dir = ft.is_dir();
                entries.push(IndexDirEntry { name, is_dir });
                if is_dir {
                    stack.push(child_rel);
                }
            }
        }
        entries.sort_by(cmp_index_entry);
        dirs.insert(rel, Arc::new(entries));
    }
    Some(dirs)
}

impl DirMap {
    fn build(root: &Path, cap: usize) -> Option<Self> {
        let dirs = collect_dirs(root, cap)?;
        Some(Self {
            root: root.to_path_buf(),
            cap,
            dirs: RwLock::new(dirs),
            ready: AtomicBool::new(true),
        })
    }

    fn rebuild(&self) {
        match collect_dirs(&self.root, self.cap) {
            Some(dirs) => {
                *self.dirs.write() = dirs;
                self.ready.store(true, Ordering::Release);
            }
            None => self.ready.store(false, Ordering::Release),
        }
    }

    fn upsert_entry(
        dirs: &mut HashMap<PathBuf, Arc<Vec<IndexDirEntry>>>,
        parent: &Path,
        name: OsString,
        is_dir: bool,
    ) {
        let mut bucket = dirs
            .get(parent)
            .cloned()
            .unwrap_or_else(|| Arc::new(Vec::new()));
        let entries = Arc::make_mut(&mut bucket);
        if let Some(pos) = entries.iter().position(|e| e.name == name) {
            entries.remove(pos);
        }
        entries.push(IndexDirEntry { name, is_dir });
        entries.sort_by(cmp_index_entry);
        dirs.insert(parent.to_path_buf(), bucket);
    }

    fn collect_subtree(
        &self,
        dirs: &mut HashMap<PathBuf, Arc<Vec<IndexDirEntry>>>,
        start_rel: &Path,
    ) {
        let mut stack = vec![start_rel.to_path_buf()];
        while let Some(rel) = stack.pop() {
            let abs = self.root.join(&rel);
            let mut entries = Vec::new();
            if let Ok(reader) = std::fs::read_dir(&abs) {
                for entry in reader {
                    let Ok(entry) = entry else {
                        continue;
                    };
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    let name = entry.file_name();
                    let child_rel = rel.join(&name);
                    if ignore_engine::is_skipped_dir(&child_rel) {
                        continue;
                    }
                    let is_dir = ft.is_dir();
                    entries.push(IndexDirEntry { name, is_dir });
                    if is_dir {
                        stack.push(child_rel);
                    }
                }
            }
            entries.sort_by(cmp_index_entry);
            dirs.insert(rel, Arc::new(entries));
        }
    }

    fn upsert_path(
        &self,
        dirs: &mut HashMap<PathBuf, Arc<Vec<IndexDirEntry>>>,
        path: &Path,
        is_dir: bool,
        refresh_children: bool,
    ) {
        let Ok(rel) = path.strip_prefix(&self.root) else {
            return;
        };
        if rel.as_os_str().is_empty() || ignore_engine::is_skipped_dir(rel) {
            return;
        }
        let Some(parent) = rel.parent() else {
            return;
        };
        let Some(name) = path.file_name() else {
            return;
        };
        Self::upsert_entry(dirs, parent, name.to_os_string(), is_dir);
        if is_dir {
            dirs.entry(rel.to_path_buf())
                .or_insert_with(|| Arc::new(Vec::new()));
            if refresh_children {
                self.collect_subtree(dirs, rel);
            }
        }
    }

    fn remove_path(&self, dirs: &mut HashMap<PathBuf, Arc<Vec<IndexDirEntry>>>, path: &Path) {
        let Ok(rel) = path.strip_prefix(&self.root) else {
            return;
        };
        if rel.as_os_str().is_empty() {
            return;
        }
        if let (Some(parent), Some(name)) = (rel.parent(), path.file_name()) {
            let mut bucket = dirs
                .get(parent)
                .cloned()
                .unwrap_or_else(|| Arc::new(Vec::new()));
            let entries = Arc::make_mut(&mut bucket);
            if let Some(pos) = entries.iter().position(|e| e.name == name) {
                entries.remove(pos);
            }
            dirs.insert(parent.to_path_buf(), bucket);
        }
        let prefix = rel;
        dirs.retain(|key, _| !(key.as_path() == prefix || key.starts_with(prefix)));
    }

    fn apply_events(&self, events: &[IndexEvent]) {
        if !self.ready.load(Ordering::Acquire) {
            return;
        }
        let mut dirs = self.dirs.write();
        for ev in events {
            match ev.kind {
                IndexEventKind::Created | IndexEventKind::Modified => {
                    let is_dir = std::fs::symlink_metadata(&ev.path).is_ok_and(|m| m.is_dir());
                    let refresh = ev.kind == IndexEventKind::Created && is_dir;
                    self.upsert_path(&mut dirs, &ev.path, is_dir, refresh);
                }
                IndexEventKind::Removed => self.remove_path(&mut dirs, &ev.path),
                IndexEventKind::Renamed => {
                    if let Some(old) = &ev.old_path {
                        self.remove_path(&mut dirs, old);
                    }
                    let is_dir = std::fs::symlink_metadata(&ev.path).is_ok_and(|m| m.is_dir());
                    self.upsert_path(&mut dirs, &ev.path, is_dir, is_dir);
                }
                IndexEventKind::Rescan => {}
            }
        }
    }

    fn dir_entries(&self, dir: &Path) -> Option<Arc<Vec<IndexDirEntry>>> {
        if !self.ready.load(Ordering::Acquire) {
            return None;
        }
        let rel = dir.strip_prefix(&self.root).ok()?;
        self.dirs.read().get(rel).cloned()
    }
}

/// True when a relative path has a dot-prefixed component (the entries
/// fff's ripgrep walker skips unless hidden is disabled).
fn is_hidden_path(rel: &Path) -> bool {
    rel.components().any(|c| {
        c.as_os_str()
            .as_encoded_bytes()
            .first()
            .is_some_and(|&b| b == b'.')
    })
}

struct SupplementCollector {
    root: PathBuf,
    shutdown: Arc<AtomicBool>,
    supplement: Arc<Supplement>,
    local: Vec<SupplementEntry>,
    /// Shared flushed file count for the merged cap pre-count.
    shared_count: Arc<AtomicUsize>,
    cap: usize,
    /// This thread's unflushed file count (flushed in `flush`).
    pending_count: usize,
}

impl SupplementCollector {
    fn flush(&mut self) {
        if self.pending_count > 0 {
            self.shared_count
                .fetch_add(self.pending_count, Ordering::Relaxed);
            self.pending_count = 0;
        }
        if self.local.is_empty() {
            return;
        }
        let taken = std::mem::take(&mut self.local);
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
        self.supplement
            .stat_files
            .fetch_add(files, Ordering::Relaxed);
        self.supplement.stat_dirs.fetch_add(dirs, Ordering::Relaxed);
        let _ = self
            .supplement
            .stat_bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_add(bytes))
            });
        self.supplement.entries.write().extend(taken);
    }
}

impl Drop for SupplementCollector {
    fn drop(&mut self) {
        self.flush();
    }
}

impl ignore::ParallelVisitor for SupplementCollector {
    fn visit(&mut self, entry: Result<ignore::DirEntry, ignore::Error>) -> ignore::WalkState {
        if self.shutdown.load(Ordering::Acquire) {
            return ignore::WalkState::Quit;
        }
        let Ok(entry) = entry else {
            return ignore::WalkState::Continue;
        };
        let Ok(rel) = entry.path().strip_prefix(&self.root) else {
            return ignore::WalkState::Continue;
        };
        if rel.as_os_str().is_empty() {
            return ignore::WalkState::Continue;
        }
        let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
        if ignore_engine::is_skipped_dir(rel) {
            if is_dir {
                return ignore::WalkState::Skip;
            }
            // W12 LOW-4: a non-dir under a skipped name (file in
            // target/, a file literally named target, ...) still
            // counts toward the merged pre-count, exactly like
            // the old PreCountVisitor. It is not collected into
            // the supplement (skipped subtrees stay out).
            self.pending_count += 1;
            if self.shared_count.load(Ordering::Relaxed) + self.pending_count > self.cap {
                return ignore::WalkState::Quit;
            }
            return ignore::WalkState::Continue;
        }
        // Merged M4 pre-count: count every non-dir file (hidden or
        // not) with a per-thread pending counter; quit as soon as
        // the (flushed + locally pending) total exceeds the cap.
        // The flushed+pending sum never overestimates the true
        // count, so quitting here is sound; the final exact total
        // is checked after the walk by `pre_count_and_supplement`.
        if !is_dir {
            self.pending_count += 1;
            if self.shared_count.load(Ordering::Relaxed) + self.pending_count > self.cap {
                return ignore::WalkState::Quit;
            }
        }
        if !is_hidden_path(rel) {
            return ignore::WalkState::Continue;
        }
        let bytes = if is_dir {
            0
        } else {
            entry.metadata().map(|m| m.len()).unwrap_or(0)
        };
        self.local.push(supplement_entry(rel, is_dir, bytes));
        if self.local.len() >= 512 {
            self.flush();
        }
        ignore::WalkState::Continue
    }
}

struct SupplementBuilder {
    root: PathBuf,
    shutdown: Arc<AtomicBool>,
    supplement: Arc<Supplement>,
    shared_count: Arc<AtomicUsize>,
    cap: usize,
}

impl<'s> ignore::ParallelVisitorBuilder<'s> for SupplementBuilder {
    fn build(&mut self) -> Box<dyn ignore::ParallelVisitor + 's> {
        Box::new(SupplementCollector {
            root: self.root.clone(),
            shutdown: Arc::clone(&self.shutdown),
            supplement: Arc::clone(&self.supplement),
            local: Vec::with_capacity(128),
            shared_count: Arc::clone(&self.shared_count),
            cap: self.cap,
            pending_count: 0,
        })
    }
}

/// Merged M4 pre-count + supplement collection (W10 optimization):
/// one parallel walk counts files (quitting past `cap`, so an
/// over-cap tree is never handed to fff and memory stays bounded)
/// and collects hidden entries into `supplement`. Returns true
/// when the tree holds more than `cap` files. Replaces the old
/// separate pre-count walk plus background supplement walk (two
/// full tree walks) with this single walk.
fn pre_count_and_supplement(root: &Path, cap: usize, supplement: &Arc<Supplement>) -> bool {
    let count = Arc::new(AtomicUsize::new(0));
    {
        let walker = ignore_engine::walker_builder(root).build_parallel();
        let mut builder = SupplementBuilder {
            root: root.to_path_buf(),
            shutdown: Arc::new(AtomicBool::new(false)),
            supplement: Arc::clone(supplement),
            shared_count: Arc::clone(&count),
            cap,
        };
        walker.visit(&mut builder);
    }
    supplement.complete.store(true, Ordering::Release);
    count.load(Ordering::Relaxed) > cap
}
/// File index backed by `fff-search`. The fff scan/watcher run on fff's
/// own background threads; this wrapper owns the shared handles and the
/// two LMDB envs (frecency + query history only) under
/// [`StoragePaths`]. The file index itself is in-memory inside fff.
pub struct FffIndex {
    root: PathBuf,
    storage: StoragePaths,
    picker: SharedFilePicker,
    frecency: SharedFrecency,
    queries: SharedQueryTracker,
    cap: usize,
    throttled: AtomicBool,
    watch_started: AtomicBool,
    watch_registry: WatchRegistry,
    next_watch_token: AtomicU64,
    shutdown: Arc<AtomicBool>,
    shutdown_done: AtomicBool,
    supplement: Arc<Supplement>,
    /// M4: when the pre-count sees more than `cap` files the wrapper
    /// never opens fff and delegates to the capped `IgnoreIndex` instead
    /// (ADR-0010 owner note option 1: bounded memory, notice in warnings).
    fallback: Option<crate::IgnoreIndex>,
    frecency_counts: Arc<Mutex<HashMap<PathBuf, u32>>>,
    warnings: Mutex<Vec<String>>,
    /// W12 LOW-3: cached picker dirs/bytes fold, keyed by cheap
    /// O(1) scan-progress fingerprints (see `stats`).
    picker_stats_cache: Mutex<Option<PickerStatsCache>>,
    frecency_flush_tx: Mutex<Option<mpsc::Sender<PathBuf>>>,
    frecency_flush_pending: Arc<AtomicUsize>,
    watch_stop: Mutex<Option<WatchBridgeStop>>,
    dir_map: Option<Arc<DirMap>>,
}

type WatchBridgeStop = (
    mpsc::Sender<()>,
    mpsc::Sender<notify_debouncer_full::DebounceEventResult>,
);

/// Cached picker fold for `FffIndex::stats` (W12 LOW-3).
struct PickerStatsCache {
    /// (scanned_files_count, is_scanning, live_file_count,
    /// dirs_len, files_len) — all O(1) reads.
    key: (usize, bool, usize, usize, usize),
    dirs: usize,
    bytes: u64,
    /// When the fold was computed (W14 LOW-1): an in-place
    /// size-only edit changes no fingerprint field, so entries
    /// also expire after a short TTL and then refold.
    at: Instant,
}

/// Max age of a cached picker stats fold (W14 LOW-1): bounds
/// how long `dirs`/`bytes` can lag behind size-only edits.
const PICKER_STATS_TTL: Duration = Duration::from_millis(250);

/// Whether a cached picker stats fold may be reused for `key` at `now`:
/// same fingerprint (any scan or add/remove changes it) and younger
/// than the TTL (a size-only edit changes no fingerprint field, so
/// age is the only signal that it must be refolded). Pure, so the
/// TTL contract is unit-tested without fff's watcher.
fn picker_stats_cache_fresh(
    cache: &PickerStatsCache,
    key: (usize, bool, usize, usize, usize),
    now: Instant,
) -> bool {
    cache.key == key && now.saturating_duration_since(cache.at) < PICKER_STATS_TTL
}

const WATCH_READY_BUDGET: Duration = Duration::from_secs(15);
const WATCH_READY_SLICE: Duration = Duration::from_secs(5);
const WATCH_RETRY_BACKOFF_INITIAL: Duration = Duration::from_millis(100);
const WATCH_RETRY_BACKOFF_MAX: Duration = Duration::from_secs(1);

struct WatchFailure {
    error: scode_proto::ScodeError,
    retryable: bool,
}

fn retry_watch_registration<T>(
    budget: Duration,
    shutdown: &AtomicBool,
    mut attempt: impl FnMut(Duration) -> Result<T, WatchFailure>,
) -> Result<T, scode_proto::ScodeError> {
    let started = Instant::now();
    let mut backoff = WATCH_RETRY_BACKOFF_INITIAL;
    loop {
        if shutdown.load(Ordering::Acquire) {
            return Err(err(
                ErrorCode::Cancelled,
                "fff: watch registration cancelled by shutdown",
            ));
        }
        let remaining = budget.saturating_sub(started.elapsed());
        match attempt(remaining) {
            Ok(value) => return Ok(value),
            Err(failure) => {
                if !failure.retryable {
                    return Err(failure.error);
                }
                let elapsed = started.elapsed();
                if elapsed >= budget {
                    return Err(failure.error);
                }
                std::thread::sleep(backoff.min(budget - elapsed));
                backoff = (backoff * 2).min(WATCH_RETRY_BACKOFF_MAX);
            }
        }
    }
}

fn register_watch_staged<T>(
    budget: Duration,
    shutdown: &AtomicBool,
    mut wait_ready: impl FnMut(Duration) -> bool,
    mut register: impl FnMut() -> Result<T, WatchFailure>,
    mut unregister: impl FnMut(T),
) -> Result<T, scode_proto::ScodeError> {
    retry_watch_registration(budget, shutdown, |remaining| {
        if !wait_ready(remaining.min(WATCH_READY_SLICE)) {
            return Err(WatchFailure {
                error: err(ErrorCode::Internal, "fff: File system watcher is not ready"),
                retryable: true,
            });
        }
        if shutdown.load(Ordering::Acquire) {
            return Err(WatchFailure {
                error: err(
                    ErrorCode::Cancelled,
                    "fff: watch registration cancelled by shutdown",
                ),
                retryable: false,
            });
        }
        match register() {
            Ok(value) => {
                if shutdown.load(Ordering::Acquire) {
                    unregister(value);
                    Err(WatchFailure {
                        error: err(
                            ErrorCode::Cancelled,
                            "fff: watch registration cancelled by shutdown",
                        ),
                        retryable: false,
                    })
                } else {
                    Ok(value)
                }
            }
            Err(failure) => Err(failure),
        }
    })
}

fn frecency_flush_loop(
    picker: SharedFilePicker,
    frecency: SharedFrecency,
    counts: Arc<Mutex<HashMap<PathBuf, u32>>>,
    root: PathBuf,
    pending: Arc<AtomicUsize>,
    rx: mpsc::Receiver<PathBuf>,
) {
    loop {
        let first = match rx.recv() {
            Ok(path) => path,
            Err(_) => return,
        };
        let mut batch = vec![first];
        while batch.len() < 128 {
            match rx.try_recv() {
                Ok(path) => batch.push(path),
                Err(_) => break,
            }
        }
        let processed = batch.len();
        {
            let mut counts = counts.lock();
            for path in &batch {
                let rel = path
                    .strip_prefix(&root)
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|_| path.to_path_buf());
                let entry = counts.entry(rel).or_insert(0);
                *entry = entry.saturating_add(1);
            }
        }
        flush_frecency_batch(&picker, &frecency, &batch);
        pending.fetch_sub(processed, Ordering::SeqCst);
    }
}

fn flush_frecency_batch(picker: &SharedFilePicker, frecency: &SharedFrecency, batch: &[PathBuf]) {
    let Ok(frecency_guard) = frecency.read() else {
        return;
    };
    let Some(tracker) = frecency_guard.as_ref() else {
        return;
    };
    let Ok(mut picker_guard) = picker.write() else {
        return;
    };
    let Some(picker) = picker_guard.as_mut() else {
        return;
    };
    let mut seen: HashSet<&Path> = HashSet::new();
    for path in batch {
        if seen.insert(path.as_path()) {
            let _ = picker.update_single_file_frecency(path, tracker);
        }
    }
}

fn map_fff_error(error: fff_search::Error) -> scode_proto::ScodeError {
    err(ErrorCode::Internal, format!("fff: {error}"))
}

fn open_tracker_with_recovery<T>(
    path: &Path,
    erase_bytes: u64,
    label: &str,
    mut open: impl FnMut(&Path) -> Result<T, fff_search::Error>,
    warnings: &Mutex<Vec<String>>,
) -> Option<T> {
    if StoragePaths::dir_size(path) > erase_bytes {
        warnings.lock().push(format!(
            "{label} LMDB exceeded {} bytes; destroyed and recreated",
            erase_bytes
        ));
        let _ = std::fs::remove_dir_all(path);
        if let Err(e) = std::fs::create_dir_all(path) {
            warnings.lock().push(format!(
                "{label} LMDB recreate failed ({e}); using noop store"
            ));
            return None;
        }
    }
    match open(path) {
        Ok(tracker) => Some(tracker),
        Err(first) => {
            warnings.lock().push(format!(
                "{label} LMDB open failed ({first}); destroyed and recreated under storage root"
            ));
            let _ = std::fs::remove_dir_all(path);
            if let Err(e) = std::fs::create_dir_all(path) {
                warnings.lock().push(format!(
                    "{label} LMDB recreate failed ({e}); using noop store"
                ));
                return None;
            }
            match open(path) {
                Ok(tracker) => Some(tracker),
                Err(second) => {
                    warnings.lock().push(format!(
                        "{label} LMDB reopen failed ({second}); using noop store, ranking degraded"
                    ));
                    None
                }
            }
        }
    }
}

impl FffIndex {
    /// Opens an fff-backed index on `root`, persisting LMDB state only
    /// under `storage`. Starts fff's background scan; the filesystem
    /// watcher is scode-owned and starts on the first `watch()`.
    pub fn open(root: &Path, storage: &StoragePaths) -> ScodeResult<Self> {
        Self::open_with_cap(root, storage, crate::MAX_ENTRIES)
    }

    /// Opens an fff-backed index with a custom entry cap (see [`crate::MAX_ENTRIES`]).
    pub fn open_with_cap(root: &Path, storage: &StoragePaths, cap: usize) -> ScodeResult<Self> {
        let canonical = root.canonicalize()?;
        let root_str = canonical.to_str().ok_or_else(|| {
            err(
                ErrorCode::Encoding,
                format!("root is not valid UTF-8: {}", canonical.display()),
            )
        })?;
        let cap = cap.max(1);
        // Merged M4 pre-count + supplement walk (W10): one pass.
        let supplement = Arc::new(Supplement::default());
        if pre_count_and_supplement(&canonical, cap, &supplement) {
            let notice = format!(
                "fff entry cap {cap} exceeded (pre-count); using IgnoreIndex(capped) instead"
            );
            let fallback = crate::IgnoreIndex::open_with_cap(&canonical, cap, vec![notice])?;
            return Ok(Self {
                root: canonical,
                storage: storage.clone(),
                picker: SharedFilePicker::default(),
                frecency: SharedFrecency::default(),
                queries: SharedQueryTracker::default(),
                cap,
                throttled: AtomicBool::new(true),
                watch_started: AtomicBool::new(true),
                watch_registry: Arc::new(Mutex::new(Vec::new())),
                next_watch_token: AtomicU64::new(0),
                shutdown: Arc::new(AtomicBool::new(true)),
                shutdown_done: AtomicBool::new(false),
                supplement: Arc::new(Supplement::default()),
                fallback: Some(fallback),
                frecency_counts: Arc::new(Mutex::new(HashMap::new())),
                warnings: Mutex::new(Vec::new()),
                picker_stats_cache: Mutex::new(None),
                frecency_flush_tx: Mutex::new(None),
                frecency_flush_pending: Arc::new(AtomicUsize::new(0)),
                watch_stop: Mutex::new(None),
                dir_map: None,
            });
        }
        storage.ensure()?;
        let warnings = Mutex::new(Vec::new());
        let frecency_path = storage.frecency_dir();
        let queries_path = storage.queries_dir();
        let frecency_tracker = open_tracker_with_recovery(
            &frecency_path,
            FRECENCY_ERASE_BYTES,
            "frecency",
            |p: &Path| FrecencyTracker::open(p),
            &warnings,
        );
        let query_tracker = open_tracker_with_recovery(
            &queries_path,
            QUERY_ERASE_BYTES,
            "query",
            |p: &Path| QueryTracker::open(p),
            &warnings,
        );
        let picker = SharedFilePicker::default();
        let frecency = SharedFrecency::default();
        let queries = SharedQueryTracker::default();
        let mut degraded = false;
        let frecency_missing = frecency_tracker.is_none();
        let query_missing = query_tracker.is_none();
        match frecency_tracker {
            Some(tracker) => {
                if let Err(e) = frecency.init(tracker) {
                    warnings
                        .lock()
                        .push(format!("frecency init failed ({e}); ranking degraded"));
                    degraded = true;
                }
            }
            None => degraded = true,
        }
        match query_tracker {
            Some(tracker) => {
                if let Err(e) = queries.init(tracker) {
                    warnings
                        .lock()
                        .push(format!("query tracker init failed ({e}); ranking degraded"));
                    degraded = true;
                }
            }
            None => degraded = true,
        }
        if degraded && frecency_missing && query_missing {
            warnings
                .lock()
                .push("both LMDB stores unavailable; search still works".to_string());
        }
        // Exact ADR-0010 options (field names verified in 0.12.0 source).
        let options = FilePickerOptions {
            base_path: root_str.to_string(),
            enable_mmap_cache: false,
            enable_content_indexing: false,
            mode: FFFMode::Neovim,
            cache_budget: Some(ContentCacheBudget::zero()),
            // why: fff-search 0.12.0's forked debouncer sleeps on a 25ms tick even when idle (fff-notify-debouncer-full loop); the scode bridge in ensure_watch_subscription blocks on recv instead.
            watch: false,
            follow_symlinks: false,
            enable_fs_root_scanning: false,
            enable_home_dir_scanning: false,
            git_recency: Default::default(),
        };
        FilePicker::new_with_shared_state(picker.clone(), frecency.clone(), options)
            .map_err(map_fff_error)?;
        let shutdown = Arc::new(AtomicBool::new(false));
        // M4: over-cap trees never reach fff (merged pre-pass above).
        // This monitor is a safety net for a scan that still exceeds the
        // cap (e.g. a later rescan): it cancels fff at the cap, accepting
        // a frozen partial index with capped=true (ADR-0010 owner note).
        {
            let monitor_picker = picker.clone();
            let stop = Arc::clone(&shutdown);
            scode_proto::thread_names::spawn_named("scode-idx-fmon", move || {
                loop {
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    let (scanning, count) = match monitor_picker.read() {
                        Ok(guard) => match guard.as_ref() {
                            Some(p) => {
                                let progress = p.get_scan_progress();
                                (progress.is_scanning, progress.scanned_files_count)
                            }
                            None => return,
                        },
                        Err(_) => return,
                    };
                    if !scanning {
                        return;
                    }
                    if count > cap {
                        monitor_picker.cancel();
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            })
            .map_err(|e| err(ErrorCode::Io, format!("spawn fff scan monitor thread: {e}")))?;
        }
        // M2 supplement: already collected by the merged
        // pre-pass above (`supplement.complete` is set), so no
        // background supplement walk is needed any more.
        let (frecency_flush_tx, frecency_flush_rx) = mpsc::channel::<PathBuf>();
        let frecency_flush_pending = Arc::new(AtomicUsize::new(0));
        let frecency_counts = Arc::new(Mutex::new(HashMap::new()));
        {
            let worker_picker = picker.clone();
            let worker_frecency = frecency.clone();
            let worker_pending = Arc::clone(&frecency_flush_pending);
            let worker_counts = Arc::clone(&frecency_counts);
            let worker_root = canonical.clone();
            scode_proto::thread_names::spawn_named("scode-idx-frec", move || {
                frecency_flush_loop(
                    worker_picker,
                    worker_frecency,
                    worker_counts,
                    worker_root,
                    worker_pending,
                    frecency_flush_rx,
                );
            })
            .map_err(|e| {
                err(
                    ErrorCode::Io,
                    format!("spawn fff frecency flush thread: {e}"),
                )
            })?;
        }
        let watch_registry = Arc::new(Mutex::new(Vec::new()));
        let dir_map = DirMap::build(&canonical, cap).map(Arc::new);
        let (watch_stop, watch_started) = match start_fff_watch_bridge(
            canonical.clone(),
            picker.clone(),
            frecency.clone(),
            Arc::clone(&watch_registry),
            Arc::clone(&shutdown),
            dir_map.clone(),
        ) {
            Ok(stop) => (Some(stop), true),
            Err(failure) => {
                warnings.lock().push(format!(
                    "fff watch bridge start failed ({}); watcher starts on first watch()",
                    failure.error
                ));
                (None, false)
            }
        };
        Ok(Self {
            root: canonical,
            storage: storage.clone(),
            picker,
            frecency,
            queries,
            cap,
            throttled: AtomicBool::new(false),
            watch_started: AtomicBool::new(watch_started),
            watch_registry,
            next_watch_token: AtomicU64::new(0),
            shutdown,
            shutdown_done: AtomicBool::new(false),
            supplement,
            fallback: None,
            frecency_counts,
            warnings,
            picker_stats_cache: Mutex::new(None),
            frecency_flush_tx: Mutex::new(Some(frecency_flush_tx)),
            frecency_flush_pending,
            watch_stop: Mutex::new(watch_stop),
            dir_map,
        })
    }

    fn shutdown(&self) {
        if self.shutdown_done.swap(true, Ordering::AcqRel) {
            return;
        }
        self.shutdown.store(true, Ordering::Release);
        if let Some(stop) = self.watch_stop.lock().take() {
            stop_fff_watch_bridge(&stop);
        }
        let _ = self.frecency_flush_tx.lock().take();
        self.watch_registry.lock().clear();
        self.picker.shutdown_watches();
        self.picker.cancel();
        if let Ok(mut guard) = self.picker.write()
            && let Some(picker) = guard.as_mut()
        {
            picker.stop_background_monitor();
        }
    }

    fn search_supplement(&self, query: &str, limit: usize) -> Vec<PathMatch> {
        let entries = self.supplement.entries.read();
        if entries.is_empty() {
            return Vec::new();
        }
        let counts = self.frecency_counts.lock();
        let mut out = Vec::new();
        for entry in entries.iter() {
            if entry.is_dir {
                continue;
            }
            let rel_bytes = entry.rel.as_os_str().as_encoded_bytes();
            let Some(mut score) = scorer::score_query(rel_bytes, query) else {
                continue;
            };
            let frecency = counts.get(entry.rel.as_ref()).copied().unwrap_or(0);
            score += (frecency.min(100) as f32) * 0.25;
            if score <= 0.0 {
                continue;
            }
            out.push(PathMatch {
                path: self.root.join(entry.rel.as_ref()),
                score,
                frecency,
                source: MatchSource::Fff,
            });
        }
        drop(counts);
        sort_matches(&mut out);
        out.truncate(limit);
        out
    }

    /// Engine actually backing this index (W9 LOW-4): an
    /// over-cap tree delegates to `IgnoreIndex`, so this is
    /// `Ignore` whenever the fallback is engaged.
    pub(crate) fn engine_id(&self) -> EngineId {
        if self.fallback.is_some() {
            EngineId::Ignore
        } else {
            EngineId::Fff
        }
    }

    /// Root being indexed.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether each candidate is ignored by the root ignore files.
    #[must_use]
    pub fn root_ignore_matches(root: &Path, candidates: &[(PathBuf, bool)]) -> Vec<bool> {
        let matcher = build_root_ignore_matcher(root);
        candidates
            .iter()
            .map(|(path, is_dir)| matcher.matched(path, *is_dir).is_ignore())
            .collect()
    }

    /// Whether each candidate is ignored by the root-to-parent gitignore stack.
    #[must_use]
    pub fn ignore_matches(root: &Path, candidates: &[(PathBuf, bool)]) -> Vec<bool> {
        let root_buf = root.to_path_buf();
        let mut cache: std::collections::HashMap<PathBuf, Gitignore> =
            std::collections::HashMap::new();
        candidates
            .iter()
            .map(|(path, is_dir)| {
                let rel = match path.strip_prefix(root) {
                    Ok(rel) => rel.to_path_buf(),
                    Err(_) => match root.canonicalize() {
                        Ok(canon_root) => match path.strip_prefix(&canon_root) {
                            Ok(rel) => rel.to_path_buf(),
                            Err(_) => {
                                return cache
                                    .entry(root_buf.clone())
                                    .or_insert_with(|| build_root_ignore_matcher(root))
                                    .matched(path, *is_dir)
                                    .is_ignore();
                            }
                        },
                        Err(_) => {
                            return cache
                                .entry(root_buf.clone())
                                .or_insert_with(|| build_root_ignore_matcher(root))
                                .matched(path, *is_dir)
                                .is_ignore();
                        }
                    },
                };
                let parent_rel = rel.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                let mut ancestor_rels: Vec<PathBuf> = Vec::new();
                let mut cursor = parent_rel.as_path();
                loop {
                    ancestor_rels.push(cursor.to_path_buf());
                    if cursor.as_os_str().is_empty() {
                        break;
                    }
                    cursor = cursor.parent().unwrap_or(Path::new(""));
                }
                for ancestor_rel in &ancestor_rels {
                    let dir = root.join(ancestor_rel);
                    let matcher = cache.entry(dir.clone()).or_insert_with(|| {
                        build_dir_ignore_matcher(&dir, ancestor_rel.as_os_str().is_empty())
                    });
                    let stripped = rel.strip_prefix(ancestor_rel).unwrap_or(&rel);
                    let matched_path = dir.join(stripped);
                    let outcome = matcher.matched(&matched_path, *is_dir);
                    if outcome.is_ignore() {
                        return true;
                    }
                    if outcome.is_whitelist() {
                        return false;
                    }
                }
                false
            })
            .collect()
    }

    /// Persistent-state locations owned by this index.
    #[must_use]
    pub fn storage(&self) -> &StoragePaths {
        &self.storage
    }

    /// Runtime self-test (ADR-0010): installs a custom panic hook, opens
    /// and closes a throwaway index under a temp/cache dir, triggers a
    /// controlled panic on a spawned thread, and asserts the custom hook
    /// ran and (on Linux) the `SigCgt`/`SigIgn` masks in
    /// `/proc/self/status` are unchanged (SIGSEGV is mask bit 11
    /// zero-indexed / signal 11; the full masks are compared).
    pub fn self_test_hooks_unchanged() -> ScodeResult<()> {
        #[cfg(target_os = "linux")]
        let before = read_signal_masks()?;
        let ran = Arc::new(AtomicBool::new(false));
        let ran_inner = Arc::clone(&ran);
        let previous = Arc::new(std::panic::take_hook());
        let previous_for_hook = Arc::clone(&previous);
        std::panic::set_hook(Box::new(move |info| {
            ran_inner.store(true, Ordering::Release);
            previous_for_hook(info);
        }));
        let init_result = (|| -> ScodeResult<()> {
            let base = self_test_base()?;
            let _ = std::fs::remove_dir_all(&base);
            let root = base.join("root");
            let storage = StoragePaths::new(base.join("storage"));
            std::fs::create_dir_all(&root)?;
            std::fs::write(root.join("probe.rs"), "fn probe() {}\n")?;
            let index = FffIndex::open(&root, &storage)?;
            let _ = index.wait_ready(Duration::from_secs(10));
            index.close()?;
            drop(storage);
            let _ = std::fs::remove_dir_all(&base);
            Ok(())
        })();
        let joined = scode_proto::thread_names::spawn_named("scode-idx-stest", || {
            panic!("scode-index self-test controlled panic")
        })
        .map_err(|e| err(ErrorCode::Io, format!("spawn self-test panic thread: {e}")))?
        .join();
        let installed = std::panic::take_hook();
        drop(installed);
        std::panic::set_hook(Box::new(move |info| previous(info)));
        init_result?;
        if joined.is_ok() {
            return Err(err(
                ErrorCode::Internal,
                "self-test controlled panic did not panic",
            ));
        }
        if !ran.load(Ordering::Acquire) {
            return Err(err(
                ErrorCode::Internal,
                "self-test custom panic hook did not run after fff init",
            ));
        }
        #[cfg(target_os = "linux")]
        {
            let after = read_signal_masks()?;
            if after != before {
                return Err(err(
                    ErrorCode::Internal,
                    format!(
                        "signal masks changed across fff init: before {before:?} after {after:?}"
                    ),
                ));
            }
        }
        Ok(())
    }

    fn wait_for_pending_frecency_flush(&self) {
        let started = Instant::now();
        while self.frecency_flush_pending.load(Ordering::SeqCst) > 0
            && started.elapsed() < Duration::from_millis(2)
        {
            std::thread::sleep(Duration::from_micros(100));
        }
    }

    fn ensure_watch_subscription(&self) -> ScodeResult<()> {
        if self.watch_started.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let root = self.root.clone();
        let picker = self.picker.clone();
        let frecency = self.frecency.clone();
        let registry = Arc::clone(&self.watch_registry);
        let shutdown = Arc::clone(&self.shutdown);
        let registered = register_watch_staged(
            WATCH_READY_BUDGET,
            &self.shutdown,
            |_| true,
            || {
                start_fff_watch_bridge(
                    root.clone(),
                    picker.clone(),
                    frecency.clone(),
                    Arc::clone(&registry),
                    Arc::clone(&shutdown),
                    self.dir_map.clone(),
                )
            },
            |stop| stop_fff_watch_bridge(&stop),
        );
        match registered {
            Ok(stop) => {
                *self.watch_stop.lock() = Some(stop);
                Ok(())
            }
            Err(e) => {
                self.watch_started.store(false, Ordering::Release);
                Err(e)
            }
        }
    }
}

fn stop_fff_watch_bridge(stop: &WatchBridgeStop) {
    let _ = stop.0.send(());
    // why: notify owns the event channel behind the debouncer, so an empty batch is the only wake that reaches a thread blocked in recv on it.
    let _ = stop.1.send(Ok(Vec::new()));
}

fn start_fff_watch_bridge(
    root: PathBuf,
    picker: SharedFilePicker,
    frecency: SharedFrecency,
    registry: WatchRegistry,
    shutdown: Arc<AtomicBool>,
    dir_map: Option<Arc<DirMap>>,
) -> Result<WatchBridgeStop, WatchFailure> {
    let (event_tx, event_rx) = mpsc::channel::<DebounceEventResult>();
    let wake_tx = event_tx.clone();
    let mut debouncer: Debouncer<notify::RecommendedWatcher, RecommendedCache> =
        new_debouncer(Duration::from_millis(75), None, event_tx).map_err(|e| WatchFailure {
            error: err(
                ErrorCode::Io,
                format!("fff watch create debouncer for {}: {e}", root.display()),
            ),
            retryable: false,
        })?;
    debouncer
        .watch(&root, RecursiveMode::Recursive)
        .map_err(|e| WatchFailure {
            error: err(
                ErrorCode::Io,
                format!("fff watch root {}: {e}", root.display()),
            ),
            retryable: false,
        })?;
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    scode_proto::thread_names::spawn_named("scode-idx-fffw", move || {
        fff_watch_bridge_loop(FffWatchBridge {
            root,
            picker,
            frecency,
            registry,
            shutdown,
            debouncer,
            event_rx,
            stop_rx,
            dir_map,
        });
    })
    .map_err(|e| WatchFailure {
        error: err(ErrorCode::Io, format!("fff watch spawn bridge thread: {e}")),
        retryable: false,
    })?;
    Ok((stop_tx, wake_tx))
}

fn fff_is_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

fn fff_ignore_file_changed(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some(".gitignore" | ".ignore")
    )
}

fn build_dir_ignore_matcher(dir: &Path, is_root: bool) -> Gitignore {
    let mut builder = GitignoreBuilder::new(dir);
    if is_root {
        let _ = builder.add(dir.join(".git").join("info").join("exclude"));
    }
    let _ = builder.add(dir.join(".gitignore"));
    let _ = builder.add(dir.join(".ignore"));
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

fn build_root_ignore_matcher(root: &Path) -> Gitignore {
    let mut builder = GitignoreBuilder::new(root);
    let _ = builder.add(root.join(".git").join("info").join("exclude"));
    let _ = builder.add(root.join(".gitignore"));
    let _ = builder.add(root.join(".ignore"));
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

fn matcher_ignores(matcher: &Gitignore, path: &Path) -> bool {
    matcher.matched(path, fff_is_dir(path)).is_ignore()
}

fn apply_events_to_picker(picker: &SharedFilePicker, events: &[IndexEvent]) -> bool {
    let mut needs_rescan = false;
    let Ok(mut guard) = picker.write() else {
        return true;
    };
    let Some(picker_inner) = guard.as_mut() else {
        return true;
    };
    for ev in events {
        match ev.kind {
            IndexEventKind::Created | IndexEventKind::Modified => {
                if !fff_is_dir(&ev.path) && picker_inner.handle_create_or_modify(&ev.path).is_none()
                {
                    needs_rescan = true;
                }
            }
            IndexEventKind::Removed => {
                if !picker_inner.remove_file_by_path(&ev.path) {
                    picker_inner.remove_all_files_in_dir(&ev.path);
                }
            }
            IndexEventKind::Renamed => {
                if let Some(old) = &ev.old_path
                    && !picker_inner.remove_file_by_path(old)
                {
                    picker_inner.remove_all_files_in_dir(old);
                }
                if !fff_is_dir(&ev.path) && picker_inner.handle_create_or_modify(&ev.path).is_none()
                {
                    needs_rescan = true;
                }
            }
            IndexEventKind::Rescan => needs_rescan = true,
        }
    }
    needs_rescan
}

struct FffWatchBridge {
    root: PathBuf,
    picker: SharedFilePicker,
    frecency: SharedFrecency,
    registry: WatchRegistry,
    shutdown: Arc<AtomicBool>,
    debouncer: Debouncer<notify::RecommendedWatcher, RecommendedCache>,
    event_rx: mpsc::Receiver<DebounceEventResult>,
    stop_rx: mpsc::Receiver<()>,
    dir_map: Option<Arc<DirMap>>,
}

fn fff_watch_bridge_loop(bridge: FffWatchBridge) {
    let FffWatchBridge {
        root,
        picker,
        frecency,
        registry,
        shutdown,
        mut debouncer,
        event_rx,
        stop_rx,
        dir_map,
    } = bridge;
    let mut matcher = build_root_ignore_matcher(&root);
    loop {
        if shutdown.load(Ordering::Acquire) {
            return;
        }
        let result = match event_rx.recv() {
            Ok(r) => r,
            Err(_) => return,
        };
        let mut needs_rescan = false;
        let mut dispatch: Vec<IndexEvent> = Vec::new();
        match result {
            Err(_) => needs_rescan = true,
            Ok(batches) => {
                if batches.iter().any(|b| b.event.need_rescan()) {
                    needs_rescan = true;
                }
                let mut events: Vec<IndexEvent> = ignore_engine::translate(&batches)
                    .into_iter()
                    .filter(|ev| !ignore_engine::is_skipped_event(&root, ev))
                    .collect();
                if events.iter().any(|ev| fff_ignore_file_changed(&ev.path)) {
                    matcher = build_root_ignore_matcher(&root);
                    needs_rescan = true;
                }
                events.retain(|ev| {
                    if matcher_ignores(&matcher, &ev.path) {
                        return ev
                            .old_path
                            .as_deref()
                            .is_some_and(|old| !matcher_ignores(&matcher, old));
                    }
                    true
                });
                let created_dirs: Vec<PathBuf> = events
                    .iter()
                    .filter(|e| e.kind == IndexEventKind::Created)
                    .map(|e| e.path.clone())
                    .filter(|p| fff_is_dir(p))
                    .collect();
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
                        let (found, truncated) =
                            ignore_engine::scan_created_dir(&root, dir, &present);
                        needs_rescan |= truncated;
                        for ev in &found {
                            present.insert(ev.path.clone());
                        }
                        synthesized.extend(found);
                    }
                    for ev in &synthesized {
                        if fff_is_dir(&ev.path) {
                            let _ = debouncer.watch(&ev.path, RecursiveMode::NonRecursive);
                        }
                    }
                    events.extend(synthesized);
                }
                if let Some(map) = &dir_map {
                    map.apply_events(&events);
                }
                let renamed_dirs: Vec<PathBuf> = events
                    .iter()
                    .filter(|e| e.kind == IndexEventKind::Renamed && fff_is_dir(&e.path))
                    .map(|e| e.path.clone())
                    .collect();
                let mut picker_only: Vec<PathBuf> = Vec::new();
                for dir in &renamed_dirs {
                    let _ = debouncer.watch(dir, RecursiveMode::NonRecursive);
                    let (found, truncated) =
                        ignore_engine::scan_created_dir(&root, dir, &HashSet::new());
                    needs_rescan |= truncated;
                    for ev in &found {
                        if fff_is_dir(&ev.path) {
                            let _ = debouncer.watch(&ev.path, RecursiveMode::NonRecursive);
                        } else {
                            picker_only.push(ev.path.clone());
                        }
                    }
                }
                if apply_events_to_picker(&picker, &events) {
                    needs_rescan = true;
                }
                if !picker_only.is_empty() {
                    let only_events: Vec<IndexEvent> = picker_only
                        .iter()
                        .map(|p| IndexEvent {
                            kind: IndexEventKind::Created,
                            path: p.clone(),
                            old_path: None,
                        })
                        .collect();
                    if let Some(map) = &dir_map {
                        map.apply_events(&only_events);
                    }
                    if apply_events_to_picker(&picker, &only_events) {
                        needs_rescan = true;
                    }
                }
                dispatch = events;
            }
        }
        if needs_rescan {
            if let Some(map) = &dir_map {
                map.rebuild();
            }
            let _ = picker.trigger_full_rescan_async(&frecency);
            dispatch.push(IndexEvent {
                kind: IndexEventKind::Rescan,
                path: root.clone(),
                old_path: None,
            });
        }
        {
            let mut guard = registry.lock();
            guard.retain(|(_, tx)| {
                for ev in &dispatch {
                    if tx.send(RawWatchItem::Event(ev.clone())).is_err() {
                        return false;
                    }
                }
                true
            });
        }
        if matches!(
            stop_rx.try_recv(),
            Ok(()) | Err(mpsc::TryRecvError::Disconnected)
        ) {
            return;
        }
    }
}

#[cfg(target_os = "linux")]
fn read_signal_masks() -> ScodeResult<(u64, u64)> {
    let mut file = std::fs::File::open("/proc/self/status")?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let (mut cgt, mut ign) = (0u64, 0u64);
    let mut seen = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("SigCgt:") {
            cgt = u64::from_str_radix(rest.trim(), 16).map_err(|_| {
                err(
                    ErrorCode::Internal,
                    "unparseable SigCgt in /proc/self/status",
                )
            })?;
        } else if let Some(rest) = line.strip_prefix("SigIgn:") {
            ign = u64::from_str_radix(rest.trim(), 16).map_err(|_| {
                err(
                    ErrorCode::Internal,
                    "unparseable SigIgn in /proc/self/status",
                )
            })?;
            seen = true;
        }
    }
    if !seen {
        return Err(err(
            ErrorCode::Internal,
            "SigCgt/SigIgn missing in /proc/self/status",
        ));
    }
    Ok((cgt, ign))
}

fn self_test_base() -> ScodeResult<PathBuf> {
    let pid = std::process::id();
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return Ok(PathBuf::from(home)
            .join("cache/w5-index-fixtures/selftest")
            .join(pid.to_string()));
    }
    Ok(std::env::temp_dir().join(format!("scode-index-selftest-{pid}")))
}

impl FileIndex for FffIndex {
    fn wait_ready(&self, timeout: Duration) -> ScodeResult<IndexStats> {
        if let Some(fallback) = &self.fallback {
            return fallback.wait_ready(timeout);
        }
        let start = Instant::now();
        let _ = self.picker.wait_for_scan(timeout);
        // M2: hidden entries come from the wrapper supplement; wait for it
        // within the caller's remaining budget so stats/search agree.
        let remaining = timeout.saturating_sub(start.elapsed());
        let sup_start = Instant::now();
        while !self.supplement.complete.load(Ordering::Acquire) && sup_start.elapsed() < remaining {
            std::thread::sleep(Duration::from_millis(2));
        }
        let stats = self.stats();
        if stats.files > self.cap && !self.throttled.swap(true, Ordering::AcqRel) {
            // Raise the scan throttle above the cap: keep background
            // indexing on the halved pool (fff default) rather than the
            // full search pool. NOTE: this is process-global in fff.
            fff_search::set_full_parallel_indexing(false);
        }
        Ok(stats)
    }

    fn search_paths(&self, query: &str, limit: usize) -> ScodeResult<Vec<PathMatch>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        if let Some(fallback) = &self.fallback {
            return fallback.search_paths(query, limit);
        }
        self.wait_for_pending_frecency_flush();
        let mut out = {
            let guard = self.picker.read().map_err(map_fff_error)?;
            let picker = guard
                .as_ref()
                .ok_or_else(|| err(ErrorCode::Internal, "fff FilePicker not initialized"))?;
            let qt_guard = self.queries.read().map_err(map_fff_error)?;
            let parser = QueryParser::default();
            let parsed = parser.parse(query);
            let counts = self.frecency_counts.lock();
            // W12 LOW-8: fff indexes skipped dirs (target/, .git/,
            // ...) that the Ignore engine prunes. Page through fff
            // results, dropping hits under a skipped directory
            // component, until `limit` kept hits are collected or
            // fff is exhausted, so a skipped hit cannot consume
            // the caller's whole limit. (Stats still count those
            // files: fff 0.12 FileItem paths are pub(crate), so
            // they cannot be subtracted at the wrapper layer.)
            // W14 MEDIUM-2: page size is a constant 1024, NOT tied
            // to the caller limit (the W12 clamp made limit=1 cost
            // one fff call per skipped hit: 849 ms over 2000
            // skipped hits). The inner-loop break at `limit`
            // already handles over-fetching a page.
            let page_size = 1024usize;
            let mut out: Vec<PathMatch> = Vec::with_capacity(limit.min(1024));
            let mut offset = 0usize;
            while out.len() < limit {
                let want = page_size;
                let result = picker.fuzzy_search(
                    &parsed,
                    qt_guard.as_ref(),
                    FuzzySearchOptions {
                        max_threads: 0,
                        current_file: None,
                        project_path: Some(&self.root),
                        pagination: PaginationArgs {
                            offset,
                            limit: want,
                        },
                        ..Default::default()
                    },
                );
                if result.items.is_empty() {
                    break;
                }
                let returned = result.items.len();
                for (i, item) in result.items.iter().enumerate() {
                    if out.len() >= limit {
                        break;
                    }
                    let path = item.absolute_path(picker, &self.root);
                    let rel = path.strip_prefix(&self.root).unwrap_or(&path).to_path_buf();
                    if rel.parent().is_some_and(ignore_engine::is_skipped_dir) {
                        continue;
                    }
                    let score = result.scores.get(i).map(|s| s.total as f32).unwrap_or(0.0);
                    let recorded = counts
                        .get(&rel)
                        .copied()
                        .unwrap_or(0)
                        .max(counts.get(&path).copied().unwrap_or(0));
                    let frecency = (item.total_frecency_score().max(0) as u32).max(recorded);
                    out.push(PathMatch {
                        path,
                        score,
                        frecency,
                        source: MatchSource::Fff,
                    });
                }
                offset += returned;
                if returned < want {
                    break;
                }
            }
            out
        };
        // M2: merge hidden dotfile/dot-dir hits (fff's walker omits them)
        // and dedupe in case fff also reported a path under a dot-dir.
        out.extend(self.search_supplement(query, limit));
        sort_matches(&mut out);
        let mut seen = HashSet::with_capacity(out.len());
        out.retain(|m| seen.insert(m.path.clone()));
        out.truncate(limit);
        Ok(out)
    }

    fn dir_entries(&self, dir: &Path) -> Option<Arc<Vec<IndexDirEntry>>> {
        if self.fallback.is_some() || !self.watch_started.load(Ordering::Acquire) {
            return None;
        }
        let map = self.dir_map.as_ref()?;
        let entries = map.dir_entries(dir)?;
        if !self.stats().complete {
            return None;
        }
        Some(entries)
    }

    fn watch(&self) -> ScodeResult<WatchHandle> {
        if let Some(fallback) = &self.fallback {
            return fallback.watch();
        }
        let (raw_tx, mut handle, _alive) = watch_channel()?;
        // L5: token-keyed senders; dropping the handle removes its entry
        // instead of leaking until a later event send fails.
        let token = self.next_watch_token.fetch_add(1, Ordering::Relaxed);
        self.watch_registry.lock().push((token, raw_tx));
        let registry = Arc::clone(&self.watch_registry);
        handle.set_on_drop(move || {
            registry.lock().retain(|(t, _)| *t != token);
        });
        self.ensure_watch_subscription()?;
        Ok(handle)
    }

    fn record_open(&self, path: &Path) {
        if let Some(fallback) = &self.fallback {
            fallback.record_open(path);
            return;
        }
        {
            if let Ok(frecency_guard) = self.frecency.read()
                && let Some(tracker) = frecency_guard.as_ref()
            {
                let _ = tracker.track_access(path);
            }
        }
        self.frecency_flush_pending.fetch_add(1, Ordering::SeqCst);
        let enqueued = self
            .frecency_flush_tx
            .lock()
            .as_ref()
            .is_some_and(|tx| tx.send(path.to_path_buf()).is_ok());
        if !enqueued {
            self.frecency_flush_pending.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn stats(&self) -> IndexStats {
        if let Some(fallback) = &self.fallback {
            return fallback.stats();
        }
        let mut stats = IndexStats {
            files: 0,
            dirs: 0,
            bytes: 0,
            complete: false,
            capped: false,
            engine: EngineId::Fff,
            rss_bytes: current_rss_bytes(),
        };
        if let Ok(guard) = self.picker.read()
            && let Some(picker) = guard.as_ref()
        {
            let progress = picker.get_scan_progress();
            stats.files = picker.live_file_count();
            // W12 LOW-3: the dirs/bytes folds are O(n) per call
            // (~180 us median at 200k in the rss bench); cache
            // them behind an O(1) fingerprint of scan progress
            // plus the picker slice lengths / live count. Any
            // scan or watcher add/remove changes the key and
            // forces a refold. W14 LOW-1: an in-place size-only
            // change with no count change is invisible to the
            // fingerprint, so the entry also expires after
            // PICKER_STATS_TTL (250 ms) and refolds; dirs/bytes
            // may therefore lag a size-only edit by at most that
            // TTL (fff 0.12 exposes no O(1) dirs/bytes counters).
            let key = (
                progress.scanned_files_count,
                progress.is_scanning,
                stats.files,
                picker.get_dirs().len(),
                picker.get_files().len(),
            );
            let cached = self
                .picker_stats_cache
                .lock()
                .as_ref()
                .filter(|c| picker_stats_cache_fresh(c, key, Instant::now()))
                .map(|c| (c.dirs, c.bytes));
            let (dirs, bytes) = match cached {
                Some(pair) => pair,
                None => {
                    let dirs = picker.get_dirs().iter().filter(|d| !d.is_deleted()).count();
                    // L4: saturating fold (a debug build must not
                    // panic on theoretical overflow from huge
                    // sparse files).
                    let bytes = picker
                        .get_files()
                        .iter()
                        .filter(|f| !f.is_deleted())
                        .fold(0u64, |acc, f| acc.saturating_add(f.size));
                    *self.picker_stats_cache.lock() = Some(PickerStatsCache {
                        key,
                        dirs,
                        bytes,
                        at: Instant::now(),
                    });
                    (dirs, bytes)
                }
            };
            stats.dirs = dirs;
            stats.bytes = bytes;
            stats.complete = !progress.is_scanning;
        }
        {
            // W9 LOW-7 (supplement part): O(1) flush-time counters.
            // The picker dirs/bytes part above is cached behind a
            // scan-progress fingerprint (W12 LOW-3) — fff 0.12
            // exposes no O(1) counters for those.
            stats.files = stats
                .files
                .saturating_add(self.supplement.stat_files.load(Ordering::Relaxed));
            stats.dirs = stats
                .dirs
                .saturating_add(self.supplement.stat_dirs.load(Ordering::Relaxed));
            stats.bytes = stats
                .bytes
                .saturating_add(self.supplement.stat_bytes.load(Ordering::Relaxed));
        }
        stats.complete = stats.complete && self.supplement.complete.load(Ordering::Acquire);
        stats.capped = stats.files > self.cap;
        stats
    }

    fn reset_persistent(&self) -> ScodeResult<()> {
        if let Some(fallback) = &self.fallback {
            return fallback.reset_persistent();
        }
        self.frecency.destroy().map_err(map_fff_error)?;
        self.queries.destroy().map_err(map_fff_error)?;
        for dir in [self.storage.frecency_dir(), self.storage.queries_dir()] {
            if dir.exists() {
                std::fs::remove_dir_all(&dir)?;
            }
        }
        self.frecency_counts.lock().clear();
        self.storage.ensure()?;
        let warnings = Mutex::new(Vec::new());
        if let Some(tracker) = open_tracker_with_recovery(
            &self.storage.frecency_dir(),
            FRECENCY_ERASE_BYTES,
            "frecency",
            |p: &Path| FrecencyTracker::open(p),
            &warnings,
        ) {
            // If the shared handle was a noop, init is a no-op in fff;
            // the reopened env on disk is still fresh, which is what
            // reset promises. Ranking reads degrade gracefully.
            let _ = self.frecency.init(tracker);
        }
        if let Some(tracker) = open_tracker_with_recovery(
            &self.storage.queries_dir(),
            QUERY_ERASE_BYTES,
            "query",
            |p: &Path| QueryTracker::open(p),
            &warnings,
        ) {
            let _ = self.queries.init(tracker);
        }
        self.warnings.lock().extend(warnings.into_inner());
        Ok(())
    }

    fn close(mut self) -> ScodeResult<()> {
        if let Some(fallback) = self.fallback.take() {
            self.shutdown();
            return fallback.close();
        }
        self.shutdown();
        Ok(())
    }

    fn warnings(&self) -> Vec<String> {
        if let Some(fallback) = &self.fallback {
            return fallback.warnings();
        }
        self.warnings.lock().clone()
    }
}

impl Drop for FffIndex {
    /// M3: dropping the index equals closing it — cancel the scan, stop
    /// the watcher and drop registry senders (no join, so Drop never
    /// blocks behind fff's background threads).
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_stats_cache_fresh_follows_key_and_ttl() {
        // W14 LOW-1 / W16 L3: the TTL contract, without depending on
        // fff's watcher delivering an in-place modify event (which
        // it does not reliably under parallel test load; the
        // end-to-end variant is the ignored integration test).
        let key = (7, false, 3, 2, 3);
        let now = Instant::now();
        let entry = PickerStatsCache {
            key,
            dirs: 2,
            bytes: 11,
            at: now,
        };
        assert!(picker_stats_cache_fresh(&entry, key, now));
        assert!(picker_stats_cache_fresh(
            &entry,
            key,
            now + PICKER_STATS_TTL - Duration::from_millis(1)
        ));
        // Expired: a size-only edit (same fingerprint) must refold.
        assert!(!picker_stats_cache_fresh(
            &entry,
            key,
            now + PICKER_STATS_TTL
        ));
        // Any fingerprint change forces a refold regardless of age.
        assert!(!picker_stats_cache_fresh(&entry, (8, false, 3, 2, 3), now));
        assert!(!picker_stats_cache_fresh(&entry, (7, true, 3, 2, 3), now));
        assert!(!picker_stats_cache_fresh(&entry, (7, false, 4, 2, 3), now));
    }

    #[test]
    fn ignore_matches_applies_nested_gitignore_stack() {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join("cache/tmp"))
                    .filter(|p| !p.as_os_str().is_empty())
            })
            .unwrap_or_else(|| PathBuf::from("target/w46-index-tests"));
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = base.join(format!("w46-ignore-{}-{nanos}", std::process::id()));
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        std::fs::write(sub.join(".gitignore"), "ignored.txt\n!keep.log\n").unwrap();
        for rel in ["other.log", "keep.txt"] {
            std::fs::write(root.join(rel), "x\n").unwrap();
        }
        for rel in ["ignored.txt", "keep.log", "other.log", "keep.txt"] {
            std::fs::write(sub.join(rel), "x\n").unwrap();
        }
        let candidates: Vec<(PathBuf, bool)> = [
            root.join("other.log"),
            root.join("keep.txt"),
            sub.join("ignored.txt"),
            sub.join("keep.log"),
            sub.join("other.log"),
            sub.join("keep.txt"),
        ]
        .into_iter()
        .map(|p| (p, false))
        .collect();
        let got = FffIndex::ignore_matches(&root, &candidates);
        assert_eq!(
            got,
            vec![true, false, true, false, true, false],
            "nested stack: root *.log, sub ignored.txt, sub !keep.log negation wins over root"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn attack_list_dir_gitignore_negation_beats_info_exclude() {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join("cache/tmp"))
                    .filter(|p| !p.as_os_str().is_empty())
            })
            .unwrap_or_else(|| PathBuf::from("target/w51-index-tests"));
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = base.join(format!("w51-ignore-exclude-{}-{nanos}", std::process::id()));
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(root.join(".git/info")).unwrap();
        std::fs::write(root.join(".gitignore"), "!deep.txt\n").unwrap();
        std::fs::write(root.join(".git/info/exclude"), "deep.txt\n").unwrap();
        std::fs::write(sub.join("deep.txt"), "d\n").unwrap();
        std::fs::write(sub.join("keep.txt"), "k\n").unwrap();
        let target = sub.join("deep.txt");
        let root_matcher = build_root_ignore_matcher(&root);
        assert!(
            !matcher_ignores(&root_matcher, &target),
            "attack-list-dir-gitignore-negation-beats-info-exclude: root builder ignored deep.txt"
        );
        let dir_matcher = build_dir_ignore_matcher(&root, true);
        assert!(
            !matcher_ignores(&dir_matcher, &target),
            "attack-list-dir-gitignore-negation-beats-info-exclude: dir builder ignored deep.txt"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn watch_handle_drop_unregisters_sender() {
        // L5: dropping a WatchHandle removes its sender immediately.
        let base = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("cache/w8-ws-index-tests/fff-watch-reg");
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.rs"), "x").unwrap();
        let storage = StoragePaths::new(base.join("storage"));
        let index = FffIndex::open(&root, &storage).unwrap();
        index.wait_ready(Duration::from_secs(30)).unwrap();
        let handle = index.watch().unwrap();
        assert_eq!(index.watch_registry.lock().len(), 1);
        drop(handle);
        assert_eq!(
            index.watch_registry.lock().len(),
            0,
            "sender leaked after WatchHandle drop"
        );
        index.close().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn drop_closes_index_like_close() {
        // M3: `Drop` must run close's teardown (registry senders released).
        let base = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("cache/w8-ws-index-tests/fff-drop");
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.rs"), "x").unwrap();
        let storage = StoragePaths::new(base.join("storage"));
        let index = FffIndex::open(&root, &storage).unwrap();
        index.wait_ready(Duration::from_secs(30)).unwrap();
        let registry = Arc::clone(&index.watch_registry);
        let _handle = index.watch().unwrap();
        assert_eq!(registry.lock().len(), 1);
        drop(index);
        assert_eq!(
            registry.lock().len(),
            0,
            "drop leaked watch sender (Drop != close)"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn record_open_does_not_block_on_picker_read_lock() {
        let base = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("cache/w8-ws-index-tests/fff-record-open-lock");
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn lib() {}").unwrap();
        let storage = StoragePaths::new(base.join("storage"));
        let index = Arc::new(FffIndex::open(&root, &storage).unwrap());
        index.wait_ready(Duration::from_secs(30)).unwrap();
        let path = root.join("src/main.rs");
        let read_guard = index.picker.read().unwrap();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let worker = {
            let index = Arc::clone(&index);
            let path = path.clone();
            scode_proto::thread_names::spawn_named("scode-idx-stest", move || {
                index.record_open(&path);
                let _ = done_tx.send(());
            })
            .expect("spawn record_open test thread")
        };
        let completed = done_rx.recv_timeout(Duration::from_millis(500)).is_ok();
        drop(read_guard);
        worker.join().unwrap();
        assert!(
            completed,
            "record_open blocked on the picker lock held by a reader"
        );
        let mut applied = false;
        for _ in 0..200 {
            let score = index
                .picker
                .read()
                .unwrap()
                .as_ref()
                .and_then(|picker| picker.get_file_by_path(&path))
                .map(|file| file.access_frecency_score);
            if score.is_some_and(|value| value > 0) {
                applied = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(applied, "deferred frecency update never reached the picker");
        let counts_guard = index.frecency_counts.lock();
        let lib_path = root.join("src/lib.rs");
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let worker = {
            let index = Arc::clone(&index);
            let lib_path = lib_path.clone();
            scode_proto::thread_names::spawn_named("scode-idx-stest", move || {
                index.record_open(&lib_path);
                let _ = done_tx.send(());
            })
            .expect("spawn record_open test thread")
        };
        let completed = done_rx.recv_timeout(Duration::from_millis(500)).is_ok();
        drop(counts_guard);
        worker.join().unwrap();
        assert!(
            completed,
            "record_open blocked on the frecency counts lock held by a search"
        );
        let mut counted = false;
        for _ in 0..200 {
            if index
                .frecency_counts
                .lock()
                .get(Path::new("src/lib.rs"))
                .is_some_and(|value| *value >= 1)
            {
                counted = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            counted,
            "deferred frecency count never reached the counts map"
        );
        drop(index);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn watch_registration_retries_transient_failure_with_backoff() {
        let shutdown = AtomicBool::new(false);
        let transient = || WatchFailure {
            error: err(ErrorCode::Internal, "fff: File system watcher is not ready"),
            retryable: true,
        };
        let mut attempts = 0usize;
        let started = Instant::now();
        let registered =
            retry_watch_registration(Duration::from_secs(5), &shutdown, |_remaining| {
                attempts += 1;
                if attempts == 1 {
                    Err(transient())
                } else {
                    Ok(42u32)
                }
            })
            .unwrap();
        assert_eq!(registered, 42);
        assert_eq!(attempts, 2);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "retry overshot its budget: {:?}",
            started.elapsed()
        );
        let mut attempts = 0usize;
        let permanent = retry_watch_registration(Duration::from_secs(5), &shutdown, |_remaining| {
            attempts += 1;
            Err::<u32, WatchFailure>(WatchFailure {
                error: err(ErrorCode::Internal, "fff: disabled"),
                retryable: false,
            })
        })
        .unwrap_err();
        assert_eq!(attempts, 1);
        assert!(permanent.message.contains("disabled"), "{permanent}");
        let mut attempts = 0usize;
        let exhausted =
            retry_watch_registration(Duration::from_millis(150), &shutdown, |_remaining| {
                attempts += 1;
                Err::<u32, WatchFailure>(transient())
            })
            .unwrap_err();
        assert!(attempts >= 2, "attempts={attempts}");
        assert!(exhausted.message.contains("not ready"), "{exhausted}");
    }

    #[test]
    fn w34_watch_shutdown_during_wait_prevents_registration() {
        let shutdown = AtomicBool::new(false);
        let mut register_calls = 0usize;
        let mut unregister_calls = 0usize;
        let result = register_watch_staged(
            Duration::from_secs(5),
            &shutdown,
            |_slice| {
                shutdown.store(true, Ordering::Release);
                true
            },
            || {
                register_calls += 1;
                Ok(7u32)
            },
            |_id| {
                unregister_calls += 1;
            },
        );
        let error = result.expect_err("shutdown during wait must cancel registration");
        assert_eq!(error.code, ErrorCode::Cancelled, "{error}");
        assert_eq!(
            register_calls, 0,
            "register must not be called after shutdown during the wait slice"
        );
        assert_eq!(unregister_calls, 0);
        let shutdown = AtomicBool::new(false);
        let mut unregistered: Option<u32> = None;
        let result = register_watch_staged(
            Duration::from_secs(5),
            &shutdown,
            |_slice| true,
            || {
                shutdown.store(true, Ordering::Release);
                Ok(9u32)
            },
            |id| {
                unregistered = Some(id);
            },
        );
        let error = result.expect_err("shutdown during register must cancel registration");
        assert_eq!(error.code, ErrorCode::Cancelled, "{error}");
        assert_eq!(
            unregistered,
            Some(9),
            "a watcher registered as shutdown wins must be unregistered"
        );
    }

    #[test]
    fn w34_watch_registration_retries_transient_failure_through_seam() {
        let shutdown = AtomicBool::new(false);
        let mut waits = 0usize;
        let mut attempts = 0usize;
        let started = Instant::now();
        let value = register_watch_staged(
            Duration::from_secs(5),
            &shutdown,
            |_slice| {
                waits += 1;
                waits > 1
            },
            || {
                attempts += 1;
                if attempts == 1 {
                    Err(WatchFailure {
                        error: err(ErrorCode::Internal, "fff: File system watcher is not ready"),
                        retryable: true,
                    })
                } else {
                    Ok(42u32)
                }
            },
            |_id| {},
        )
        .expect("transient watcher failure must retry to success within budget");
        assert_eq!(value, 42);
        assert_eq!(attempts, 2);
        assert!(waits >= 2, "waits={waits}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "seam retry overshot its budget: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn w34_watch_succeeds_through_public_api_without_wait_ready() {
        let base = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("cache/w34-index-tests/fff-watch-public");
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.rs"), "x").unwrap();
        let storage = StoragePaths::new(base.join("storage"));
        let index = FffIndex::open(&root, &storage).unwrap();
        let started = Instant::now();
        let handle = index.watch().expect("watch must succeed within budget");
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "watch exceeded the registration budget: {:?}",
            started.elapsed()
        );
        drop(handle);
        index.close().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }
}
