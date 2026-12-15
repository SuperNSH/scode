//! Divan benchmarks for `scode-search` budgets (PRD 090 §5,
//! PRD 050 §6, PRD 010 F-03, PRD 100 §2/§4).
//!
//! Fixtures are generated once per bench process under
//! `$HOME/cache/w6-search-fixtures` (never `/tmp`): a 100k-file
//! tree of ~1 KiB mixed-language files, a 10k-file Rust tree for
//! structural search, and a 100 MB single-line file. Each bench
//! fn also takes internal samples and prints
//! `BENCH_PCT <name> n=.. p50=..ms p95=..ms` lines (the divan
//! aggregate time is the sum of the internal repetitions); the
//! report table in `research/notes/W6-search.md` quotes those
//! printed percentiles verbatim.

use scode_search::{
    CancelToken, Case, FileMatch, MatchSink, PaletteMatcher, StructuralMatch, StructuralQuery,
    StructuralSink, TextQuery, search_structural, search_text,
};
use scode_syntax::Registry;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

fn main() {
    divan::main();
}

fn cache_root() -> PathBuf {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() => PathBuf::from(home).join("cache/w6-search-fixtures"),
        _ => std::env::temp_dir().join("scode-search-bench-fixtures"),
    }
}

fn ensure_100k() -> PathBuf {
    let root = cache_root().join("bench-100k");
    let marker = root.join(".complete-100k");
    if marker.exists() {
        return root;
    }
    let _ = std::fs::remove_dir_all(&root);
    let exts = ["rs", "py", "txt"];
    for d in 0..100 {
        for m in 0..10 {
            let dir = root.join(format!("pkg{d}/mod{m}"));
            std::fs::create_dir_all(&dir).expect("fixture dir");
            for f in 0..100 {
                let mut content = format!("// fixture pkg{d} mod{m} file {f}\n");
                for line in 0..16 {
                    content.push_str(&format!(
                        "ordinary text line {line} with some words to fill the file body\n"
                    ));
                }
                if f % 10 == 0 {
                    content.push_str("fn main() { work(); }\n");
                }
                content.push_str("needle_target_line\n");
                let name = format!("module_{f}.{}", exts[f % 3]);
                std::fs::write(dir.join(name), content).expect("fixture file");
            }
        }
    }
    std::fs::write(&marker, "100000\n").expect("marker");
    root
}

/// Worst-case 100k fixture (W9 M5): same layout as `ensure_100k`
/// but no needle-dense `fn main` lines; the unique needle sits in
/// the last file of the last directory (`pkg99/mod9`).
fn ensure_100k_worst() -> PathBuf {
    let root = cache_root().join("bench-100k-worst");
    let marker = root.join(".complete-100k-worst");
    if marker.exists() {
        return root;
    }
    let _ = std::fs::remove_dir_all(&root);
    let exts = ["rs", "py", "txt"];
    for d in 0..100 {
        for m in 0..10 {
            let dir = root.join(format!("pkg{d}/mod{m}"));
            std::fs::create_dir_all(&dir).expect("fixture dir");
            for f in 0..100 {
                let mut content = format!("// fixture pkg{d} mod{m} file {f}\n");
                for line in 0..16 {
                    content.push_str(&format!(
                        "ordinary text line {line} with some words to fill the file body\n"
                    ));
                }
                if d == 99 && m == 9 && f == 99 {
                    content.push_str("unique_needle_worst_line\n");
                }
                let name = format!("module_{f}.{}", exts[f % 3]);
                std::fs::write(dir.join(name), content).expect("fixture file");
            }
        }
    }
    std::fs::write(&marker, "100000\n").expect("marker");
    root
}

fn ensure_10k_structural() -> PathBuf {
    let root = cache_root().join("bench-structural-10k");
    let marker = root.join(".complete-10k");
    if marker.exists() {
        return root;
    }
    let _ = std::fs::remove_dir_all(&root);
    for d in 0..100 {
        let dir = root.join(format!("src{d}"));
        std::fs::create_dir_all(&dir).expect("fixture dir");
        for f in 0..100 {
            let i = d * 100 + f;
            let content = format!(
                "pub fn handle_{i}(x: i32) -> i32 {{\n    let y = x + {i};\n    println!(\"{{}}\", y);\n    y\n}}\nfn helper_{i}() {{\n    let z = {i};\n    z\n}}\n"
            );
            std::fs::write(dir.join(format!("mod_{f}.rs")), content).expect("fixture file");
        }
    }
    std::fs::write(&marker, "10000\n").expect("marker");
    root
}

