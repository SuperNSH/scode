#[path = "alloc_tracker.rs"]
mod alloc_tracker;
mod variants;

use alloc_tracker::{AllocDelta, snapshot};
use scode_app::{App, AppConfig, AppEvent, DirtyPolicy, TrustDecision};
use scode_index::{FileIndex, IgnoreIndex, StoragePaths};
use scode_workspace::watch::{FsEvent, FsEventKind, IgnoreSet, WatchEvent, Watcher, coalesce};
use scode_workspace::{Encoding, FileSystem as _, FsyncPolicy, LocalFs, WriteOptions};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[global_allocator]
static GLOBAL: alloc_tracker::CountingAllocator = alloc_tracker::CountingAllocator;

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn quantile(samples: &[f64], q: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let idx = ((samples.len() - 1) as f64 * q).round() as usize;
    sorted[idx.min(samples.len() - 1)]
}

struct Acc {
    samples: Vec<f64>,
    allocs: u64,
    bytes: u64,
}

impl Acc {
    fn new() -> Self {
        Self {
            samples: Vec::new(),
            allocs: 0,
            bytes: 0,
        }
    }

    fn push(&mut self, sample_ms: f64, delta: &AllocDelta) {
        self.samples.push(sample_ms);
        self.allocs += delta.alloc_count as u64;
        self.bytes += delta.bytes_allocated as u64;
    }

    fn report(&self, name: &str, extra: &str) {
        let n = self.samples.len();
        let (ao, bo) = if n > 0 {
            (
                self.allocs as f64 / n as f64,
                self.bytes as f64 / n as f64,
            )
        } else {
            (0.0, 0.0)
        };
        println!(
            "MEASURE {name} n={n} p50={:.3} min={:.3} p95={:.3} allocs_op={ao:.1} bytes_op={bo:.0} {extra}",
            quantile(&self.samples, 0.50),
            quantile(&self.samples, 0.0),
            quantile(&self.samples, 0.95),
        );
    }
}

fn timed_one(f: impl FnOnce()) -> (f64, AllocDelta) {
    let s0 = snapshot();
    let t = Instant::now();
    f();
    (ms(t.elapsed()), AllocDelta::since(s0))
}

fn run_timed(warmup: usize, reps: usize, mut f: impl FnMut()) -> Acc {
    for _ in 0..warmup {
        f();
    }
    let mut acc = Acc::new();
    acc.samples.reserve(reps);
    for _ in 0..reps {
        let (s, d) = timed_one(&mut f);
        acc.push(s, &d);
    }
    acc
}

fn loadavg() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .map(|s| s.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
        .unwrap_or_else(|_| "unknown".to_string())
}

fn print_load(label: &str) {
    println!("LOAD {label} {}", loadavg());
}

fn home_cache() -> PathBuf {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("cache")
}

fn scratch() -> PathBuf {
    let dir = home_cache().join("w29-perf-ws-index/work");
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn fixture_root() -> PathBuf {
    if let Ok(p) = std::env::var("W29_FIXTURE") {
        if !p.is_empty() {
            return PathBuf::from(p).canonicalize().expect("fixture canonicalize");
        }
    }
    home_cache()
        .join("w6-bench-fixtures/index-100000-tree")
        .canonicalize()
        .expect("fixture canonicalize")
}

fn std_count(root: &Path) -> (usize, usize) {
    let mut files = 0usize;
    let mut dirs = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in rd.flatten() {
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            if is_dir {
                dirs += 1;
                stack.push(entry.path());
            } else {
                files += 1;
            }
        }
    }
    (files, dirs)
}

fn collect_paths(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(101_102);
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in rd.flatten() {
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            let path = entry.path();
            if is_dir {
                stack.push(path.clone());
            }
            out.push(path);
        }
    }
    out
}

struct CountShared {
    files: AtomicUsize,
    dirs: AtomicUsize,
}

struct CountVisitor {
    shared: Arc<CountShared>,
}

impl ignore::ParallelVisitor for CountVisitor {
    fn visit(&mut self, entry: Result<ignore::DirEntry, ignore::Error>) -> ignore::WalkState {
        let Ok(entry) = entry else {
            return ignore::WalkState::Continue;
        };
        if entry.depth() == 0 {
            return ignore::WalkState::Continue;
        }
        let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
        if is_dir {
            self.shared.dirs.fetch_add(1, Ordering::Relaxed);
        } else {
            self.shared.files.fetch_add(1, Ordering::Relaxed);
        }
        ignore::WalkState::Continue
    }
}

struct CountBuilder {
    shared: Arc<CountShared>,
}

impl<'s> ignore::ParallelVisitorBuilder<'s> for CountBuilder {
    fn build(&mut self) -> Box<dyn ignore::ParallelVisitor + 's> {
        Box::new(CountVisitor {
            shared: Arc::clone(&self.shared),
        })
    }
}

fn ignore_count(root: &Path, threads: usize, use_gitignore: bool) -> (usize, usize) {
    let shared = Arc::new(CountShared {
        files: AtomicUsize::new(0),
        dirs: AtomicUsize::new(0),
    });
    let walker = variants::walker_configured(root, threads, use_gitignore).build_parallel();
    let mut builder = CountBuilder {
        shared: Arc::clone(&shared),
    };
    walker.visit(&mut builder);
    (
        shared.files.load(Ordering::Relaxed),
        shared.dirs.load(Ordering::Relaxed),
    )
}

