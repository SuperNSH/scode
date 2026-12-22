use scode_search::{
    CancelToken, Case, CollectSink, FileMatch, MatchSink, StructuralMatch, StructuralQuery,
    StructuralSink, TextQuery, search_slice, search_structural, search_text,
};
use scode_syntax::LanguageId;
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static REALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static BYTES_ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static SERIAL: Mutex<()> = Mutex::new(());

struct Counting;

#[global_allocator]
static GLOBAL: Counting = Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            BYTES_ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            REALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            if new_size > layout.size() {
                BYTES_ALLOCATED.fetch_add(new_size - layout.size(), Ordering::Relaxed);
            }
        }
        new_ptr
    }
}

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn snapshot() -> (usize, usize, usize) {
    (
        ALLOC_COUNT.load(Ordering::Relaxed),
        REALLOC_COUNT.load(Ordering::Relaxed),
        BYTES_ALLOCATED.load(Ordering::Relaxed),
    )
}

fn delta(before: (usize, usize, usize)) -> (usize, usize, usize) {
    let now = snapshot();
    (now.0 - before.0, now.1 - before.1, now.2 - before.2)
}

fn literal(pattern: &str) -> TextQuery {
    TextQuery {
        pattern: pattern.to_string(),
        case: Case::Sensitive,
        ..TextQuery::default()
    }
}

struct CountingSink {
    count: usize,
    chars: usize,
}

impl MatchSink for CountingSink {
    fn on_file(&mut self, _path: &Path) -> bool {
        true
    }
    fn on_match(&mut self, m: &FileMatch) -> bool {
        self.count += 1;
        self.chars += m.line_text.len();
        true
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[FileMatch]) {}
}

struct CountingStructuralSink {
    count: usize,
}

impl StructuralSink for CountingStructuralSink {
    fn on_file(&mut self, _path: &Path) -> bool {
        true
    }
    fn on_match(&mut self, _m: &StructuralMatch) -> bool {
        self.count += 1;
        true
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[StructuralMatch]) {}
}

fn registry_rust() -> (scode_syntax::Registry, LanguageId) {
    let mut reg = scode_syntax::Registry::new();
    for spec in scode_languages::builtin_packs().expect("builtin packs") {
        let (pack, _warnings) = scode_syntax::Pack::compile(spec).expect("compile pack");
        reg.register(pack).expect("register pack");
    }
    let rust = reg.by_name("rust").expect("rust pack");
    (reg, rust)
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("mkdir");
    }
    std::fs::write(path, content).expect("write fixture");
}

fn sweep_content(with_needle: bool) -> String {
    let mut content = String::with_capacity(1024);
    for line in 0..28 {
        if with_needle && line == 10 {
            content.push_str("xx needle_xyz yy filler line here\n");
        } else {
            content.push_str(&format!("filler line {line} alpha beta gamma delta\n"));
        }
    }
    content
}

#[test]
fn o1_o5_sweep_bytes_beat_bound() {
    let _guard = serial();
    let dir = tempfile::tempdir().expect("tempdir");
    for i in 0..2000usize {
        let path = dir
            .path()
            .join(format!("sub{:02}", i % 20))
            .join(format!("f{i:04}.txt"));
        write_file(&path, &sweep_content(i % 100 == 0));
    }
    let q = literal("needle_xyz");
    let mut warm = CollectSink::new();
    let warm_report = search_text(None, dir.path(), &q, &mut warm, &CancelToken::new(), 1)
        .expect("warmup search");
    assert_eq!(warm_report.matches, 20);
    let before = snapshot();
    let mut sink = CollectSink::new();
    let report =
        search_text(None, dir.path(), &q, &mut sink, &CancelToken::new(), 1).expect("sweep search");
    let (allocs, reallocs, bytes) = delta(before);
    assert_eq!(report.matches, 20);
    assert_eq!(sink.matches.len(), 20);
    assert!(
        bytes <= 6_000_000,
        "O1/O5 2000-file sweep allocated {bytes} bytes (bound 6000000, allocs={allocs} reallocs={reallocs})"
    );
    assert!(
        allocs <= 30_000,
        "O1/O5 2000-file sweep allocated {allocs} times (bound 30000, reallocs={reallocs} bytes={bytes})"
    );
}

#[test]
fn o2_absent_slice_bytes_beat_bound() {
    let _guard = serial();
    let unit = b"the quick brown fox jumps over the lazy dog 0123456789 filler variance\n";
    let mut text = Vec::with_capacity(5_000_000 + unit.len());
    while text.len() < 5_000_000 {
        text.extend_from_slice(unit);
    }
    text.truncate(5_000_000);
    let q = literal("absent_xyz_qqq");
    let mut warm = CollectSink::new();
    let warm_report = search_slice(
        Path::new("a.txt"),
        &text,
        &q,
        &mut warm,
        &CancelToken::new(),
    )
    .expect("warmup slice");
    assert_eq!(warm_report.matches, 0);
    let before = snapshot();
    let mut sink = CollectSink::new();
    let report = search_slice(
        Path::new("a.txt"),
        &text,
        &q,
        &mut sink,
        &CancelToken::new(),
    )
    .expect("absent slice");
    let (allocs, reallocs, bytes) = delta(before);
    assert_eq!(report.matches, 0);
    assert!(sink.matches.is_empty());
    assert!(
        bytes <= 1_200_000,
        "O2 absent 5MB slice allocated {bytes} bytes (bound 1200000, allocs={allocs} reallocs={reallocs})"
    );
}