fn ensure_100mb() -> PathBuf {
    let root = cache_root().join("bench-100mb");
    let marker = root.join(".complete-100mb");
    let file = root.join("single-line.txt");
    if marker.exists() && file.exists() {
        return file;
    }
    std::fs::create_dir_all(&root).expect("fixture dir");
    let mut data = Vec::with_capacity(100 * 1024 * 1024 + 16);
    data.extend_from_slice(b"needle");
    data.resize(100 * 1024 * 1024, b'a');
    std::fs::write(&file, &data).expect("100mb fixture");
    std::fs::write(&marker, "done\n").expect("marker");
    file
}

fn print_pct(label: &str, mut samples: Vec<Duration>) {
    if samples.is_empty() {
        eprintln!("BENCH_PCT {label} n=0");
        return;
    }
    samples.sort();
    let pick = |q: f64| {
        let idx = ((samples.len() - 1) as f64 * q).round() as usize;
        samples[idx.min(samples.len() - 1)].as_secs_f64() * 1e3
    };
    let max = samples.last().map_or(0.0, |d| d.as_secs_f64() * 1e3);
    eprintln!(
        "BENCH_PCT {label} n={} p50={:.3}ms p95={:.3}ms max={:.3}ms",
        samples.len(),
        pick(0.50),
        pick(0.95),
        max
    );
}

#[derive(Default)]
struct CountingSink {
    matches: usize,
    files: usize,
}

impl MatchSink for CountingSink {
    fn on_file(&mut self, _p: &Path) -> bool {
        self.files += 1;
        true
    }
    fn on_match(&mut self, _m: &FileMatch) -> bool {
        self.matches += 1;
        true
    }
    fn on_file_done(&mut self, _p: &Path, _m: &[FileMatch]) {}
}

struct FirstSink {
    started: Instant,
    first: Option<Duration>,
}

impl MatchSink for FirstSink {
    fn on_file(&mut self, _p: &Path) -> bool {
        true
    }
    fn on_match(&mut self, _m: &FileMatch) -> bool {
        if self.first.is_none() {
            self.first = Some(self.started.elapsed());
        }
        false
    }
    fn on_file_done(&mut self, _p: &Path, _m: &[FileMatch]) {}
}

#[derive(Default)]
struct CountingStructuralSink {
    matches: usize,
}

impl StructuralSink for CountingStructuralSink {
    fn on_file(&mut self, _p: &Path) -> bool {
        true
    }
    fn on_match(&mut self, _m: &StructuralMatch) -> bool {
        self.matches += 1;
        true
    }
    fn on_file_done(&mut self, _p: &Path, _m: &[StructuralMatch]) {}
}

struct FirstStructuralSink {
    started: Instant,
    first: Option<Duration>,
}

impl StructuralSink for FirstStructuralSink {
    fn on_file(&mut self, _p: &Path) -> bool {
        true
    }
    fn on_match(&mut self, _m: &StructuralMatch) -> bool {
        if self.first.is_none() {
            self.first = Some(self.started.elapsed());
        }
        false
    }
    fn on_file_done(&mut self, _p: &Path, _m: &[StructuralMatch]) {}
}

fn bench_registry() -> (Registry, scode_syntax::LanguageId) {
    let mut reg = Registry::new();
    for spec in scode_languages::builtin_packs().expect("packs") {
        let (pack, _) = scode_syntax::Pack::compile(spec).expect("compile");
        reg.register(pack).expect("register");
    }
    let rust = reg.by_name("rust").expect("rust");
    (reg, rust)
}

fn literal_query(pattern: &str) -> TextQuery {
    TextQuery {
        pattern: pattern.to_string(),
        case: Case::Sensitive,
        max_results: usize::MAX,
        ..TextQuery::default()
    }
}

/// Time to first `on_match` on the 100k tree (cold walker each
/// run; the OS page cache is warm after fixture generation).
/// Budget: p50 <= 400 ms, p95 <= 1.5 s (PRD 100 §2).
#[divan::bench(sample_count = 3, sample_size = 1)]
fn search_text_100k_first_results() {
    let root = ensure_100k();
    let mut samples = Vec::new();
    for _ in 0..7 {
        let started = Instant::now();
        let mut sink = FirstSink {
            started,
            first: None,
        };
        let report = search_text(
            None,
            &root,
            &literal_query("fn main"),
            &mut sink,
            &CancelToken::new(),
            0,
        )
        .expect("search");
        let _ = report;
        samples.push(sink.first.unwrap_or_else(|| started.elapsed()));
    }
    print_pct("search_text_100k_first_results", samples);
}

