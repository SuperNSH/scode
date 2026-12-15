#[path = "/home/thragg/nsh/scode/crates/scode-bench/src/alloc_tracker.rs"]
mod alloc_tracker;

use alloc_tracker::{snapshot, CountingAllocator};
use scode_index::{FileIndex, IndexStats, MatchSource, PathMatch};
use scode_search::{
    CancelToken, Case, CollectSink, FileMatch, MatchSink, PaletteMatcher, StructuralMatch,
    StructuralQuery, StructuralSink, TextQuery,
};
use scode_syntax::{LanguageId, Registry};
use std::hint::black_box;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn stats_line(label: &str, mut v: Vec<f64>, allocs_per: f64, bytes_per: f64, chk: usize) -> (f64, f64, f64) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = v.len();
    let p50 = v[n / 2];
    let p95 = v[((n as f64 * 0.95) as usize).min(n - 1).max(0)];
    let min = v[0];
    println!(
        "{label} p50={p50:.4}ms p95={p95:.4}ms min={min:.4}ms n={n} allocs/op={allocs_per:.2} bytes/op={bytes_per:.0} chk={chk}"
    );
    (p50, p95, min)
}

fn bench<F: FnMut() -> usize>(label: &str, iters: usize, mut f: F) -> (f64, f64, f64) {
    for _ in 0..3 {
        black_box(f());
    }
    let snap = snapshot();
    let mut times: Vec<f64> = Vec::with_capacity(iters);
    let mut chk: usize = 0;
    for _ in 0..iters {
        let t = Instant::now();
        let r = f();
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        chk = chk.wrapping_add(black_box(r));
    }
    let d = snap.elapsed_since();
    stats_line(
        label,
        times,
        d.alloc_count as f64 / iters as f64,
        d.bytes_allocated as f64 / iters as f64,
        chk,
    )
}

fn lit(pattern: &str, case: Case) -> TextQuery {
    TextQuery {
        pattern: pattern.to_string(),
        case,
        ..TextQuery::default()
    }
}

fn single_compile(q: &TextQuery) -> usize {
    let m = q.build_matcher().expect("matcher");
    let src = if q.is_regex {
        q.pattern.clone()
    } else {
        regex::escape(&q.pattern)
    };
    let pat = if q.whole_word {
        format!(r"\b{{start-half}}(?:{src})\b{{end-half}}")
    } else {
        src
    };
    let resolved = q.case_insensitive_resolved();
    let re = regex::RegexBuilder::new(&pat)
        .case_insensitive(resolved)
        .build()
        .expect("regex");
    black_box(&m);
    1 + re.as_str().len()
}

struct CurMapper<'a> {
    source: &'a str,
    line_starts: Vec<(usize, u32)>,
    total_utf16: u32,
    cursor_byte: usize,
    cursor_utf16: u32,
}

impl<'a> CurMapper<'a> {
    fn new(source: &'a str) -> Self {
        let mut line_starts: Vec<(usize, u32)> = vec![(0, 0)];
        let mut utf16: u32 = 0;
        for (byte, ch) in source.char_indices() {
            if ch == '\n' {
                line_starts.push((byte + 1, utf16 + 1));
            }
            utf16 = utf16.saturating_add(ch.len_utf16() as u32);
        }
        Self {
            source,
            line_starts,
            total_utf16: utf16,
            cursor_byte: 0,
            cursor_utf16: 0,
        }
    }
    fn clamp(&self, mut b: usize) -> usize {
        b = b.min(self.source.len());
        while b > 0 && !self.source.is_char_boundary(b) {
            b -= 1;
        }
        b
    }
    fn utf16_len(s: &str) -> u32 {
        s.encode_utf16().count() as u32
    }
    fn line_start(&self, line: usize) -> (usize, u32) {
        self.line_starts
            .get(line)
            .copied()
            .unwrap_or((self.source.len(), self.total_utf16))
    }
    fn utf16_at(&mut self, byte_offset: usize) -> u32 {
        let clamped = self.clamp(byte_offset);
        if clamped >= self.cursor_byte {
            self.cursor_utf16 = self
                .cursor_utf16
                .saturating_add(Self::utf16_len(&self.source[self.cursor_byte..clamped]));
            self.cursor_byte = clamped;
            self.cursor_utf16
        } else {
            let idx = self
                .line_starts
                .partition_point(|(b, _)| *b <= clamped)
                .saturating_sub(1);
            let (line_byte, line_utf16) = self.line_starts[idx];
            let result = line_utf16.saturating_add(Self::utf16_len(&self.source[line_byte..clamped]));
            self.cursor_byte = clamped;
            self.cursor_utf16 = result;
            result
        }
    }
}

struct LazyMapper<'a> {
    source: &'a str,
    starts: Vec<usize>,
    cursor_byte: usize,
    cursor_utf16: u32,
}

impl<'a> LazyMapper<'a> {
    fn new(source: &'a str) -> Self {
        let mut starts: Vec<usize> = vec![0];
        for pos in memchr::memchr_iter(b'\n', source.as_bytes()) {
            starts.push(pos + 1);
        }
        Self {
            source,
            starts,
            cursor_byte: 0,
            cursor_utf16: 0,
        }
    }
    fn clamp(&self, mut b: usize) -> usize {
        b = b.min(self.source.len());
        while b > 0 && !self.source.is_char_boundary(b) {
            b -= 1;
        }
        b
    }
    fn advance(&mut self, target: usize) -> u32 {
        let target = self.clamp(target);
        if target < self.cursor_byte {
            self.cursor_byte = 0;
            self.cursor_utf16 = 0;
        }
        self.cursor_utf16 =
            self.cursor_utf16.saturating_add(self.source[self.cursor_byte..target].encode_utf16().count() as u32);
        self.cursor_byte = target;
        self.cursor_utf16
    }
    fn utf16_at(&mut self, byte_offset: usize) -> u32 {
        self.advance(byte_offset)
    }
    fn line_start(&mut self, line: usize) -> (usize, u32) {
        let byte = self.starts.get(line).copied().unwrap_or(self.source.len());
        let u = self.advance(byte);
        (byte, u)
    }
}

