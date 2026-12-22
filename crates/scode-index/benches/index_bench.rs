//! Divan benchmarks for `scode-index` budgets (ADR-0010 / PRD 090 §13):
//! `index_100k_warm` (<=2 s), `quick_open_100k_warm` (p95 <=50 ms),
//! `quick_open_ignore_100k` (p95 <150 ms viability), `rss_200k`
//! (<=80 MB overhead; also an ignored test in `tests/rss.rs`).
//! Fixtures are generated once per bench process under
//! `$HOME/cache/w5-index-fixtures` (never `/tmp`). The fff engine here
//! always runs with mmap/content caches disabled
//! (`enable_mmap_cache=false`, `enable_content_indexing=false`,
//! `ContentCacheBudget::zero()`), matching the shipped wrapper.

#[cfg(feature = "fff")]
use scode_index::{FffIndex, StoragePaths};
use scode_index::{FileIndex, IgnoreIndex};
use std::path::PathBuf;
#[cfg(feature = "fff")]
use std::sync::atomic::AtomicU64;
#[cfg(feature = "fff")]
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

fn main() {
    divan::main();
}

const VOCAB: [&str; 10] = [
    "main", "lib", "config", "mod", "util", "parser", "index", "search", "buffer", "token",
];
const QUERIES: [&str; 4] = ["main rs", "config", "mod", "lib"];

fn cache_root() -> PathBuf {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() => PathBuf::from(home).join("cache/w5-index-fixtures"),
        _ => std::env::temp_dir().join("scode-index-bench-fixtures"),
    }
}

fn ensure_100k() -> PathBuf {
    let root = cache_root().join("bench-100k");
    let marker = root.join(".complete-100k");
    if marker.exists() {
        return root;
    }
    let _ = std::fs::remove_dir_all(&root);
    for d in 0..100 {
        for m in 0..10 {
            let dir = root.join(format!("pkg{d}/mod{m}"));
            std::fs::create_dir_all(&dir).expect("fixture dir");
            for f in 0..100 {
                let name = format!("{}_module_{f}.rs", VOCAB[f % VOCAB.len()]);
                std::fs::write(dir.join(name), "// fixture\n").expect("fixture file");
            }
        }
    }
    std::fs::write(&marker, "100000\n").expect("marker");
    root
}

#[cfg(feature = "fff")]
fn ensure_200k() -> PathBuf {
    let root = cache_root().join("rss-200k");
    let marker = root.join(".complete-200k");
    if marker.exists() {
        return root;
    }
    let _ = std::fs::remove_dir_all(&root);
    for d in 0..200 {
        for m in 0..10 {
            let dir = root.join(format!("pkg{d}/src{m}"));
            std::fs::create_dir_all(&dir).expect("fixture dir");
            for f in 0..100 {
                std::fs::write(dir.join(format!("module_{f}.rs")), "// fixture\n")
                    .expect("fixture file");
            }
        }
    }
    std::fs::write(&marker, "200000\n").expect("marker");
    root
}

#[cfg(feature = "fff")]
fn vmrss() -> u64 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
                * 1024;
        }
    }
    0
}

fn percentile(mut samples: Vec<Duration>, q: f64) -> Duration {
    if samples.is_empty() {
        return Duration::ZERO;
    }
    samples.sort();
    let idx = ((samples.len() - 1) as f64 * q).round() as usize;
    samples[idx.min(samples.len() - 1)]
}

/// L7: per-bench sample buffer. The old shared `SAMPLES`/`QUERY_COUNTER`
/// statics mixed engines into one n=120 group labelled by whichever bench
/// happened to reach 120 first (a `quick_open_ignore_100k` label printed
/// while the fff bench ran).
struct Samples {
    label: &'static str,
    durations: Vec<Duration>,
    queries: usize,
}

impl Samples {
    fn new(label: &'static str) -> Self {
        Self {
            label,
            durations: Vec::with_capacity(120),
            queries: 0,
        }
    }

    fn next_query(&mut self) -> usize {
        let i = self.queries;
        self.queries += 1;
        i
    }

    fn record(&mut self, dur: Duration) {
        self.durations.push(dur);
        if self.durations.len() >= 120 {
            let taken = std::mem::take(&mut self.durations);
            print_pct(self.label, &taken);
        }
    }

    fn report(self) {
        if !self.durations.is_empty() {
            print_pct(self.label, &self.durations);
        }
    }
}

fn print_pct(label: &str, taken: &[Duration]) {
    let sorted = taken.to_vec();
    let max_ms = sorted
        .iter()
        .max()
        .map(|d| d.as_secs_f64() * 1e3)
        .unwrap_or(0.0);
    eprintln!(
        "BENCH_PCT {label} n={} p50={:.3}ms p95={:.3}ms max={:.3}ms",
        sorted.len(),
        percentile(sorted.clone(), 0.50).as_secs_f64() * 1e3,
        percentile(sorted, 0.95).as_secs_f64() * 1e3,
        max_ms,
    );
}