/// Worst-case time to first result (W9 M5): unique needle in the
/// last file of 100k. Budget: p50 <= 400 ms, p95 <= 1.5 s
/// (PRD 100 §2). Walker path (no index supplied).
#[divan::bench(sample_count = 3, sample_size = 1)]
fn search_text_100k_worst_first_results() {
    let root = ensure_100k_worst();
    let mut samples = Vec::new();
    for _ in 0..7 {
        let started = Instant::now();
        let mut sink = FirstSink {
            started,
            first: None,
        };
        let report = search_text(
            None,
            &root,
            &literal_query("unique_needle_worst"),
            &mut sink,
            &CancelToken::new(),
            0,
        )
        .expect("search");
        assert_eq!(report.matches, 1, "unique needle must be found");
        samples.push(sink.first.unwrap_or_else(|| started.elapsed()));
    }
    print_pct("search_text_100k_worst_first_results", samples);
}

/// Worst-case time to first result on the index path (W9 M5):
/// same fixture, paths supplied by an `IgnoreIndex` built once;
/// exercises the candidate prefilter for literal queries.
#[divan::bench(sample_count = 3, sample_size = 1)]
fn search_text_100k_worst_index_first_results() {
    use scode_index::FileIndex as _;
    let root = ensure_100k_worst();
    static INDEX: OnceLock<scode_index::IgnoreIndex> = OnceLock::new();
    let index = INDEX.get_or_init(|| {
        let idx = scode_index::IgnoreIndex::open(&root).expect("index fixture");
        let _ = idx
            .wait_ready(Duration::from_secs(60))
            .expect("index ready");
        idx
    });
    let mut samples = Vec::new();
    for _ in 0..7 {
        let started = Instant::now();
        let mut sink = FirstSink {
            started,
            first: None,
        };
        let report = search_text(
            Some(index),
            &root,
            &literal_query("unique_needle_worst"),
            &mut sink,
            &CancelToken::new(),
            0,
        )
        .expect("search");
        assert_eq!(report.matches, 1, "unique needle must be found");
        samples.push(sink.first.unwrap_or_else(|| started.elapsed()));
    }
    print_pct("search_text_100k_worst_index_first_results", samples);
}

/// Full literal scan of the 100k tree. Report only (no budget);
/// the regex variant is measured in the next bench.
#[divan::bench(sample_count = 3, sample_size = 1)]
fn search_text_100k_full() {
    let root = ensure_100k();
    let mut samples = Vec::new();
    for _ in 0..3 {
        let mut sink = CountingSink::default();
        let report = search_text(
            None,
            &root,
            &literal_query("fn main"),
            &mut sink,
            &CancelToken::new(),
            0,
        )
        .expect("search");
        eprintln!(
            "BENCH_FULL search_text_100k_full files={} matches={}",
            report.files, sink.matches
        );
        samples.push(report.elapsed);
    }
    print_pct("search_text_100k_full", samples);
}

/// Full regex scan of the 100k tree (`fn\s+\w+\(`). Report only.
#[divan::bench(sample_count = 3, sample_size = 1)]
fn search_text_100k_full_regex() {
    let root = ensure_100k();
    let mut samples = Vec::new();
    let q = TextQuery {
        pattern: r"fn\s+\w+\(".to_string(),
        case: Case::Sensitive,
        is_regex: true,
        max_results: usize::MAX,
        ..TextQuery::default()
    };
    for _ in 0..3 {
        let mut sink = CountingSink::default();
        let report =
            search_text(None, &root, &q, &mut sink, &CancelToken::new(), 0).expect("search");
        eprintln!(
            "BENCH_FULL search_text_100k_full_regex files={} matches={}",
            report.files, sink.matches
        );
        samples.push(report.elapsed);
    }
    print_pct("search_text_100k_full_regex", samples);
}

/// Time to first structural match on the 10k Rust tree.
/// Budget: p95 <= 300 ms (PRD 100 §2).
#[divan::bench(sample_count = 3, sample_size = 1)]
fn search_structural_10k_first_results() {
    let root = ensure_10k_structural();
    let (reg, rust) = bench_registry();
    let q = StructuralQuery {
        language: rust,
        pattern: "fn $NAME($$$ARGS) { $$$BODY }".to_string(),
        max_results: usize::MAX,
        ..StructuralQuery::default()
    };
    let mut samples = Vec::new();
    for _ in 0..7 {
        let started = Instant::now();
        let mut sink = FirstStructuralSink {
            started,
            first: None,
        };
        let _ = search_structural(None, &root, &reg, &q, &mut sink, &CancelToken::new(), 0)
            .expect("search");
        samples.push(sink.first.unwrap_or_else(|| started.elapsed()));
    }
    print_pct("search_structural_10k_first_results", samples);
}