fn read_current(path: &Path) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    let limit = scode_search::MAX_TEXT_FILE_BYTES.saturating_add(1);
    file.by_ref().take(limit).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > scode_search::MAX_TEXT_FILE_BYTES {
        None
    } else {
        Some(buf)
    }
}

fn read_capacity(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    let cap = meta.len().min(scode_search::MAX_TEXT_FILE_BYTES) as usize;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(cap);
    let limit = scode_search::MAX_TEXT_FILE_BYTES.saturating_add(1);
    file.by_ref().take(limit).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > scode_search::MAX_TEXT_FILE_BYTES {
        None
    } else {
        Some(buf)
    }
}

struct TTSink {
    start: Instant,
    first: Option<Instant>,
    matches: Vec<FileMatch>,
    files: Vec<PathBuf>,
}

impl MatchSink for TTSink {
    fn on_file(&mut self, path: &Path) -> bool {
        self.files.push(path.to_path_buf());
        true
    }
    fn on_match(&mut self, m: &FileMatch) -> bool {
        if self.first.is_none() {
            self.first = Some(Instant::now());
        }
        self.matches.push(m.clone());
        true
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[FileMatch]) {}
}

struct FakeIndex {
    paths: Vec<PathBuf>,
}

impl FakeIndex {
    fn stats(&self) -> IndexStats {
        IndexStats {
            files: self.paths.len(),
            dirs: 0,
            bytes: 0,
            complete: true,
            capped: false,
            engine: scode_index::EngineId::Ignore,
            rss_bytes: None,
        }
    }
}

impl FileIndex for FakeIndex {
    fn wait_ready(&self, _timeout: Duration) -> scode_proto::ScodeResult<IndexStats> {
        Ok(self.stats())
    }
    fn search_paths(
        &self,
        _query: &str,
        _limit: usize,
    ) -> scode_proto::ScodeResult<Vec<PathMatch>> {
        Ok(self
            .paths
            .iter()
            .cloned()
            .map(|path| PathMatch {
                path,
                score: 1.0,
                frecency: 0,
                source: MatchSource::Ignore,
            })
            .collect())
    }
    fn watch(&self) -> scode_proto::ScodeResult<scode_index::WatchHandle> {
        Err(scode_proto::ScodeError::new(
            scode_proto::ErrorCode::Unsupported,
            "fake index has no watch",
        ))
    }
    fn record_open(&self, _path: &Path) {}
    fn stats(&self) -> IndexStats {
        self.stats()
    }
    fn reset_persistent(&self) -> scode_proto::ScodeResult<()> {
        Ok(())
    }
    fn close(self) -> scode_proto::ScodeResult<()> {
        Ok(())
    }
}

struct CancelSink {
    token: CancelToken,
    after: usize,
    seen: usize,
    cancel_at: Option<Instant>,
    matches: usize,
}

impl MatchSink for CancelSink {
    fn on_file(&mut self, _path: &Path) -> bool {
        true
    }
    fn on_match(&mut self, _m: &FileMatch) -> bool {
        self.seen += 1;
        self.matches += 1;
        if self.seen == self.after {
            self.token.cancel();
            self.cancel_at = Some(Instant::now());
        }
        true
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[FileMatch]) {}
}

struct SCollect {
    matches: Vec<StructuralMatch>,
    files: Vec<PathBuf>,
    first: Option<Instant>,
    start: Instant,
}

impl StructuralSink for SCollect {
    fn on_file(&mut self, path: &Path) -> bool {
        self.files.push(path.to_path_buf());
        true
    }
    fn on_match(&mut self, m: &StructuralMatch) -> bool {
        if self.first.is_none() {
            self.first = Some(Instant::now());
        }
        self.matches.push(m.clone());
        true
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[StructuralMatch]) {}
}

struct SCancelSink {
    token: CancelToken,
    after: usize,
    seen: usize,
    cancel_at: Option<Instant>,
    matches: usize,
}

impl StructuralSink for SCancelSink {
    fn on_file(&mut self, _path: &Path) -> bool {
        true
    }
    fn on_match(&mut self, _m: &StructuralMatch) -> bool {
        self.seen += 1;
        self.matches += 1;
        if self.seen == self.after {
            self.token.cancel();
            self.cancel_at = Some(Instant::now());
        }
        true
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[StructuralMatch]) {}
}

fn write_file(path: &Path, content: &str) {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).expect("mkdir");
    }
    std::fs::write(path, content).expect("write");
}

fn repeat_to(unit: &str, target: usize) -> String {
    let mut s = String::with_capacity(target + unit.len());
    while s.len() < target {
        s.push_str(unit);
    }
    s
}

fn ws_bench(
    label: &str,
    root: &Path,
    q: &TextQuery,
    workers: usize,
    index: Option<&dyn FileIndex>,
    iters: usize,
) -> (f64, f64, f64) {
    for _ in 0..2 {
        let mut sink = TTSink {
            start: Instant::now(),
            first: None,
            matches: Vec::new(),
            files: Vec::new(),
        };
        let _ = scode_search::search_text(index, root, q, &mut sink, &CancelToken::new(), workers)
            .expect("search");
        black_box(sink.matches.len());
    }
    let snap = snapshot();
    let mut times: Vec<f64> = Vec::with_capacity(iters);
    let mut tts: Vec<f64> = Vec::new();
    let mut n_matches: usize = 0;
    for _ in 0..iters {
        let start = Instant::now();
        let mut sink = TTSink {
            start,
            first: None,
            matches: Vec::new(),
            files: Vec::new(),
        };
        let report =
            scode_search::search_text(index, root, q, &mut sink, &CancelToken::new(), workers)
                .expect("search");
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        times.push(elapsed);
        if let Some(f) = sink.first {
            tts.push(f.duration_since(start).as_secs_f64() * 1000.0);
        }
        n_matches = report.matches;
        black_box(&sink.matches);
    }
    let d = snap.elapsed_since();
    let (p50, p95, min) = stats_line(
        label,
        times,
        d.alloc_count as f64 / iters as f64,
        d.bytes_allocated as f64 / iters as f64,
        n_matches,
    );
    if tts.is_empty() {
        println!("{label} ttfirst_ms=n/a matches={n_matches}");
    } else {
        let mut t = tts.clone();
        t.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = t.len();
        println!(
            "{label} ttfirst p50={:.4}ms p95={:.4}ms min={:.4}ms matches={n_matches} rows_per_s={:.0}",
            t[n / 2],
            t[((n as f64 * 0.95) as usize).min(n - 1)],
            t[0],
            n_matches as f64 / (p50 / 1000.0).max(1e-9)
        );
    }
    (p50, p95, min)
}