#[cfg(feature = "fff")]
static FFF_QUICK: OnceLock<FffIndex> = OnceLock::new();
static IGNORE_QUICK: OnceLock<IgnoreIndex> = OnceLock::new();
#[cfg(feature = "fff")]
static RSS_INDEX: OnceLock<FffIndex> = OnceLock::new();
#[cfg(feature = "fff")]
static STORAGE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "fff")]
fn fff_quick() -> &'static FffIndex {
    FFF_QUICK.get_or_init(|| {
        let root = ensure_100k();
        let storage = StoragePaths::new(cache_root().join("bench-fff-quick-storage"));
        let _ = std::fs::remove_dir_all(storage.root());
        let index = FffIndex::open(&root, &storage).expect("open fff bench index");
        let stats = index.wait_ready(Duration::from_secs(300)).expect("wait");
        eprintln!(
            "BENCH_SETUP quick_open_100k_warm engine=fff files={} complete={} (mmap/content caches disabled)",
            stats.files, stats.complete
        );
        index
    })
}

fn ignore_quick() -> &'static IgnoreIndex {
    IGNORE_QUICK.get_or_init(|| {
        let root = ensure_100k();
        let index = IgnoreIndex::open(&root).expect("open ignore bench index");
        let stats = index.wait_ready(Duration::from_secs(300)).expect("wait");
        eprintln!(
            "BENCH_SETUP quick_open_ignore_100k engine=ignore files={} complete={}",
            stats.files, stats.complete
        );
        index
    })
}

#[cfg(feature = "fff")]
#[divan::bench]
fn index_100k_warm(bencher: divan::Bencher) {
    let root = ensure_100k();
    bencher.bench_local(|| {
        let n = STORAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let storage = StoragePaths::new(cache_root().join(format!("bench-fff-warm-storage-{n}")));
        let index = FffIndex::open(&root, &storage).expect("open");
        let stats = index.wait_ready(Duration::from_secs(300)).expect("wait");
        divan::black_box(stats.files);
        index.close().expect("close");
        let _ = std::fs::remove_dir_all(storage.root());
    });
}

#[cfg(feature = "fff")]
#[divan::bench]
fn quick_open_100k_warm(bencher: divan::Bencher) {
    let index = fff_quick();
    let samples = Mutex::new(Samples::new("quick_open_100k_warm"));
    bencher.bench_local(|| {
        let query = {
            let mut s = samples.lock().expect("samples lock");
            let i = s.next_query();
            QUERIES[i % QUERIES.len()]
        };
        let start = Instant::now();
        let hits = index.search_paths(query, 50).expect("search");
        let dur = start.elapsed();
        samples.lock().expect("samples lock").record(dur);
        divan::black_box(hits.len());
    });
    samples.into_inner().expect("samples lock").report();
}

#[divan::bench]
fn quick_open_ignore_100k(bencher: divan::Bencher) {
    let index = ignore_quick();
    let samples = Mutex::new(Samples::new("quick_open_ignore_100k"));
    bencher.bench_local(|| {
        let query = {
            let mut s = samples.lock().expect("samples lock");
            let i = s.next_query();
            QUERIES[i % QUERIES.len()]
        };
        let start = Instant::now();
        let hits = index.search_paths(query, 50).expect("search");
        let dur = start.elapsed();
        samples.lock().expect("samples lock").record(dur);
        divan::black_box(hits.len());
    });
    samples.into_inner().expect("samples lock").report();
}

#[divan::bench]
fn watch_subscribe_ignore_100k(bencher: divan::Bencher) {
    // H4: subscribe cost on a 100k tree. The pre-fix polling watcher took a
    // full synchronous snapshot here (904 ms measured by the W7 review).
    let index = ignore_quick();
    bencher.bench_local(|| {
        let handle = index.watch().expect("watch");
        divan::black_box(handle.try_recv());
    });
}

#[cfg(feature = "fff")]
#[divan::bench]
fn rss_200k(bencher: divan::Bencher) {
    let index = RSS_INDEX.get_or_init(|| {
        let root = ensure_200k();
        let storage = StoragePaths::new(cache_root().join("bench-rss-200k-storage"));
        let _ = std::fs::remove_dir_all(storage.root());
        let before = vmrss();
        let index = FffIndex::open(&root, &storage).expect("open rss index");
        let stats = index.wait_ready(Duration::from_secs(600)).expect("wait");
        let _ = index.search_paths("module_42", 10).expect("search");
        let after = vmrss();
        eprintln!(
            "BENCH_RSS rss_200k files={} vmrss_before={} vmrss_after={} delta_bytes={} delta_mebibytes={:.1} (mmap/content caches disabled)",
            stats.files,
            before,
            after,
            after.saturating_sub(before),
            after.saturating_sub(before) as f64 / 1_048_576.0,
        );
        index
    });
    bencher.bench_local(|| {
        divan::black_box(index.stats().rss_bytes);
    });
}