fn walks_section(root: &Path) {
    print_load("walks_before");
    let (files0, dirs0) = std_count(root);
    println!("FIXTURE files={files0} dirs={dirs0} root_dirs_incl_root={}", dirs0 + 1);
    let c_t0 = ignore_count(root, 0, true);
    let c_t1 = ignore_count(root, 1, true);
    let c_t6 = ignore_count(root, 6, true);
    let c_nogit = ignore_count(root, 0, false);
    println!("COUNTS std=({files0},{dirs0}) ignore_t0=({c_t0:?}) ignore_t1=({c_t1:?}) ignore_t6=({c_t6:?}) ignore_nogit=({c_nogit:?}) gitignore_files_present={}", collect_paths(root).iter().filter(|p| {
        p.file_name().is_some_and(|n| n == ".gitignore" || n == ".ignore" || n == ".git")
    }).count());
    assert_eq!((files0, dirs0), c_t0, "std vs ignore_t0 counts");
    assert_eq!(c_t0, c_t1, "t0 vs t1 counts");
    assert_eq!(c_t0, c_t6, "t0 vs t6 counts");
    assert_eq!(c_t0, c_nogit, "git vs nogit counts");
    for _ in 0..3 {
        std::hint::black_box(std_count(root));
        std::hint::black_box(ignore_count(root, 0, true));
        std::hint::black_box(ignore_count(root, 1, true));
        std::hint::black_box(ignore_count(root, 6, true));
        std::hint::black_box(ignore_count(root, 0, false));
    }
    let mut a_std = Acc::new();
    let mut a_t0 = Acc::new();
    let mut a_t1 = Acc::new();
    let mut a_t6 = Acc::new();
    let mut a_nogit = Acc::new();
    for _ in 0..30 {
        let (s, d) = timed_one(|| {
            std::hint::black_box(std_count(root));
        });
        a_std.push(s, &d);
        let (s, d) = timed_one(|| {
            std::hint::black_box(ignore_count(root, 0, true));
        });
        a_t0.push(s, &d);
        let (s, d) = timed_one(|| {
            std::hint::black_box(ignore_count(root, 0, false));
        });
        a_nogit.push(s, &d);
        let (s, d) = timed_one(|| {
            std::hint::black_box(ignore_count(root, 6, true));
        });
        a_t6.push(s, &d);
        let (s, d) = timed_one(|| {
            std::hint::black_box(ignore_count(root, 1, true));
        });
        a_t1.push(s, &d);
    }
    a_std.report("walk_std_count_only", "unit=ms per full 100k tree walk, single-thread read_dir stack, no metadata");
    a_t0.report("walk_ignore_count_threads0_git", "unit=ms, ignore parallel threads=0 gitignore on");
    a_nogit.report("walk_ignore_count_threads0_nogit", "unit=ms, ignore parallel threads=0 gitignore off");
    a_t6.report("walk_ignore_count_threads6_git", "unit=ms, ignore parallel threads=6 gitignore on");
    a_t1.report("walk_ignore_count_threads1_git", "unit=ms, ignore parallel threads=1 gitignore on");
    print_load("walks_after");
}

fn collect_section(root: &Path) {
    print_load("collect_before");
    {
        let b = variants::collect_boxed(root);
        let a = variants::collect_arena(root);
        let n = variants::collect_nometa(root);
        let mut bp = b.rel_paths();
        let mut ap = a.rel_paths();
        let mut np = n.rel_paths();
        bp.sort();
        ap.sort();
        np.sort();
        assert_eq!(bp, ap, "boxed vs arena rel paths");
        assert_eq!(bp, np, "boxed vs nometa rel paths");
        assert_eq!(b.total_bytes(), a.total_bytes(), "boxed vs arena bytes");
        println!(
            "COLLECT_CHECK entries={} files_bytes={} boxed_bytes0={}",
            b.entries.len(),
            b.total_bytes(),
            n.total_bytes()
        );
    }
    let mut a_boxed = Acc::new();
    let mut a_arena = Acc::new();
    let mut a_nometa = Acc::new();
    let mut live_boxed = Vec::new();
    let mut live_arena = Vec::new();
    for _ in 0..10 {
        let s0 = snapshot();
        let t = Instant::now();
        let got = variants::collect_boxed(root);
        let elapsed = ms(t.elapsed());
        let d = AllocDelta::since(s0);
        live_boxed.push(d.net_bytes as f64);
        std::hint::black_box(got.entries.len());
        a_boxed.push(elapsed, &d);
        drop(got);
        let s0 = snapshot();
        let t = Instant::now();
        let got = variants::collect_arena(root);
        let elapsed = ms(t.elapsed());
        let d = AllocDelta::since(s0);
        live_arena.push(d.net_bytes as f64);
        std::hint::black_box(got.recs.len());
        a_arena.push(elapsed, &d);
        drop(got);
        let (s, d) = timed_one(|| {
            std::hint::black_box(variants::collect_nometa(root).entries.len());
        });
        a_nometa.push(s, &d);
    }
    a_boxed.report("collect_boxed_path_metadata", "unit=ms, replica of IgnoreIndex Collector: Box<Path> per entry + entry.metadata() stat per file");
    a_arena.report("collect_arena_blob_metadata", "unit=ms, single Vec<u8> blob + (off,len,bytes,is_dir) recs + same metadata stat per file");
    a_nometa.report("collect_boxed_path_nometa", "unit=ms, Box<Path> per entry, no metadata stat");
    println!(
        "COLLECT_LIVE net_bytes_while_held boxed_p50={:.0} arena_p50={:.0}",
        quantile(&live_boxed, 0.50),
        quantile(&live_arena, 0.50)
    );
    print_load("collect_after");
}

fn filler_bytes(target: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(target);
    let mut line_no = 0usize;
    while out.len() < target {
        out.extend_from_slice(
            format!("line {line_no:06} some reasonably ordinary content here\n").as_bytes(),
        );
        line_no += 1;
    }
    out.truncate(target);
    out
}