#[test]
fn o2_utf16_ranges_match_reference() {
    let _guard = serial();
    let content = "漢字🦀 abc needle_xyz tail\nplain line\n🦀漢字 needle_xyz end\n";
    let q = literal("needle_xyz");
    let mut sink = CollectSink::new();
    let report = search_slice(
        Path::new("a.txt"),
        content.as_bytes(),
        &q,
        &mut sink,
        &CancelToken::new(),
    )
    .expect("slice");
    assert_eq!(report.matches, 2);
    let first_byte = content.find("needle_xyz").expect("first");
    let second_byte = content[first_byte + 1..]
        .find("needle_xyz")
        .map(|off| off + first_byte + 1)
        .expect("second");
    let utf16_prefix = |byte: usize| content[..byte].encode_utf16().count() as u32;
    let second_line_byte = content
        .match_indices('\n')
        .nth(1)
        .map(|(pos, _)| pos + 1)
        .expect("second newline");
    let expected = [
        (0u32, utf16_prefix(first_byte)),
        (2u32, utf16_prefix(second_byte)),
    ];
    for (idx, (line, start_utf16)) in expected.iter().enumerate() {
        let m = &sink.matches[idx];
        assert_eq!(m.line, *line);
        assert_eq!(m.range.start, *start_utf16);
        assert_eq!(m.range.end, start_utf16 + 10);
    }
    let second_line_start_utf16 = utf16_prefix(second_line_byte);
    assert_eq!(
        sink.matches[1].column_utf16,
        sink.matches[1].range.start - second_line_start_utf16
    );
}

#[test]
fn o3_regex_slice_compile_allocs_beat_bound() {
    let _guard = serial();
    let q = TextQuery {
        pattern: "fn\\s+\\w+\\(needle\\)".to_string(),
        case: Case::Smart,
        is_regex: true,
        ..TextQuery::default()
    };
    let text = b"fn helper(needle)\nxx needle_xyz yy\nnothing\n";
    for _ in 0..2 {
        let mut sink = CollectSink::new();
        let report = search_slice(Path::new("a.txt"), text, &q, &mut sink, &CancelToken::new())
            .expect("warmup slice");
        assert_eq!(report.matches, 1);
    }
    let before = snapshot();
    let mut last_matches = 0usize;
    for _ in 0..20 {
        let mut sink = CollectSink::new();
        let report = search_slice(Path::new("a.txt"), text, &q, &mut sink, &CancelToken::new())
            .expect("regex slice");
        last_matches = report.matches;
    }
    let (allocs, reallocs, bytes) = delta(before);
    assert_eq!(last_matches, 1);
    assert!(
        allocs <= 200_000,
        "O3 20 regex slices allocated {allocs} times (bound 200000, per-slice bound 10000, reallocs={reallocs} bytes={bytes})"
    );
}

#[test]
fn o6_emit_allocs_beat_bound() {
    let _guard = serial();
    let mut content = String::with_capacity(400_000);
    for i in 0..10_000 {
        content.push_str(&format!("line {i} needle_xyz filler\n"));
    }
    let q = TextQuery {
        max_results: 1_000_000,
        ..literal("needle_xyz")
    };
    let warm_sink = CountingSink { count: 0, chars: 0 };
    let mut warm_sink = warm_sink;
    let warm_report = search_slice(
        Path::new("a.txt"),
        content.as_bytes(),
        &q,
        &mut warm_sink,
        &CancelToken::new(),
    )
    .expect("warmup slice");
    assert_eq!(warm_report.matches, 10_000);
    let before = snapshot();
    let mut sink = CountingSink { count: 0, chars: 0 };
    let report = search_slice(
        Path::new("a.txt"),
        content.as_bytes(),
        &q,
        &mut sink,
        &CancelToken::new(),
    )
    .expect("emit slice");
    let (allocs, reallocs, bytes) = delta(before);
    assert_eq!(report.matches, 10_000);
    assert_eq!(sink.count, 10_000);
    assert!(
        allocs <= 25_000,
        "O6 10000 emitted matches allocated {allocs} times (bound 25000, reallocs={reallocs} bytes={bytes})"
    );
}

#[test]
fn o7_structural_langfilter_allocs_beat_bound() {
    let _guard = serial();
    let (reg, rust) = registry_rust();
    let dir = tempfile::tempdir().expect("tempdir");
    for i in 0..4000usize {
        write_file(
            &dir.path().join(format!("f{i:04}.txt")),
            "fn f() { let x = 1; }\n",
        );
    }
    let q = StructuralQuery::new(rust, "let $X = $Y;");
    let mut warm = CountingStructuralSink { count: 0 };
    let warm_report = search_structural(
        None,
        dir.path(),
        &reg,
        &q,
        &mut warm,
        &CancelToken::new(),
        1,
    )
    .expect("warmup structural");
    assert_eq!(warm_report.matches, 0);
    let before = snapshot();
    let mut sink = CountingStructuralSink { count: 0 };
    let report = search_structural(
        None,
        dir.path(),
        &reg,
        &q,
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect("structural search");
    let (allocs, reallocs, bytes) = delta(before);
    assert_eq!(report.matches, 0);
    assert_eq!(report.files, 0);
    assert!(
        allocs <= 14_000,
        "O7 4000 langfilter checks allocated {allocs} times (bound 14000, reallocs={reallocs} bytes={bytes})"
    );
}