/// Full structural scan of the 10k tree. Budget: <= 8 s.
#[divan::bench(sample_count = 3, sample_size = 1)]
fn search_structural_10k_full() {
    let root = ensure_10k_structural();
    let (reg, rust) = bench_registry();
    let q = StructuralQuery {
        language: rust,
        pattern: "fn $NAME($$$ARGS) { $$$BODY }".to_string(),
        max_results: usize::MAX,
        ..StructuralQuery::default()
    };
    let mut samples = Vec::new();
    for _ in 0..3 {
        let mut sink = CountingStructuralSink::default();
        let report = search_structural(None, &root, &reg, &q, &mut sink, &CancelToken::new(), 0)
            .expect("search");
        eprintln!(
            "BENCH_FULL search_structural_10k_full files={} matches={}",
            report.files, sink.matches
        );
        samples.push(report.elapsed);
    }
    print_pct("search_structural_10k_full", samples);
}

struct PaletteFixture {
    matcher: PaletteMatcher,
}

fn palette_fixture() -> &'static PaletteFixture {
    static FIXTURE: OnceLock<PaletteFixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let verbs = [
            "format", "toggle", "search", "open", "close", "save", "find", "replace",
        ];
        let objects = [
            "document", "terminal", "settings", "files", "symbols", "problems", "outline", "debug",
        ];
        let mut owned: Vec<String> = Vec::with_capacity(10_000);
        for i in 0..10_000 {
            owned.push(format!(
                "{} {} {}",
                verbs[i % verbs.len()],
                objects[(i / verbs.len()) % objects.len()],
                i % 97
            ));
        }
        // Leak the owned strings: the matcher copies them into
        // boxed storage at construction, and the fixture lives
        // for the whole bench process anyway.
        let owned_static: &'static [Box<str>] = Box::leak(
            owned
                .into_iter()
                .map(String::into_boxed_str)
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );
        let refs: Vec<&'static str> = owned_static.iter().map(|b| &**b).collect();
        let leaked: &'static [&'static str] = Box::leak(refs.into_boxed_slice());
        PaletteFixture {
            matcher: PaletteMatcher::new(leaked),
        }
    })
}

/// Palette query latency over 10k command strings.
/// Budget: <= 16 ms per keystroke p95 (PRD 010 F-03).
#[divan::bench(sample_count = 5, sample_size = 1)]
fn palette_10k_entries() {
    let fixture = palette_fixture();
    let queries = ["format document", "fd", "toggle", "search files", "open"];
    let mut samples: Vec<Duration> = Vec::new();
    let results = Arc::new(Mutex::new(0usize));
    for _ in 0..20 {
        for q in queries {
            let started = Instant::now();
            let hits = fixture.matcher.match_query(q, 20);
            samples.push(started.elapsed());
            *results.lock().expect("lock") += hits.len();
        }
    }
    eprintln!("BENCH_PALETTE total_hits={}", results.lock().expect("lock"));
    print_pct("palette_10k_entries", samples);
}

struct StartedSink {
    flag: Arc<AtomicBool>,
}

impl MatchSink for StartedSink {
    fn on_file(&mut self, _p: &Path) -> bool {
        self.flag.store(true, Ordering::Release);
        true
    }
    fn on_match(&mut self, _m: &FileMatch) -> bool {
        true
    }
    fn on_file_done(&mut self, _p: &Path, _m: &[FileMatch]) {}
}

/// Esc-cancel latency on the 100 MB single-line file: cancel
/// once the search thread is running, measure to join.
/// Budget: <= 50 ms; no worker alive after 200 ms. The file is
/// skipped by the > 5 MiB policy before scanning (see the
/// integration test for the mid-scan variant).
#[divan::bench(sample_count = 3, sample_size = 1)]
fn cancel_latency_100mb_single_line() {
    let file = ensure_100mb();
    let root = file.parent().expect("fixture dir").to_path_buf();
    let mut samples = Vec::new();
    for _ in 0..5 {
        let token = CancelToken::new();
        let flag = Arc::new(AtomicBool::new(false));
        let flag2 = Arc::clone(&flag);
        let token2 = token.clone();
        let root2 = root.clone();
        let handle = std::thread::spawn(move || {
            let mut sink = StartedSink { flag: flag2 };
            search_text(
                None,
                &root2,
                &literal_query("needle"),
                &mut sink,
                &token2,
                4,
            )
            .expect("search")
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !flag.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_micros(100));
        }
        let cancelled_at = Instant::now();
        token.cancel();
        let _report = handle.join().expect("search thread");
        samples.push(cancelled_at.elapsed());
    }
    print_pct("cancel_latency_100mb_single_line", samples);
}