fn fff_section(root: &Path) {
    print_load("fff_open_before");
    for rep in 0..2usize {
        let storage = StoragePaths::new(scratch().join(format!("fff-warm-{rep}")));
        let _ = std::fs::remove_dir_all(storage.root());
        let (index, _) = scode_index::open_best(root, &storage).expect("warm open_best");
        let s = index.wait_ready(Duration::from_secs(120)).expect("warm wait");
        std::hint::black_box(s.files);
        drop(index);
        let _ = std::fs::remove_dir_all(storage.root());
        std::thread::sleep(Duration::from_millis(200));
    }
    let mut a_open = Acc::new();
    let mut a_first = Acc::new();
    let mut a_complete = Acc::new();
    let mut a_watch = Acc::new();
    let mut first_is_complete = 0usize;
    let mut watch_failures = 0usize;
    for rep in 0..12usize {
        let storage = StoragePaths::new(scratch().join(format!("fff-open-{rep}")));
        let _ = std::fs::remove_dir_all(storage.root());
        let t0 = Instant::now();
        let s0 = snapshot();
        let (index, engine) = scode_index::open_best(root, &storage).expect("open_best");
        let d_open = AllocDelta::since(s0);
        let t_open = ms(t0.elapsed());
        assert_eq!(engine, scode_index::EngineId::Fff, "expected fff engine");
        let first_files;
        loop {
            let s = index.stats();
            if s.files > 0 {
                first_files = s.files;
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(60), "no files>0");
            std::thread::sleep(Duration::from_millis(1));
        }
        let t_first = ms(t0.elapsed());
        let s = index.wait_ready(Duration::from_secs(120)).expect("wait_ready");
        let t_complete = ms(t0.elapsed());
        assert!(s.complete && s.files > 90_000, "incomplete fff scan: {s:?}");
        if s.files == first_files {
            first_is_complete += 1;
        }
        let d_watch = AllocDelta::default();
        let t_watch;
        {
            let t = Instant::now();
            match index.watch() {
                Ok(handle) => {
                    std::hint::black_box(handle.try_recv());
                    drop(handle);
                }
                Err(e) => {
                    println!("FFF_WATCH_FAILED rep={rep} after_ms={:.1} err={e}", ms(t.elapsed()));
                    watch_failures += 1;
                }
            }
            t_watch = ms(t.elapsed());
        }
        a_open.push(t_open, &d_open);
        a_first.push(t_first, &AllocDelta::default());
        a_complete.push(t_complete, &AllocDelta::default());
        a_watch.push(t_watch, &d_watch);
        drop(index);
        let _ = std::fs::remove_dir_all(storage.root());
        std::thread::sleep(Duration::from_millis(200));
    }
    a_open.report("fff_open_best_return_fresh_storage", "unit=ms, sync part of FffIndex::open: canonicalize + full pre_count/supplement walk + 2 LMDB opens + FilePicker spawn");
    a_first.report("fff_first_stats_files_gt0", "unit=ms from open start, poll stats() every 1ms; app publishes only after open_best returns so this is bounded below by open return");
    a_complete.report("fff_open_to_complete", "unit=ms from open start to wait_ready complete (scan done)");
    a_watch.report("fff_watch_subscribe_after_ready", "unit=ms, index.watch() after scan complete (includes wait_for_watcher)");
    println!("FFF_FIRST_IS_COMPLETE {first_is_complete}/12 FFF_WATCH_FAILURES {watch_failures}/12");
    print_load("fff_open_after");
}

fn ignore_open_section(root: &Path) {
    print_load("ignore_open_before");
    for _ in 0..2 {
        let index = IgnoreIndex::open(root).expect("warm ignore open");
        let s = index.wait_ready(Duration::from_secs(120)).expect("warm wait");
        std::hint::black_box(s.files);
        drop(index);
        std::thread::sleep(Duration::from_millis(150));
    }
    let mut a_open = Acc::new();
    let mut a_first = Acc::new();
    let mut a_complete = Acc::new();
    let mut a_watch = Acc::new();
    for _ in 0..12 {
        let t0 = Instant::now();
        let s0 = snapshot();
        let index = IgnoreIndex::open(root).expect("ignore open");
        let d_open = AllocDelta::since(s0);
        let t_open = ms(t0.elapsed());
        loop {
            if index.stats().files > 0 {
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(60), "ignore no files");
            std::thread::sleep(Duration::from_millis(1));
        }
        let t_first = ms(t0.elapsed());
        let s = index.wait_ready(Duration::from_secs(120)).expect("ignore wait");
        let t_complete = ms(t0.elapsed());
        assert!(s.complete && s.files > 90_000, "incomplete ignore scan: {s:?}");
        let (t_w, d_w) = timed_one(|| {
            let handle = index.watch().expect("ignore watch");
            std::hint::black_box(handle.try_recv());
        });
        a_open.push(t_open, &d_open);
        a_first.push(t_first, &AllocDelta::default());
        a_complete.push(t_complete, &AllocDelta::default());
        a_watch.push(t_w, &d_w);
        drop(index);
        std::thread::sleep(Duration::from_millis(150));
    }
    a_open.report("ignore_open_return", "unit=ms, IgnoreIndex::open returns immediately, walk on background thread");
    a_first.report("ignore_first_stats_files_gt0", "unit=ms from open start, poll stats() every 1ms (proxy floor for publish-before-walk completion)");
    a_complete.report("ignore_open_to_complete", "unit=ms from open start to wait_ready complete");
    a_watch.report("ignore_watch_subscribe_100k", "unit=ms, debouncer recursive watch creation on 100k tree");
    print_load("ignore_open_after");
}

fn app_section(root: &Path) {
    print_load("app_before");
    for rep in 0..2usize {
        let storage = scratch().join(format!("app-warm-{rep}"));
        let _ = std::fs::remove_dir_all(&storage);
        let app = App::new(AppConfig::with_storage_root(&storage)).expect("app new");
        let proj = app.open_project(root, TrustDecision::Trusted).expect("open");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let batch = app.poll_events(Duration::from_millis(2));
            if batch.iter().any(|e| matches!(e, AppEvent::IndexReady { files, .. } if *files > 0)) {
                break;
            }
            assert!(Instant::now() < deadline, "app first rows timeout");
        }
        let _ = app.close_project(proj, DirtyPolicy::Discard);
        drop(app);
        std::thread::sleep(Duration::from_millis(300));
    }
    let mut a_openret = Acc::new();
    let mut a_first = Acc::new();
    let mut first_complete_count = 0usize;
    for rep in 0..12usize {
        let storage = scratch().join(format!("app-{rep}"));
        let _ = std::fs::remove_dir_all(&storage);
        let app = App::new(AppConfig::with_storage_root(&storage)).expect("app new");
        let t0 = Instant::now();
        let proj = app.open_project(root, TrustDecision::Trusted).expect("open");
        let t_open = ms(t0.elapsed());
        let deadline = Instant::now() + Duration::from_secs(20);
        let t_first = loop {
            let batch = app.poll_events(Duration::from_millis(2));
            let mut saw_first = false;
            let mut saw_complete_same_batch = false;
            for e in &batch {
                if let AppEvent::IndexReady { files, complete, .. } = e {
                    if *files > 0 && !saw_first {
                        saw_first = true;
                    }
                    if *complete {
                        saw_complete_same_batch = true;
                    }
                }
            }
            if saw_first {
                if saw_complete_same_batch {
                    first_complete_count += 1;
                }
                break ms(t0.elapsed());
            }
            assert!(Instant::now() < deadline, "app first rows timeout");
        };
        a_openret.push(t_open, &AllocDelta::default());
        a_first.push(t_first, &AllocDelta::default());
        let _ = app.close_project(proj, DirtyPolicy::Discard);
        drop(app);
        let _ = std::fs::remove_dir_all(&storage);
        std::thread::sleep(Duration::from_millis(300));
    }
    a_openret.report("app_open_project_return", "unit=ms, App::open_project return (placeholder install, background installer thread)");
    a_first.report("app_open_to_first_rows_direct", "unit=ms, fresh storage per rep, Trusted, poll_events(2ms), first IndexReady with files>0");
    println!("APP_FIRST_IS_COMPLETE_SAME_BATCH {first_complete_count}/12");
    print_load("app_after");
}