fn registry() -> (Registry, LanguageId) {
    let mut reg = Registry::new();
    for spec in scode_languages::builtin_packs().expect("packs") {
        let (pack, _w) = scode_syntax::Pack::compile(spec).expect("compile pack");
        reg.register(pack).expect("register");
    }
    let rust = reg.by_name("rust").expect("rust pack");
    (reg, rust)
}

fn struct_bench(
    label: &str,
    root: &Path,
    reg: &Registry,
    lang: LanguageId,
    pattern: &str,
    workers: usize,
    iters: usize,
) -> (f64, f64, f64) {
    let q = StructuralQuery::new(lang, pattern);
    for _ in 0..2 {
        let mut sink = SCollect {
            matches: Vec::new(),
            files: Vec::new(),
            first: None,
            start: Instant::now(),
        };
        let _ = scode_search::search_structural(
            None,
            root,
            reg,
            &q,
            &mut sink,
            &CancelToken::new(),
            workers,
        )
        .expect("structural");
        black_box(sink.matches.len());
    }
    let snap = snapshot();
    let mut times: Vec<f64> = Vec::with_capacity(iters);
    let mut tts: Vec<f64> = Vec::new();
    let mut n_matches: usize = 0;
    for _ in 0..iters {
        let start = Instant::now();
        let mut sink = SCollect {
            matches: Vec::new(),
            files: Vec::new(),
            first: None,
            start,
        };
        let report = scode_search::search_structural(
            None,
            root,
            reg,
            &q,
            &mut sink,
            &CancelToken::new(),
            workers,
        )
        .expect("structural");
        times.push(start.elapsed().as_secs_f64() * 1000.0);
        if let Some(f) = sink.first {
            tts.push(f.duration_since(start).as_secs_f64() * 1000.0);
        }
        n_matches = report.matches;
        black_box(&sink.matches);
    }
    let d = snap.elapsed_since();
    let out = stats_line(
        label,
        times,
        d.alloc_count as f64 / iters as f64,
        d.bytes_allocated as f64 / iters as f64,
        n_matches,
    );
    if !tts.is_empty() {
        let mut t = tts;
        t.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = t.len();
        println!(
            "{label} ttfirst p50={:.4}ms p95={:.4}ms matches={n_matches}",
            t[n / 2],
            t[((n as f64 * 0.95) as usize).min(n - 1)]
        );
    }
    out
}

fn utf16_len_fast(s: &str) -> u32 {
    if s.is_ascii() {
        return s.len() as u32;
    }
    let mut units: u32 = 0;
    for &b in s.as_bytes() {
        if (b & 0xC0) != 0x80 {
            units += 1;
            if b >= 0xF0 {
                units += 1;
            }
        }
    }
    units
}

struct FastMapper<'a> {
    source: &'a str,
    starts: Vec<usize>,
    cursor_byte: usize,
    cursor_utf16: u32,
}

impl<'a> FastMapper<'a> {
    fn new(source: &'a str) -> Self {
        let mut starts: Vec<usize> = vec![0];
        for pos in memchr::memchr_iter(b'\n', source.as_bytes()) {
            starts.push(pos + 1);
        }
        Self {
            source,
            starts,
            cursor_byte: 0,
            cursor_utf16: 0,
        }
    }
    fn clamp(&self, mut b: usize) -> usize {
        b = b.min(self.source.len());
        while b > 0 && !self.source.is_char_boundary(b) {
            b -= 1;
        }
        b
    }
    fn advance(&mut self, target: usize) -> u32 {
        let target = self.clamp(target);
        if target < self.cursor_byte {
            self.cursor_byte = 0;
            self.cursor_utf16 = 0;
        }
        self.cursor_utf16 = self
            .cursor_utf16
            .saturating_add(utf16_len_fast(&self.source[self.cursor_byte..target]));
        self.cursor_byte = target;
        self.cursor_utf16
    }
    fn utf16_at(&mut self, byte_offset: usize) -> u32 {
        self.advance(byte_offset)
    }
}

struct NullSink;