fn quick_section(root: &Path) {
    print_load("quick_before");
    let queries = [
        "main rs",
        "config",
        "mod",
        "lib",
        "readme",
        "",
        "mod_7",
        "pkg99/mod9",
        "zzzqqq",
        "util_module_7.rs",
    ];
    {
        let storage = StoragePaths::new(scratch().join("quick-fff"));
        let _ = std::fs::remove_dir_all(storage.root());
        let (index, engine) = scode_index::open_best(root, &storage).expect("fff quick open");
        let s = index.wait_ready(Duration::from_secs(120)).expect("fff quick wait");
        println!("QUICK_FFF engine={engine:?} files={} dirs={} bytes={} complete={}", s.files, s.dirs, s.bytes, s.complete);
        for (i, q) in queries.iter().enumerate() {
            let hits0 = index.search_paths(q, 50).expect("warm search").len();
            if i < 5 {
                assert!(hits0 > 0, "harness query {q:?} matched nothing");
            }
            let acc = run_timed(5, 30, || {
                std::hint::black_box(index.search_paths(q, 50).expect("search").len());
            });
            acc.report(&format!("quick_fff_q{}", i), &format!("unit=ms limit=50 query={q:?} hits={hits0}"));
        }
        let mut cached = Acc::new();
        for _ in 0..20 {
            let (total, d) = timed_one(|| {
                for _ in 0..1000 {
                    std::hint::black_box(index.stats().files);
                }
            });
            cached.push(total / 1000.0, &AllocDelta {
                alloc_count: d.alloc_count / 1000,
                bytes_allocated: d.bytes_allocated / 1000,
                ..AllocDelta::default()
            });
        }
        cached.report("fff_stats_cached_per_call", "unit=ms per stats() call, 1000-call loops inside TTL, RSS read from /proc/self/status included");
        let mut refold = Acc::new();
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(260));
            let (s, d) = timed_one(|| {
                std::hint::black_box(index.stats().files);
            });
            refold.push(s, &d);
        }
        refold.report("fff_stats_refold_after_ttl", "unit=ms per stats() call after 260ms TTL expiry, O(n) dirs/bytes fold over picker slices");
        drop(index);
        let _ = std::fs::remove_dir_all(storage.root());
    }
    {
        let index = IgnoreIndex::open(root).expect("ignore quick open");
        let s = index.wait_ready(Duration::from_secs(120)).expect("ignore quick wait");
        println!("QUICK_IGNORE files={} dirs={} bytes={} complete={}", s.files, s.dirs, s.bytes, s.complete);
        for (i, q) in queries.iter().enumerate() {
            let hits0 = index.search_paths(q, 50).expect("warm search").len();
            let acc = run_timed(5, 30, || {
                std::hint::black_box(index.search_paths(q, 50).expect("search").len());
            });
            acc.report(&format!("quick_ignore_q{}", i), &format!("unit=ms limit=50 query={q:?} hits={hits0}"));
        }
        let mut stats_acc = Acc::new();
        for _ in 0..20 {
            let (total, d) = timed_one(|| {
                for _ in 0..1000 {
                    std::hint::black_box(index.stats().files);
                }
            });
            stats_acc.push(total / 1000.0, &AllocDelta {
                alloc_count: d.alloc_count / 1000,
                bytes_allocated: d.bytes_allocated / 1000,
                ..AllocDelta::default()
            });
        }
        stats_acc.report("ignore_stats_per_call", "unit=ms per stats() call, O(1) counters plus RSS read");
        drop(index);
    }
    print_load("quick_after");
}

fn save_section() {
    print_load("save_before");
    let dir = scratch().join("save-micro");
    std::fs::create_dir_all(&dir).expect("save dir");
    let path = dir.join("file.bin");
    let bytes = filler_bytes(1024 * 1024);
    let fs = LocalFs::with_trash_root(dir.join("trash"));
    for _ in 0..3 {
        for pol in [FsyncPolicy::FileDir, FsyncPolicy::FileOnly, FsyncPolicy::None] {
            fs.write_atomic(&path, &bytes, WriteOptions::new(pol)).expect("warm save");
        }
        std::fs::write(&path, &bytes).expect("warm std write");
    }
    let mut a_fd = Acc::new();
    let mut a_fo = Acc::new();
    let mut a_none = Acc::new();
    let mut a_std = Acc::new();
    for _ in 0..30 {
        let (s, d) = timed_one(|| {
            let r = fs.write_atomic(&path, &bytes, WriteOptions::new(FsyncPolicy::FileDir)).expect("save fd");
            std::hint::black_box(r.bytes_written);
        });
        a_fd.push(s, &d);
        let (s, d) = timed_one(|| {
            let r = fs.write_atomic(&path, &bytes, WriteOptions::new(FsyncPolicy::FileOnly)).expect("save fo");
            std::hint::black_box(r.bytes_written);
        });
        a_fo.push(s, &d);
        let (s, d) = timed_one(|| {
            let r = fs.write_atomic(&path, &bytes, WriteOptions::new(FsyncPolicy::None)).expect("save none");
            std::hint::black_box(r.bytes_written);
        });
        a_none.push(s, &d);
        let (s, d) = timed_one(|| {
            std::fs::write(&path, &bytes).expect("std write");
        });
        a_std.push(s, &d);
    }
    a_fd.report("save_1mib_file_dir", "unit=ms, LocalFs::write_atomic temp+write+fsync file+rename+fsync dir+hash+metadata");
    a_fo.report("save_1mib_file_only", "unit=ms, same with file fsync only");
    a_none.report("save_1mib_no_fsync", "unit=ms, same with no fsync (write+rename+hash+metadata)");
    a_std.report("save_1mib_std_write_truncate", "unit=ms, std::fs::write truncate in place, no rename fsync hash metadata");
    let mut dst = vec![0u8; 1024 * 1024];
    let memcpy_acc = run_timed(20, 300, || {
        dst.copy_from_slice(&bytes);
        std::hint::black_box(dst[12345]);
    });
    memcpy_acc.report("oracle_memcpy_1mib", "unit=ms, copy_from_slice 1MiB into reused buffer");
    assert_eq!(std::fs::metadata(&path).expect("stat").len(), 1024 * 1024);
    print_load("save_after");
}