impl grep_searcher::Sink for NullSink {
    type Error = std::io::Error;
    fn matched(
        &mut self,
        _searcher: &grep_searcher::Searcher,
        _mat: &grep_searcher::SinkMatch<'_>,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

struct CountSink {
    n: usize,
}

impl grep_searcher::Sink for CountSink {
    type Error = std::io::Error;
    fn matched(
        &mut self,
        _searcher: &grep_searcher::Searcher,
        _mat: &grep_searcher::SinkMatch<'_>,
    ) -> Result<bool, Self::Error> {
        self.n += 1;
        Ok(true)
    }
}

fn build_searcher() -> grep_searcher::Searcher {
    grep_searcher::SearcherBuilder::new()
        .memory_map(grep_searcher::MmapChoice::never())
        .binary_detection(grep_searcher::BinaryDetection::quit(0))
        .line_number(true)
        .multi_line(false)
        .build()
}

fn prefilter_ttfirst(paths: &[PathBuf], chunk_size: usize, needle: &[u8]) -> (f64, f64) {
    let start = Instant::now();
    let mut first_send: Option<Instant> = None;
    std::thread::scope(|scope| {
        let mut handles: Vec<std::thread::ScopedJoinHandle<'_, Vec<PathBuf>>> = Vec::new();
        for chunk in paths.chunks(chunk_size) {
            handles.push(scope.spawn(move || {
                let finder = memchr::memmem::Finder::new(needle);
                chunk
                    .iter()
                    .filter(|p| {
                        read_current(p).is_some_and(|bytes| finder.find(&bytes).is_some())
                    })
                    .cloned()
                    .collect::<Vec<PathBuf>>()
            }));
        }
        for handle in handles {
            match handle.join() {
                Ok(candidates) => {
                    if first_send.is_none() && !candidates.is_empty() {
                        first_send = Some(Instant::now());
                    }
                    black_box(&candidates);
                }
                Err(_) => {}
            }
        }
    });
    let total = start.elapsed().as_secs_f64() * 1000.0;
    let tt = first_send
        .map(|t| t.duration_since(start).as_secs_f64() * 1000.0)
        .unwrap_or(total);
    (tt, total)
}

fn main() {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/thragg".to_string());
    let base = std::env::args()
        .nth(1)
        .unwrap_or_else(|| format!("{home}/cache/w29-perf-search/fixtures"));
    let base = PathBuf::from(base);
    std::fs::create_dir_all(&base).expect("base");
    let up = std::process::Command::new("uptime").output().expect("uptime");
    println!("LOAD_BEGIN {}", String::from_utf8_lossy(&up.stdout).trim());
    println!("FIXTURES {base:?} size_of_FileMatch={} size_of_StructuralMatch={}", std::mem::size_of::<FileMatch>(), std::mem::size_of::<StructuralMatch>());

    let tree = base.join("tree2000");
    if tree.exists() {
        std::fs::remove_dir_all(&tree).expect("rm tree");
    }
    std::fs::create_dir_all(tree.join("ignored")).expect("mkdir ignored");
    write_file(&tree.join(".gitignore"), "*.log\nignored/\n");
    let mut tree_paths: Vec<PathBuf> = Vec::new();
    for i in 0..2000usize {
        let mut content = String::with_capacity(2048);
        for line in 0..40usize {
            if i % 100 == 0 && line == 10 {
                content.push_str("xx needle_xyz yy filler\n");
            } else {
                content.push_str(&format!("filler line {line} alpha beta gamma delta epsilon zeta\n"));
            }
        }
        let p = tree.join(format!("sub{:02}", i % 20)).join(format!("f{i:04}.txt"));
        write_file(&p, &content);
        tree_paths.push(p);
    }
    write_file(&tree.join("sub00/.gitignore"), "*.tmp\n");
    for i in 0..100usize {
        write_file(&tree.join("ignored").join(format!("ig{i:03}.txt")), "needle_xyz ignored filler\n");
    }
    tree_paths.sort();

    let stree = base.join("struct300");
    if stree.exists() {
        std::fs::remove_dir_all(&stree).expect("rm stree");
    }
    let mut struct_sources: Vec<String> = Vec::new();
    for i in 0..300usize {
        let content = if i % 10 == 0 {
            format!("fn alpha{i}() -> i32 {{\n    let x = compute({i});\n    let y = x + 1;\n    y\n}}\nfn beta{i}() -> i32 {{ alpha{i}() }}\n")
        } else {
            format!("const C{i}: i32 = {i};\nfn alpha{i}() -> i32 {{ C{i} }}\nfn beta{i}() -> i32 {{ alpha{i}() + 1 }}\n")
        };
        let p = stree.join(format!("s{i:03}.rs"));
        write_file(&p, &content);
        struct_sources.push(content);
    }

    let ascii_1mb = repeat_to("the quick brown fox jumps over the lazy dog 0123456789 filler variance\n", 1_000_000);
    let ascii_5mb = repeat_to("the quick brown fox jumps over the lazy dog 0123456789 filler variance\n", 5_000_000);
    let cjk_1mb = repeat_to("漢字漢字漢字 needle_xyz 漢字 テスト テスト\n", 1_000_000);
    let many_1mb = repeat_to("the quick needle_xyz fox jumps over the lazy dog\n", 1_000_000);
    println!(
        "SIZES ascii_1mb={} ascii_5mb={} cjk_1mb={} many_1mb={} many_lines={}",
        ascii_1mb.len(),
        ascii_5mb.len(),
        cjk_1mb.len(),
        many_1mb.len(),
        many_1mb.matches('\n').count()
    );

    println!("== COMPILE");
    let q_lit = lit("needle_xyz", Case::Sensitive);
    let q_lit_whole = TextQuery {
        whole_word: true,
        ..lit("needle_xyz", Case::Sensitive)
    };
    let q_re = TextQuery {
        pattern: "fn\\s+\\w+\\(needle\\)".to_string(),
        case: Case::Smart,
        is_regex: true,
        ..TextQuery::default()
    };
    bench("compile_validate_literal", 30, || {
        q_lit.validate().expect("valid");
        1
    });
    bench("compile_validate_regex_smart", 30, || {
        q_re.validate().expect("valid");
        1
    });
    bench("compile_build_matcher_literal", 30, || {
        let m = q_lit.build_matcher().expect("matcher");
        black_box(&m);
        1
    });
    bench("compile_single_bundle_literal", 30, || single_compile(&q_lit));
    bench("compile_internal_current_literal", 30, || {
        q_lit.validate().expect("valid");
        single_compile(&q_lit)
    });
    bench("compile_internal_current_regex", 30, || {
        q_re.validate().expect("valid");
        single_compile(&q_re)
    });
    bench("compile_internal_current_wholeword", 30, || {
        q_lit_whole.validate().expect("valid");
        single_compile(&q_lit_whole)
    });
    let small_text = b"fn main() {}\nxx needle_xyz yy\nnothing here\n";
    bench("compile_slice_small_total", 30, || {
        let mut sink = CollectSink::new();
        let r = scode_search::search_slice(Path::new("a.txt"), small_text, &q_lit, &mut sink, &CancelToken::new()).expect("slice");
        r.matches
    });
    let long_re_pat = "(?:alpha|beta|gamma|delta|epsilon)*needle_xyz".repeat(18);
    let q_long_re = TextQuery {
        pattern: long_re_pat.clone(),
        case: Case::Smart,
        is_regex: true,
        ..TextQuery::default()
    };
    let q_long_lit = lit(&long_re_pat, Case::Smart);
    println!("LONGPAT chars={} bytes={}", long_re_pat.chars().count(), long_re_pat.len());
    bench("smart_resolved_regex_long", 30, || {
        if q_long_re.case_insensitive_resolved() { 1 } else { 0 }
    });
    bench("smart_resolved_literal_long", 30, || {
        if q_long_lit.case_insensitive_resolved() { 1 } else { 0 }
    });

    println!("== PALETTE");
    let items: Vec<String> = (0..10_000usize)
        .map(|i| format!("workbench command {i} filler action editor thing"))
        .collect();
    let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
    let pal = PaletteMatcher::new(&refs);
    bench("palette_10k_query", 30, || {
        let v = pal.match_query("cmd filler act", 50);
        v.len() + v.first().map_or(0, |x| x.0)
    });
    bench("palette_10k_empty", 30, || pal.match_query("", 50).len());

    println!("== SLICE_ORACLE");
    let q_absent = lit("absent_xyz_qqq", Case::Sensitive);
    let finder = memchr::memmem::Finder::new(b"absent_xyz_qqq");
    bench("oracle_memmem_absent_1mb", 30, || {
        if finder.find(ascii_1mb.as_bytes()).is_some() { 1 } else { 0 }
    });
    bench("oracle_memcpy_1mb", 30, || {
        let v = ascii_1mb.as_bytes().to_vec();
        v.len()
    });
    bench("slice_absent_1mb", 30, || {
        let mut sink = CollectSink::new();
        let r = scode_search::search_slice(Path::new("a.txt"), ascii_1mb.as_bytes(), &q_absent, &mut sink, &CancelToken::new()).expect("slice");
        r.matches + sink.matches.len()
    });
    bench("oracle_memmem_absent_5mb", 30, || {
        if finder.find(ascii_5mb.as_bytes()).is_some() { 1 } else { 0 }
    });
    let (slice5_p50, _, _) = bench("slice_absent_5mb", 30, || {
        let mut sink = CollectSink::new();
        let r = scode_search::search_slice(Path::new("a.txt"), ascii_5mb.as_bytes(), &q_absent, &mut sink, &CancelToken::new()).expect("slice");
        r.matches + sink.matches.len()
    });
    println!("CANCEL_SLICE_NOMATCH_BOUND_MS {slice5_p50:.4} note=no-match slice runs to end of grep scan; Sink::matched never fires");
    let q_many = TextQuery {
        max_results: 1_000_000,
        ..lit("needle_xyz", Case::Sensitive)
    };
    let many_lines = many_1mb.matches('\n').count();
    let (many_p50, _, _) = bench("slice_many_matches_1mb", 30, || {
        let mut sink = CollectSink::new();
        let r = scode_search::search_slice(Path::new("a.txt"), many_1mb.as_bytes(), &q_many, &mut sink, &CancelToken::new()).expect("slice");
        r.matches + sink.matches.len()
    });
    println!(
        "SLICE_MANY rows_per_s={:.0} matches={many_lines} bytes={}",
        many_lines as f64 / (many_p50 / 1000.0),
        many_1mb.len()
    );
    let q_cjk = TextQuery {
        max_results: 1_000_000,
        ..lit("needle_xyz", Case::Sensitive)
    };
    bench("slice_cjk_matches_1mb", 30, || {
        let mut sink = CollectSink::new();
        let r = scode_search::search_slice(Path::new("a.txt"), cjk_1mb.as_bytes(), &q_cjk, &mut sink, &CancelToken::new()).expect("slice");
        r.matches
    });

    println!("== MAPPER");
    {
        let mut cur = CurMapper::new(&cjk_1mb);
        let mut laz = LazyMapper::new(&cjk_1mb);
        let mut ok = true;
        let mut off = 0usize;
        while off < cjk_1mb.len() {
            if cur.utf16_at(off) != laz.utf16_at(off) {
                ok = false;
                break;
            }
            off += 613;
        }
        let mut cur = CurMapper::new(&cjk_1mb);
        let mut laz = LazyMapper::new(&cjk_1mb);
        let nlines = cur.line_starts.len();
        for l in 0..nlines {
            if cur.line_start(l) != laz.line_start(l) {
                ok = false;
                break;
            }
        }
        println!("MAPPER_EQUIV cjk_offsets_and_line_starts equal={ok} lines={nlines}");
    }
    bench("mapper_cur_new_ascii5mb", 30, || {
        let m = CurMapper::new(&ascii_5mb);
        m.line_starts.len() + m.total_utf16 as usize
    });
    bench("mapper_lazy_new_ascii5mb", 30, || {
        let m = LazyMapper::new(&ascii_5mb);
        m.starts.len()
    });
    bench("mapper_cur_new_cjk1mb", 30, || {
        let m = CurMapper::new(&cjk_1mb);
        m.line_starts.len() + m.total_utf16 as usize
    });
    bench("mapper_lazy_new_cjk1mb", 30, || {
        let m = LazyMapper::new(&cjk_1mb);
        m.starts.len()
    });
    bench("mapper_cur_new_plus_utf16_end_ascii5mb", 30, || {
        let mut m = CurMapper::new(&ascii_5mb);
        m.utf16_at(ascii_5mb.len() - 10) as usize + m.line_starts.len()
    });
    bench("mapper_lazy_new_plus_utf16_end_ascii5mb", 30, || {
        let mut m = LazyMapper::new(&ascii_5mb);
        m.utf16_at(ascii_5mb.len() - 10) as usize + m.starts.len()
    });

    println!("== EMIT_AND_LINE_TEXT");
    let template = FileMatch {
        path: PathBuf::from("/home/thragg/nsh/scode/fixtures/tree2000/sub03/file000123.txt"),
        line: 7,
        column_utf16: 3,
        range: scode_search::TextRange { start: 100, end: 110 },
        line_text: Box::from("filler line alpha beta gamma delta epsilon zeta needle_xyz tail padding xxxx"),
    };
    let base_matches: Vec<FileMatch> = (0..10_000).map(|_| template.clone()).collect();
    bench("emit_construct_plus_clone_10k", 30, || {
        let v: Vec<FileMatch> = base_matches.iter().cloned().collect();
        let mut out: Vec<FileMatch> = Vec::with_capacity(v.len());
        for m in &v {
            out.push(m.clone());
        }
        out.len() + out[0].line_text.len()
    });
    bench("emit_construct_plus_move_10k", 30, || {
        let v: Vec<FileMatch> = base_matches.iter().cloned().collect();
        let mut out: Vec<FileMatch> = Vec::with_capacity(v.len());
        for m in v {
            out.push(m);
        }
        out.len() + out[0].line_text.len()
    });
    let lines10k: Vec<String> = (0..10_000).map(|_| template.line_text.to_string()).collect();
    bench("line_text_toowned_into_boxed_10k", 30, || {
        let mut n = 0usize;
        for s in &lines10k {
            let b: Box<str> = s.as_str().to_owned().into_boxed_str();
            n += b.len();
        }
        n
    });
    bench("line_text_box_from_10k", 30, || {
        let mut n = 0usize;
        for s in &lines10k {
            let b: Box<str> = Box::<str>::from(s.as_str());
            n += b.len();
        }
        n
    });

    println!("== READ");
    bench("read_current_sweep2000", 7, || {
        let mut n = 0usize;
        for p in &tree_paths {
            if let Some(b) = read_current(p) {
                n += b.len();
            }
        }
        n
    });
    bench("read_capacity_sweep2000", 7, || {
        let mut n = 0usize;
        for p in &tree_paths {
            if let Some(b) = read_capacity(p) {
                n += b.len();
            }
        }
        n
    });

    println!("== FILTER_REPLICA");
    let paths100k: Vec<PathBuf> = (0..100_000usize)
        .map(|i| PathBuf::from(format!("src/module_{}/file_{i}.RS", i % 97)))
        .collect();
    let exts: std::collections::HashSet<String> =
        ["rs".to_string(), "json".to_string()].into_iter().collect();
    bench("langfilter_current_lowercase_100k", 30, || {
        let mut n = 0usize;
        for p in &paths100k {
            let e = p.extension().and_then(|x| x.to_str()).unwrap_or("");
            if exts.contains(&e.to_ascii_lowercase()) {
                n += 1;
            }
        }
        n
    });
    bench("langfilter_fast_eqignore_100k", 30, || {
        let mut n = 0usize;
        for p in &paths100k {
            let e = p.extension().and_then(|x| x.to_str()).unwrap_or("");
            if exts.contains(e) || exts.iter().any(|x| x.eq_ignore_ascii_case(e)) {
                n += 1;
            }
        }
        n
    });

    println!("== WORKSPACE");
    let q_ws = lit("needle_xyz", Case::Sensitive);
    ws_bench("ws_walker_w1_sparse", &tree, &q_ws, 1, None, 30);
    ws_bench("ws_walker_w6_sparse", &tree, &q_ws, 6, None, 30);
    ws_bench("ws_walker_w0_sparse", &tree, &q_ws, 0, None, 30);
    let q_absent_ws = lit("absent_xyz_qqq", Case::Sensitive);
    ws_bench("ws_walker_w0_absent", &tree, &q_absent_ws, 0, None, 30);
    let single_file = tree_paths[123].clone();
    ws_bench("ws_single_file_w0", &single_file, &q_ws, 0, None, 30);
    let q_dense = TextQuery {
        max_results: 1_000_000,
        ..lit("filler", Case::Sensitive)
    };
    ws_bench("ws_walker_w0_dense", &tree, &q_dense, 0, None, 15);
    let fake = FakeIndex { paths: tree_paths.clone() };
    ws_bench("ws_index_sensitive_prefilter", &tree, &q_ws, 0, Some(&fake), 30);
    let q_ws_ins = lit("needle_xyz", Case::Insensitive);
    ws_bench("ws_index_insensitive_noprefilter", &tree, &q_ws_ins, 0, Some(&fake), 30);
    ws_bench("ws_index_sensitive_w1", &tree, &q_ws, 1, Some(&fake), 30);

    println!("== CANCEL_TEXT");
    {
        let mut lats: Vec<f64> = Vec::new();
        let mut tots: Vec<f64> = Vec::new();
        for _ in 0..10 {
            let token = CancelToken::new();
            let mut sink = CancelSink {
                token: token.clone(),
                after: 20,
                seen: 0,
                cancel_at: None,
                matches: 0,
            };
            let start = Instant::now();
            let _ = scode_search::search_text(None, &tree, &q_dense, &mut sink, &token, 0).expect("search");
            let total = start.elapsed().as_secs_f64() * 1000.0;
            tots.push(total);
            if let Some(at) = sink.cancel_at {
                lats.push(at.elapsed().as_secs_f64() * 1000.0);
            }
            black_box(sink.matches);
        }
        if !lats.is_empty() {
            let mut l = lats.clone();
            l.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let mut t = tots.clone();
            t.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!(
                "cancel_text_dense cancel_to_return_ms p50={:.4} p95={:.4} min={:.4} total_p50={:.4} n={}",
                l[l.len() / 2],
                l[((l.len() as f64 * 0.95) as usize).min(l.len() - 1)],
                l[0],
                t[t.len() / 2],
                l.len()
            );
        }
    }

    println!("== STRUCTURAL");
    let (reg, rust_lang) = registry();
    let q_let = StructuralQuery::new(rust_lang, "let $X = $Y;");
    bench("struct_validate_pattern", 30, || {
        q_let.validate(&reg).expect("valid");
        1
    });
    struct_bench("struct_w1_300files", &stree, &reg, rust_lang, "let $X = $Y;", 1, 15);
    struct_bench("struct_w6_300files", &stree, &reg, rust_lang, "let $X = $Y;", 6, 15);
    struct_bench("struct_w0_300files", &stree, &reg, rust_lang, "let $X = $Y;", 0, 15);
    struct_bench("struct_w6_absent_pattern", &stree, &reg, rust_lang, "let $X = nonexistent_call_xyz();", 6, 15);
    {
        use ast_grep_language::{LanguageExt as _, SupportLang};
        bench("struct_parse_dfs_all300", 15, || {
            let mut n = 0usize;
            for s in &struct_sources {
                let doc = SupportLang::Rust.ast_grep(s.as_str());
                let root = doc.root();
                n += root.dfs().count();
            }
            n
        });
        let subset: Vec<String> = struct_sources
            .iter()
            .filter(|s| s.as_bytes().windows(4).any(|w| w == b"let "))
            .cloned()
            .collect();
        println!("struct_prefilter_let_substr subset={} of {}", subset.len(), struct_sources.len());
        bench("struct_parse_dfs_subset30", 15, || {
            let mut n = 0usize;
            for s in &subset {
                let doc = SupportLang::Rust.ast_grep(s.as_str());
                let root = doc.root();
                n += root.dfs().count();
            }
            n
        });
        bench("struct_memmem_let_scan300", 30, || {
            let finder = memchr::memmem::Finder::new(b"let ");
            let mut n = 0usize;
            for s in &struct_sources {
                if finder.find(s.as_bytes()).is_some() {
                    n += 1;
                }
            }
            n
        });
    }
    println!("== CANCEL_STRUCTURAL");
    {
        let mut lats: Vec<f64> = Vec::new();
        let mut tots: Vec<f64> = Vec::new();
        for _ in 0..10 {
            let token = CancelToken::new();
            let mut sink = SCancelSink {
                token: token.clone(),
                after: 1,
                seen: 0,
                cancel_at: None,
                matches: 0,
            };
            let q = StructuralQuery::new(rust_lang, "let $X = $Y;");
            let start = Instant::now();
            let _ = scode_search::search_structural(None, &stree, &reg, &q, &mut sink, &token, 0).expect("structural");
            tots.push(start.elapsed().as_secs_f64() * 1000.0);
            if let Some(at) = sink.cancel_at {
                lats.push(at.elapsed().as_secs_f64() * 1000.0);
            }
            black_box(sink.matches);
        }
        if !lats.is_empty() {
            let mut l = lats.clone();
            l.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let mut t = tots.clone();
            t.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!(
                "cancel_structural cancel_to_return_ms p50={:.4} p95={:.4} min={:.4} total_p50={:.4} n={}",
                l[l.len() / 2],
                l[((l.len() as f64 * 0.95) as usize).min(l.len() - 1)],
                l[0],
                t[t.len() / 2],
                l.len()
            );
        }
    }

    println!("== V2_DIRECT");
    bench("compile_single_bundle_regex", 30, || single_compile(&q_re));
    let small_re_text = b"fn helper(needle)\nxx needle_xyz yy\nnothing\n";
    bench("compile_slice_regex_small_total", 30, || {
        let mut sink = CollectSink::new();
        let r = scode_search::search_slice(Path::new("a.txt"), small_re_text, &q_re, &mut sink, &CancelToken::new()).expect("slice");
        r.matches
    });
    let q_regex_lit = TextQuery {
        pattern: "needle_xyz".to_string(),
        case: Case::Sensitive,
        is_regex: true,
        ..TextQuery::default()
    };
    ws_bench("ws_walker_regex_w0_sparse", &tree, &q_regex_lit, 0, None, 15);
    bench("thread_spawn7_join", 30, || {
        let mut hs: Vec<std::thread::JoinHandle<usize>> = Vec::new();
        for _ in 0..7 {
            hs.push(std::thread::spawn(|| 1usize));
        }
        hs.into_iter().map(|h| h.join().unwrap()).sum()
    });
    {
        let emoji_mix = "a🦀b🦀 漢字漢字 needle_xyz\nつづく🦀🦀\n";
        let fast_ok = utf16_len_fast(emoji_mix) == emoji_mix.encode_utf16().count() as u32
            && utf16_len_fast(&cjk_1mb) == cjk_1mb.encode_utf16().count() as u32
            && utf16_len_fast(&ascii_5mb) == ascii_5mb.len() as u32;
        let mut fm = FastMapper::new(&cjk_1mb);
        let mut lm = LazyMapper::new(&cjk_1mb);
        let mut eq = true;
        let mut off = 0usize;
        while off < cjk_1mb.len() {
            if fm.utf16_at(off) != lm.utf16_at(off) {
                eq = false;
                break;
            }
            off += 997;
        }
        println!("MAPPER_FAST_EQUIV len_counts={fast_ok} offsets={eq}");
    }
    bench("mapper_cur_new_plus_end_cjk1mb", 30, || {
        let mut m = CurMapper::new(&cjk_1mb);
        m.utf16_at(cjk_1mb.len() - 10) as usize + m.line_starts.len()
    });
    bench("mapper_lazy_new_plus_end_cjk1mb", 30, || {
        let mut m = LazyMapper::new(&cjk_1mb);
        m.utf16_at(cjk_1mb.len() - 10) as usize + m.starts.len()
    });
    bench("mapper_fast_new_plus_end_ascii5mb", 30, || {
        let mut m = FastMapper::new(&ascii_5mb);
        m.utf16_at(ascii_5mb.len() - 10) as usize + m.starts.len()
    });
    bench("mapper_fast_new_plus_end_cjk1mb", 30, || {
        let mut m = FastMapper::new(&cjk_1mb);
        m.utf16_at(cjk_1mb.len() - 10) as usize + m.starts.len()
    });
    println!("== V2_SEARCHER_REUSE");
    let matcher_ws = q_ws.build_matcher().expect("matcher");
    {
        let sample: Vec<Vec<u8>> = tree_paths[..200].iter().map(|p| std::fs::read(p).expect("read")).collect();
        let mut per_total = 0usize;
        let mut reuse_total = 0usize;
        let mut reuse_searcher = build_searcher();
        for c in &sample {
            let mut s1 = build_searcher();
            let mut s1sink = CountSink { n: 0 };
            let _ = s1.search_slice(&matcher_ws, c, &mut s1sink);
            per_total += s1sink.n;
            let mut s2sink = CountSink { n: 0 };
            let _ = reuse_searcher.search_slice(&matcher_ws, c, &mut s2sink);
            reuse_total += s2sink.n;
        }
        println!("SEARCHER_REUSE_EQUIV matched_counts per_file={per_total} reuse={reuse_total} equal={}", per_total == reuse_total);
    }
    let contents_all: Vec<Vec<u8>> = tree_paths.iter().map(|p| std::fs::read(p).expect("read")).collect();
    bench("grep_per_file_searcher_sweep2000", 7, || {
        let mut sink = NullSink;
        let mut n = 0usize;
        for c in &contents_all {
            let mut s = build_searcher();
            let _ = s.search_slice(&matcher_ws, c, &mut sink);
            n += 1;
        }
        n
    });
    bench("grep_reuse_searcher_sweep2000", 7, || {
        let mut sink = NullSink;
        let mut s = build_searcher();
        let mut n = 0usize;
        for c in &contents_all {
            let _ = s.search_slice(&matcher_ws, c, &mut sink);
            n += 1;
        }
        n
    });
        let mut reuse_one = build_searcher();
        bench("grep_only_reuse_absent_5mb", 30, || {
            let mut sink = NullSink;
            let _ = reuse_one.search_slice(&matcher_ws, ascii_5mb.as_bytes(), &mut sink);
            1
        });
        bench("grep_only_perfile_absent_5mb", 30, || {
            let mut s = build_searcher();
            let mut sink = NullSink;
            let _ = s.search_slice(&matcher_ws, ascii_5mb.as_bytes(), &mut sink);
            1
        });
    println!("== V2_PREFILTER_TTFIRST");
    for chunk in [334usize, 64usize] {
        let mut tts: Vec<f64> = Vec::new();
        let mut tots: Vec<f64> = Vec::new();
        for _ in 0..12 {
            let (tt, total) = prefilter_ttfirst(&tree_paths, chunk, b"needle_xyz");
            tts.push(tt);
            tots.push(total);
        }
        let mut t = tts.clone();
        t.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut tt2 = tots.clone();
        tt2.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = t.len();
        println!(
            "prefilter_replica_chunk{chunk} ttfirst_send p50={:.4}ms min={:.4}ms total p50={:.4}ms n={n}",
            t[n / 2],
            t[0],
            tt2[tt2.len() / 2]
        );
    }

    if std::env::var("W29_TREE100K").ok().as_deref() == Some("1") {
        println!("== TREE100K_GENERATE");
        let gen_start = Instant::now();
        let big = base.join("tree100k");
        if big.exists() {
            std::fs::remove_dir_all(&big).expect("rm100k");
        }
        let filler_content = "filler line alpha beta gamma delta epsilon zeta\n".repeat(8);
        let needle_content = "filler line alpha beta gamma delta epsilon zeta\nfiller line alpha beta gamma delta epsilon zeta\nxx needle_xyz yy filler\nfiller line alpha beta gamma delta epsilon zeta\nfiller line alpha beta gamma delta epsilon zeta\nfiller line alpha beta gamma delta epsilon zeta\nfiller line alpha beta gamma delta epsilon zeta\nfiller line alpha beta gamma delta epsilon zeta\n";
        let mut paths100k: Vec<PathBuf> = Vec::with_capacity(100_000);
        for i in 0..100_000usize {
            let p = big.join(format!("sub{:02}", i % 100)).join(format!("f{i:06}.txt"));
            let c: &str = if i % 1000 == 0 { needle_content } else { filler_content.as_str() };
            write_file(&p, c);
            paths100k.push(p);
        }
        paths100k.sort();
        println!("tree100k generated files={} elapsed_ms={:.1}", paths100k.len(), gen_start.elapsed().as_secs_f64() * 1000.0);
        ws_bench("ws100k_walker_w0_sparse", &big, &q_ws, 0, None, 3);
        let fake100k = FakeIndex { paths: paths100k.clone() };
        ws_bench("ws100k_index_prefilter", &big, &q_ws, 0, Some(&fake100k), 3);
        let sbig = base.join("struct10k");
        if sbig.exists() {
            std::fs::remove_dir_all(&sbig).expect("rm10k");
        }
        let gen2 = Instant::now();
        for i in 0..10_000usize {
            let content = if i % 10 == 0 {
                format!("fn alpha{i}() -> i32 {{\n    let x = compute({i});\n    let y = x + 1;\n    y\n}}\nfn beta{i}() -> i32 {{ alpha{i}() }}\n")
            } else {
                format!("const C{i}: i32 = {i};\nfn alpha{i}() -> i32 {{ C{i} }}\nfn beta{i}() -> i32 {{ alpha{i}() + 1 }}\n")
            };
            write_file(&sbig.join(format!("s{i:05}.rs")), &content);
        }
        println!("struct10k generated elapsed_ms={:.1}", gen2.elapsed().as_secs_f64() * 1000.0);
        struct_bench("struct10k_w0_let", &sbig, &reg, rust_lang, "let $X = $Y;", 0, 3);
    }

    let up2 = std::process::Command::new("uptime").output().expect("uptime");
    println!("LOAD_END {}", String::from_utf8_lossy(&up2.stdout).trim());
    println!("DONE");
}