fn detect_section() {
    print_load("detect_before");
    let utf8 = filler_bytes(1024 * 1024);
    let text = String::from_utf8_lossy(&utf8).into_owned();
    let mut utf16le = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        utf16le.extend_from_slice(&unit.to_le_bytes());
    }
    let latin1_src: Vec<u8> = "café résumé naïve über señor façade piñata jalapeño\n"
        .chars()
        .map(|c| {
            if (c as u32) < 128 {
                c as u8
            } else {
                c as u8
            }
        })
        .collect();
    let mut latin1 = Vec::with_capacity(1024 * 1024);
    while latin1.len() < 1024 * 1024 {
        latin1.extend_from_slice(&latin1_src);
    }
    latin1.truncate(1024 * 1024);
    let fixtures: [(&str, &Vec<u8>, Encoding); 3] = [
        ("utf8_1mib", &utf8, Encoding::Utf8),
        ("utf16le_2mib_of_1mib_text", &utf16le, Encoding::Utf16Le),
        ("latin1_1mib", &latin1, Encoding::Latin1),
    ];
    for (name, bytes, want) in &fixtures {
        let got = scode_workspace::detect(bytes);
        println!("DETECT_KIND {name} bytes={} got={got:?} want={want:?}", bytes.len());
        assert_eq!(got, *want, "detect kind mismatch for {name}");
        let acc = run_timed(5, 100, || {
            std::hint::black_box(scode_workspace::detect(bytes));
        });
        acc.report(&format!("detect_{name}"), "unit=ms per detect call over full buffer");
    }
    let acc = run_timed(5, 100, || {
        std::hint::black_box(std::str::from_utf8(&utf8).is_ok());
    });
    acc.report("oracle_from_utf8_1mib", "unit=ms, std::str::from_utf8 over the utf8 fixture");
    let mut dst = vec![0u8; 1024 * 1024];
    let acc = run_timed(20, 300, || {
        dst.copy_from_slice(&utf8);
        std::hint::black_box(dst[999]);
    });
    acc.report("oracle_memcpy_1mib_detect", "unit=ms, copy_from_slice 1MiB");
    print_load("detect_after");
}

fn coalesce_section() {
    print_load("coalesce_before");
    let mut b1k: Vec<FsEvent> = Vec::with_capacity(1000);
    for i in 0..500 {
        b1k.push(FsEvent::created(format!("/ws/file{i:04}.txt")));
    }
    for i in 0..500 {
        b1k.push(FsEvent::modified(format!("/ws/file{i:04}.txt")));
    }
    let mut b10k_cd: Vec<FsEvent> = Vec::with_capacity(20_000);
    for i in 0..10_000 {
        b10k_cd.push(FsEvent::created(format!("/ws/file{i:05}.txt")));
    }
    for i in 0..10_000 {
        b10k_cd.push(FsEvent::removed(format!("/ws/file{i:05}.txt")));
    }
    let mut b10k_rn: Vec<FsEvent> = Vec::with_capacity(20_000);
    for i in 0..10_000 {
        b10k_rn.push(FsEvent::renamed(format!("/ws/a{i:05}"), format!("/ws/b{i:05}")));
    }
    for i in 0..10_000 {
        b10k_rn.push(FsEvent::renamed(format!("/ws/b{i:05}"), format!("/ws/c{i:05}")));
    }
    let b10: Vec<FsEvent> = (0..10).map(|i| FsEvent::created(format!("/ws/s{i}.txt"))).collect();
    assert_eq!(coalesce(&b1k).len(), 500);
    assert_eq!(coalesce(&b10k_cd).len(), 0);
    let rn_len = coalesce(&b10k_rn).len();
    println!("COALESCE_RENAME_CHAIN_OUT_EVENTS {rn_len} for 20000 inputs (10000 chains)");
    let batches: [(&str, &Vec<FsEvent>); 4] = [
        ("batch10_created", &b10),
        ("batch1k_created_modified", &b1k),
        ("batch20k_create_delete", &b10k_cd),
        ("batch20k_rename_chains", &b10k_rn),
    ];
    for (name, batch) in batches {
        let acc = run_timed(3, 30, || {
            std::hint::black_box(coalesce(batch).len());
        });
        acc.report(
            &format!("coalesce_ws_{name}"),
            &format!("unit=ms per coalesce call, inputs={}", batch.len()),
        );
    }
    print_load("coalesce_after");
}

fn ignoreset_section(root: &Path) {
    print_load("ignoreset_before");
    let paths = collect_paths(root);
    println!("IGNORE_PATHS n={}", paths.len());
    let pat_args: Vec<String> = ["*_module_*.rs", "pkg99/*", "*.tmp"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let pub_def = IgnoreSet::new(&[]);
    let rep_def = variants::ByteIgnoreSet::new(&[]);
    let pub_pat = IgnoreSet::new(&pat_args);
    let rep_pat = variants::ByteIgnoreSet::new(&pat_args);
    for p in &paths {
        assert_eq!(pub_def.is_ignored(p), rep_def.is_ignored(p), "default mismatch {p:?}");
        assert_eq!(pub_pat.is_ignored(p), rep_pat.is_ignored(p), "pattern mismatch {p:?}");
    }
    let set3_args: Vec<String> = vec!["caf?".to_string(), "*.rs".to_string()];
    let pub3 = IgnoreSet::new(&set3_args);
    let rep3 = variants::ByteIgnoreSet::new(&set3_args);
    let mut synth: Vec<PathBuf> = [
        "caf.rs",
        "café.rs",
        "x.rs",
        "target/main.rs",
        "a/vendor/b.tmp",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    use std::os::unix::ffi::OsStringExt as _;
    synth.push(PathBuf::from(std::ffi::OsString::from_vec(vec![
        b'/', 0xFF, b'.', b'r', b's',
    ])));
    for p in &synth {
        assert_eq!(pub3.is_ignored(p), rep3.is_ignored(p), "synth mismatch {p:?}");
        assert_eq!(pub_def.is_ignored(p), rep_def.is_ignored(p), "synth default mismatch {p:?}");
    }
    let hits_def = paths.iter().filter(|p| pub_def.is_ignored(p)).count();
    let hits_pat = paths.iter().filter(|p| pub_pat.is_ignored(p)).count();
    println!("IGNORE_HITS default={hits_def} patterns={hits_pat} over {} fixture paths", paths.len());
    let mut a_pub_def = Acc::new();
    let mut a_rep_def = Acc::new();
    let mut a_pub_pat = Acc::new();
    let mut a_rep_pat = Acc::new();
    for round in 0..20 {
        let reps_pat = round < 10;
        let (s, d) = timed_one(|| {
            let mut hits = 0usize;
            for p in &paths {
                hits += usize::from(pub_def.is_ignored(p));
            }
            std::hint::black_box(hits);
        });
        a_pub_def.push(s, &d);
        let (s, d) = timed_one(|| {
            let mut hits = 0usize;
            for p in &paths {
                hits += usize::from(rep_def.is_ignored(p));
            }
            std::hint::black_box(hits);
        });
        a_rep_def.push(s, &d);
        if reps_pat {
            let (s, d) = timed_one(|| {
                let mut hits = 0usize;
                for p in &paths {
                    hits += usize::from(pub_pat.is_ignored(p));
                }
                std::hint::black_box(hits);
            });
            a_pub_pat.push(s, &d);
            let (s, d) = timed_one(|| {
                let mut hits = 0usize;
                for p in &paths {
                    hits += usize::from(rep_pat.is_ignored(p));
                }
                std::hint::black_box(hits);
            });
            a_rep_pat.push(s, &d);
        }
    }
    a_pub_def.report("ignore_ws_default_per_100k_paths", "unit=ms per full pass over all fixture paths, shipped IgnoreSet");
    a_rep_def.report("ignore_byte_default_per_100k_paths", "unit=ms per full pass, byte-name replica, differential-asserted equal");
    a_pub_pat.report("ignore_ws_patterns_per_100k_paths", "unit=ms per full pass, shipped IgnoreSet with 3 glob patterns");
    a_rep_pat.report("ignore_byte_patterns_per_100k_paths", "unit=ms per full pass, byte-glob replica with ASCII fast path");
    print_load("ignoreset_after");
}

fn watcher_start_section(root: &Path) {
    use notify::Watcher as _;
    print_load("watchstart_before");
    let tiny = scratch().join("tiny-watchstart");
    std::fs::create_dir_all(tiny.join("sub")).expect("tiny dir");
    let (_, dirs) = std_count(root);
    let a_ws = run_timed(3, 10, || {
        let w = Watcher::new(root, &[]).expect("ws watcher");
        std::hint::black_box(w.root().as_os_str().len());
    });
    a_ws.report("watcher_ws_new_recursive_100k", &format!("unit=ms, debouncer Recursive watch over {dirs} non-root dirs plus root"));
    let a_raw = run_timed(3, 10, || {
        let (tx, _rx) = std::sync::mpsc::channel::<Result<notify::Event, notify::Error>>();
        let mut w = notify::recommended_watcher(move |ev| {
            let _ = tx.send(ev);
        })
        .expect("raw watcher");
        w.watch(root, notify::RecursiveMode::Recursive).expect("raw watch");
        std::hint::black_box(1usize);
    });
    a_raw.report("watcher_raw_notify_recursive_100k", "unit=ms, notify RecommendedWatcher Recursive watch, no debouncer");
    let a_tiny = run_timed(3, 30, || {
        let w = Watcher::new(&tiny, &[]).expect("ws watcher tiny");
        std::hint::black_box(w.root().as_os_str().len());
    });
    a_tiny.report("watcher_ws_new_tiny_2dirs", "unit=ms, debouncer Recursive watch over 2-dir tree (floor)");
    print_load("watchstart_after");
}

fn latency_section() {
    print_load("latency_before");
    let tiny = scratch().join("tiny-latency");
    let _ = std::fs::remove_dir_all(&tiny);
    std::fs::create_dir_all(tiny.join("sub")).expect("tiny latency dir");
    {
        let mut w = Watcher::new(&tiny, &[]).expect("ws latency watcher");
        let mut samples = Vec::new();
        for i in 0..10 {
            let path = tiny.join(format!("lat{i}.txt"));
            let t0 = Instant::now();
            std::fs::write(&path, "x").expect("lat write");
            let found = loop {
                match w.recv_timeout(Duration::from_secs(5)).expect("ws recv") {
                    Some(WatchEvent::Batch(events)) => {
                        if events.iter().any(|e| e.path == path) {
                            break true;
                        }
                    }
                    Some(WatchEvent::RescanNeeded) => continue,
                    None => break false,
                }
            };
            assert!(found, "ws latency event lost for {path:?}");
            samples.push(ms(t0.elapsed()));
        }
        let acc = Acc {
            samples,
            allocs: 0,
            bytes: 0,
        };
        acc.report("latency_ws_watcher_create_to_batch", "unit=ms, file create to coalesced Batch, debouncer 75ms window");
    }
    {
        let index = IgnoreIndex::open(&tiny).expect("ignore latency open");
        let _ = index.wait_ready(Duration::from_secs(30)).expect("ignore latency wait");
        let acc = run_timed(2, 5, || {
            let h = index.watch().expect("ignore watch sub");
            std::hint::black_box(h.try_recv());
        });
        acc.report("ignore_watch_subscribe_tiny", "unit=ms per watch() on 3-dir tree");
        let handle = index.watch().expect("ignore latency watch");
        let mut samples = Vec::new();
        for i in 0..10 {
            let path = tiny.join(format!("il{i}.txt"));
            let t0 = Instant::now();
            std::fs::write(&path, "x").expect("lat write");
            let found = loop {
                match handle.recv_timeout(Duration::from_secs(5)) {
                    Ok(batch) => {
                        if batch.iter().any(|e| e.path == path) {
                            break true;
                        }
                    }
                    Err(e) => panic!("ignore latency recv: {e}"),
                }
            };
            assert!(found, "ignore latency event lost for {path:?}");
            samples.push(ms(t0.elapsed()));
        }
        let acc = Acc {
            samples,
            allocs: 0,
            bytes: 0,
        };
        acc.report("latency_ignore_watch_create_to_batch", "unit=ms, file create to coalesced batch: debouncer 75ms plus channel coalesce window");
        drop(handle);
        drop(index);
    }
    {
        let storage = StoragePaths::new(scratch().join("latency-fff-storage"));
        let _ = std::fs::remove_dir_all(storage.root());
        let (index, _) = scode_index::open_best(&tiny, &storage).expect("fff latency open");
        let _ = index.wait_ready(Duration::from_secs(30)).expect("fff latency wait");
        let acc = run_timed(1, 3, || {
            let h = fff_watch_retry(&*index);
            std::hint::black_box(h.try_recv());
        });
        acc.report("fff_watch_subscribe_tiny", "unit=ms per watch() on 3-dir tree after ready");
        let handle = fff_watch_retry(&*index);
        let mut samples = Vec::new();
        for i in 0..5 {
            let path = tiny.join(format!("fl{i}.txt"));
            let t0 = Instant::now();
            std::fs::write(&path, "x").expect("lat write");
            let mut found = false;
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                match handle.recv_timeout(Duration::from_millis(500)) {
                    Ok(batch) => {
                        if batch.iter().any(|e| e.path == path) {
                            found = true;
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            assert!(found, "fff latency event lost for {path:?}");
            samples.push(ms(t0.elapsed()));
        }
        let acc = Acc {
            samples,
            allocs: 0,
            bytes: 0,
        };
        acc.report("latency_fff_watch_create_to_batch", "unit=ms, file create to coalesced batch via fff watcher plus channel window");
        drop(handle);
        drop(index);
        let _ = std::fs::remove_dir_all(storage.root());
    }
    print_load("latency_after");
}

fn ctxt_switches() -> (u64, u64) {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let (mut v, mut nv) = (0u64, 0u64);
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
            v = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("nonvoluntary_ctxt_switches:") {
            nv = rest.trim().parse().unwrap_or(0);
        }
    }
    (v, nv)
}

fn vmrss_kb() -> u64 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
        }
    }
    0
}

fn task_voluntary_sum() -> u64 {
    let mut total = 0u64;
    let Ok(entries) = std::fs::read_dir("/proc/self/task") else {
        return 0;
    };
    for entry in entries.flatten() {
        let text = std::fs::read_to_string(entry.path().join("status")).unwrap_or_default();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
                total += rest.trim().parse::<u64>().unwrap_or(0);
            }
        }
    }
    total
}

fn thread_count() -> usize {
    std::fs::read_dir("/proc/self/task").map(|r| r.count()).unwrap_or(0)
}

fn idle_mode(mode: &str, root: &Path) {
    let mut keep_ws: Option<Watcher> = None;
    let mut keep_ignore: Option<IgnoreIndex> = None;
    let mut keep_handle: Option<scode_index::WatchHandle> = None;
    let mut keep_fff: Option<Box<dyn FileIndex>> = None;
    let mut keep_storage: Option<StoragePaths> = None;
    match mode {
        "idle-none" => {}
        "idle-ws" => {
            keep_ws = Some(Watcher::new(root, &[]).expect("idle ws watcher"));
        }
        "idle-ignore-watch" => {
            let index = IgnoreIndex::open(root).expect("idle ignore open");
            let _ = index.wait_ready(Duration::from_secs(120)).expect("idle ignore wait");
            keep_handle = Some(index.watch().expect("idle ignore watch"));
            keep_ignore = Some(index);
        }
        "idle-fff" | "idle-fff-watch" => {
            let storage = StoragePaths::new(scratch().join(format!("{mode}-storage")));
            let _ = std::fs::remove_dir_all(storage.root());
            let (index, _) = scode_index::open_best(root, &storage).expect("idle fff open");
            let _ = index.wait_ready(Duration::from_secs(120)).expect("idle fff wait");
            if mode == "idle-fff-watch" {
                keep_handle = Some(fff_watch_retry(&*index));
            }
            keep_storage = Some(storage);
            keep_fff = Some(index);
        }
        other => panic!("unknown idle mode {other}"),
    }
    std::thread::sleep(Duration::from_millis(200));
    let (v0, nv0) = ctxt_switches();
    let tv0 = task_voluntary_sum();
    let tc0 = thread_count();
    let r0 = vmrss_kb();
    std::thread::sleep(Duration::from_secs(10));
    let (v1, nv1) = ctxt_switches();
    let tv1 = task_voluntary_sum();
    let tc1 = thread_count();
    let r1 = vmrss_kb();
    println!("IDLE_THREADS {mode} tasks_start={tc0} tasks_end={tc1} task_voluntary_delta={}", tv1.saturating_sub(tv0));
    std::hint::black_box(&keep_ws);
    std::hint::black_box(&keep_ignore);
    std::hint::black_box(&keep_handle);
    std::hint::black_box(&keep_fff);
    println!(
        "IDLE {mode} voluntary_delta={} nonvoluntary_delta={} rss_start_kb={r0} rss_end_kb={r1} loadavg={}",
        v1.saturating_sub(v0),
        nv1.saturating_sub(nv0),
        loadavg()
    );
    drop(keep_handle);
    drop(keep_ignore);
    drop(keep_ws);
    drop(keep_fff);
    if let Some(storage) = &keep_storage {
        let _ = std::fs::remove_dir_all(storage.root());
    }
}

fn fff_watch_retry(index: &dyn FileIndex) -> scode_index::WatchHandle {
    let mut last_err = None;
    for _ in 0..4 {
        match index.watch() {
            Ok(h) => return h,
            Err(e) => {
                last_err = Some(e);
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
    panic!("fff watch retry exhausted: {last_err:?}");
}

fn extras_section(root: &Path) {
    print_load("extras_before");
    let latin1_src: Vec<u8> = "café résumé naïve über señor façade piñata jalapeño\n"
        .chars()
        .map(|c| c as u32 as u8)
        .collect();
    let mut latin1 = Vec::with_capacity(1024 * 1024);
    while latin1.len() < 1024 * 1024 {
        latin1.extend_from_slice(&latin1_src);
    }
    latin1.truncate(1024 * 1024);
    for (label, size, reps) in [
        ("4kib", 4096usize, 100usize),
        ("64kib", 65536, 100),
        ("256kib", 262144, 50),
        ("1mib", 1048576, 30),
    ] {
        let slice = &latin1[..size];
        let kind = scode_workspace::detect(slice);
        let acc = run_timed(5, reps, || {
            std::hint::black_box(scode_workspace::detect(slice));
        });
        acc.report(
            &format!("detect_latin1_{label}"),
            &format!("unit=ms per detect on latin1 prefix kind={kind:?}"),
        );
    }
    let filler = filler_bytes(1024 * 1024);
    let acc = run_timed(20, 300, || {
        std::hint::black_box(scode_workspace::hash_bytes(&filler));
    });
    acc.report("hash_bytes_1mib", "unit=ms, scode_workspace::hash_bytes over 1MiB");
    {
        let index = IgnoreIndex::open(root).expect("extras ignore open");
        let _ = index.wait_ready(Duration::from_secs(120)).expect("extras ignore wait");
        let probe_path = root.join("pkg0/mod0/main_module_0.rs");
        let base = run_timed(5, 30, || {
            index.record_open(&probe_path);
        });
        base.report("ignore_record_open_idle", "unit=ms per record_open on ready IgnoreIndex");
        let shared: Arc<IgnoreIndex> = Arc::new(index);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker = {
            let shared = Arc::clone(&shared);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::hint::black_box(
                        shared.search_paths("main rs", 50).expect("bg search").len(),
                    );
                }
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        let contended = run_timed(0, 20, || {
            shared.record_open(&probe_path);
        });
        stop.store(true, Ordering::Relaxed);
        let _ = worker.join();
        contended.report(
            "ignore_record_open_during_search",
            "unit=ms per record_open while background thread loops search_paths main rs",
        );
        drop(shared);
    }
    {
        let storage = StoragePaths::new(scratch().join("extras-fff-retry"));
        let _ = std::fs::remove_dir_all(storage.root());
        let (boxed, _) = scode_index::open_best(root, &storage).expect("extras fff open");
        let index: Arc<dyn FileIndex> = Arc::from(boxed);
        let _ = index.wait_ready(Duration::from_secs(120)).expect("extras fff wait");
        let probe_path = root.join("pkg0/mod0/main_module_0.rs");
        let base = run_timed(3, 20, || {
            index.record_open(&probe_path);
        });
        base.report("fff_record_open_idle", "unit=ms per record_open on ready FffIndex");
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker = {
            let shared = Arc::clone(&index);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::hint::black_box(
                        shared.search_paths("main rs", 50).expect("bg search").len(),
                    );
                }
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        let contended = run_timed(0, 20, || {
            index.record_open(&probe_path);
        });
        stop.store(true, Ordering::Relaxed);
        let _ = worker.join();
        contended.report(
            "fff_record_open_during_search",
            "unit=ms per record_open while background thread loops search_paths main rs",
        );
        let t0 = Instant::now();
        let mut attempts = 0usize;
        let handle = loop {
            attempts += 1;
            match index.watch() {
                Ok(h) => break h,
                Err(e) => {
                    println!("FFF_RETRY attempt={attempts} elapsed_ms={:.1} err={e}", ms(t0.elapsed()));
                    assert!(t0.elapsed() < Duration::from_secs(60), "watch retry deadline");
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        };
        println!(
            "FFF_WATCH_RETRY_SUCCESS attempts={attempts} total_ms={:.1}",
            ms(t0.elapsed())
        );
        drop(handle);
        drop(index);
        let _ = std::fs::remove_dir_all(storage.root());
    }
    print_load("extras_after");
}
fn section(name: &str, root: &Path) {
    match name {
        "walks" => walks_section(root),
        "collect" => collect_section(root),
        "fff" => fff_section(root),
        "ignore" => ignore_open_section(root),
        "app" => app_section(root),
        "quick" => quick_section(root),
        "save" => save_section(),
        "detect" => detect_section(),
        "extras" => extras_section(root),
        "coalesce" => coalesce_section(),
        "ignoreset" => ignoreset_section(root),
        "watchstart" => watcher_start_section(root),
        "latency" => latency_section(),
        _ => panic!("unknown section {name}"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("all");
    let root = fixture_root();
    println!("START mode={mode} fixture={} loadavg={}", root.display(), loadavg());
    if let Some(idle) = mode.strip_prefix("idle-") {
        let full = format!("idle-{idle}");
        idle_mode(&full, &root);
        return;
    }
    if mode == "all" {
        for name in [
            "walks",
            "collect",
            "fff",
            "ignore",
            "app",
            "quick",
            "save",
            "detect",
            "extras",
            "coalesce",
            "ignoreset",
            "watchstart",
            "latency",
        ] {
            section(name, &root);
        }
    } else {
        let names: HashSet<&str> = [
            "walks",
            "collect",
            "fff",
            "ignore",
            "app",
            "quick",
            "save",
            "detect",
            "extras",
            "coalesce",
            "ignoreset",
            "watchstart",
            "latency",
        ]
        .into_iter()
        .collect();
        assert!(names.contains(mode), "unknown mode {mode}");
        section(mode, &root);
    }
    println!("END mode={mode} loadavg={}", loadavg());
    std::hint::black_box(FsEventKind::Created);
}