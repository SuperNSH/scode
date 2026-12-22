
use scode_index::{FileIndex, FffIndex, StoragePaths};
use scode_search::{CancelToken, Case, FileMatch, MatchSink, TextQuery, search_slice, search_text};
use scode_syntax::{ByteRange, Document, EditorToken, Pack, PackSpec, Registry, input_edit};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

struct Cases {
    failures: usize,
}

impl Cases {
    fn check(&mut self, name: &str, ok: bool, detail: String) {
        if ok {
            println!("PASS {name} {detail}");
        } else {
            self.failures += 1;
            println!("FAIL {name} {detail}");
        }
    }
    fn observe(&mut self, name: &str, detail: String) {
        println!("OBSERVE {name} {detail}");
    }
    fn done(&self, label: &str) -> i32 {
        println!("{label} failures={}", self.failures);
        if self.failures == 0 { 0 } else { 1 }
    }
}

fn nl() -> char {
    char::from(10u8)
}

fn registry_rust() -> (Registry, scode_syntax::LanguageId) {
    let mut reg = Registry::new();
    let warnings = scode_languages::register_all(&mut reg).expect("register_all");
    assert!(warnings.is_empty());
    let rust = reg.by_name("rust").expect("rust pack");
    (reg, rust)
}

fn full_tokens(doc: &Document, len: u32) -> Vec<EditorToken> {
    let batch = doc.highlight(ByteRange { start: 0, end: len }, Duration::from_secs(60));
    assert!(batch.complete);
    batch.tokens
}

fn clip_merge(tokens: &[EditorToken], lo: u32, hi: u32) -> Vec<EditorToken> {
    let mut v: Vec<EditorToken> = tokens
        .iter()
        .filter_map(|t| {
            let start = t.range.start.max(lo);
            let end = t.range.end.min(hi);
            (start < end).then_some(EditorToken {
                range: ByteRange::from_unordered(start, end),
                kind: t.kind,
            })
        })
        .collect();
    v.sort_by(|a, b| a.range.start.cmp(&b.range.start).then_with(|| b.range.end.cmp(&a.range.end)));
    let mut out: Vec<EditorToken> = Vec::new();
    for mut token in v {
        let mut action = 0u8;
        if let Some(last) = out.last_mut() {
            if token.range.start < last.range.end {
                token.range.start = last.range.end;
            }
            if token.range.start >= token.range.end {
                action = 2;
            } else if last.kind == token.kind && last.range.end == token.range.start {
                last.range.end = token.range.end;
                action = 1;
            }
        }
        if action == 0 {
            out.push(token);
        }
    }
    out
}

fn floor_b(source: &str, pos: u32) -> u32 {
    let mut p = pos.min(source.len() as u32);
    while p > 0 && !source.is_char_boundary(p as usize) {
        p -= 1;
    }
    p
}

fn ceil_b(source: &str, pos: u32) -> u32 {
    let mut p = pos.min(source.len() as u32);
    while (p as usize) < source.len() && !source.is_char_boundary(p as usize) {
        p += 1;
    }
    p
}

fn boundaries_ok(source: &str, tokens: &[EditorToken]) -> bool {
    tokens.iter().all(|t| {
        source.is_char_boundary(t.range.start as usize) && source.is_char_boundary(t.range.end as usize)
    })
}

fn slice_loop(doc: &Document, start: u32, budget: Duration) -> (Vec<EditorToken>, usize, usize, usize, bool) {
    let mut merged: Vec<EditorToken> = Vec::new();
    let mut from = start;
    let mut calls = 0usize;
    let mut mid_char_next = 0usize;
    let mut non_progress = 0usize;
    let end = doc.len_bytes();
    loop {
        let batch = doc.highlight(ByteRange { start: from, end }, budget);
        calls += 1;
        if calls > 500 {
            return (merged, calls, mid_char_next, non_progress, false);
        }
        if batch.next_from <= from && !batch.complete {
            non_progress += 1;
        }
        for token in batch.tokens {
            match merged.last_mut() {
                Some(last) if last.kind == token.kind && last.range.end == token.range.start => {
                    last.range.end = token.range.end;
                }
                _ => merged.push(token),
            }
        }
        from = batch.next_from;
        mid_char_next += 0;
        if batch.complete {
            break;
        }
    }
    (merged, calls, mid_char_next, non_progress, true)
}

pub fn syntax_snap() -> i32 {
    let mut cases = Cases { failures: 0 };
    let (reg, rust) = registry_rust();
    let mut source = String::new();
    source.push_str("fn main() {");
    source.push(nl());
    source.push_str("    let cafévalue = ");
    source.push('"');
    source.push_str("héllo 🦀world");
    source.push('"');
    source.push_str("; // café comment 🦀");
    source.push(nl());
    source.push_str("    let other_value = cafévalue + 42;");
    source.push(nl());
    source.push_str("}");
    source.push(nl());
    source.push_str("fn helper() -> i32 { 7 }");
    source.push(nl());
    let len = source.len() as u32;
    let doc = Document::open(&reg, rust, &source).expect("open");
    let full = full_tokens(&doc, len);
    let crab = source.find('🦀').expect("crab") as u32;
    let e_acute = source.find('é').expect("e acute") as u32;
    let ranges: Vec<(&str, u32, u32)> = vec![
        ("empty-inside-crab", crab + 1, crab + 1),
        ("empty-at-crab-start", crab, crab),
        ("one-byte-inside-crab", crab + 1, crab + 2),
        ("inside-crab-only", crab + 1, crab + 3),
        ("end-inside-crab", crab - 1, crab + 2),
        ("start-inside-eacute", e_acute + 1, e_acute + 9),
        ("reversed-inside-crab", crab + 2, crab + 1),
    ];
    for (name, lo, hi) in ranges {
        let batch = doc.highlight(ByteRange { start: lo, end: hi }, Duration::from_secs(60));
        let eff_lo = lo.min(len);
        let eff_hi = hi.min(len).max(eff_lo);
        if eff_lo == eff_hi {
            let snapped_expected = clip_merge(&full, floor_b(&source, eff_lo), ceil_b(&source, eff_hi));
            cases.observe(
                name,
                format!("empty tokens={} complete={} next_from={} next_is_boundary={} snapped_expected_tokens={}", batch.tokens.len(), batch.complete, batch.next_from, source.is_char_boundary(batch.next_from as usize), snapped_expected.len()),
            );
            cases.check(name, batch.tokens.is_empty() && batch.complete, format!("empty range must return no tokens complete"));
        } else {
            let slo = floor_b(&source, eff_lo);
            let shi = ceil_b(&source, eff_hi);
            let expected = clip_merge(&full, slo, shi);
            let ok = batch.complete && boundaries_ok(&source, &batch.tokens) && batch.tokens == expected;
            cases.check(
                name,
                ok,
                format!("lo={lo} hi={hi} snapped={slo}..{shi} complete={} tokens={} expected={} boundaries={}", batch.complete, batch.tokens.len(), expected.len(), boundaries_ok(&source, &batch.tokens)),
            );
            if !ok {
                cases.observe(name, format!("got={:?} expected={:?}", batch.tokens, expected));
            }
        }
    }
    let (merged, calls, _mid, nonprog, terminated) = slice_loop(&doc, crab + 1, Duration::from_micros(50));
    let expected_slice = clip_merge(&full, floor_b(&source, crab + 1), len);
    cases.check(
        "tiny-slice-from-mid-char",
        terminated && nonprog == 0 && merged == expected_slice && boundaries_ok(&source, &merged),
        format!("calls={calls} terminated={terminated} non_progress={nonprog} merged={} expected={} boundaries={}", merged.len(), expected_slice.len(), boundaries_ok(&source, &merged)),
    );
    let mut prefix = String::from("fn main() { let s = ");
    prefix.push('"');
    let pad = 4095usize.saturating_sub(prefix.len());
    let mut sliced_source = prefix;
    sliced_source.push_str(&"a".repeat(pad));
    sliced_source.push_str("🦀");
    sliced_source.push('"');
    sliced_source.push_str("; }");
    sliced_source.push(nl());
    sliced_source.push_str("fn helper() -> i32 { 7 }");
    sliced_source.push(nl());
    assert_eq!(sliced_source.find('🦀').expect("padded crab"), 4095);
    let sliced_doc = Document::open(&reg, rust, &sliced_source).expect("open sliced");
    let sliced_full = full_tokens(&sliced_doc, sliced_source.len() as u32);
    let mut merged2: Vec<EditorToken> = Vec::new();
    let mut from = 0u32;
    let mut calls2 = 0usize;
    let mut mid_next = 0usize;
    let mut nonprog2 = 0usize;
    loop {
        let batch = sliced_doc.highlight(ByteRange { start: from, end: sliced_doc.len_bytes() }, Duration::from_micros(50));
        calls2 += 1;
        if calls2 > 500 { break; }
        if !sliced_source.is_char_boundary(batch.next_from as usize) {
            mid_next += 1;
        }
        if batch.next_from <= from && !batch.complete {
            nonprog2 += 1;
        }
        if !boundaries_ok(&sliced_source, &batch.tokens) {
            cases.observe("sliced-block-edge", format!("mid-char token in batch calls={calls2} next_from={}", batch.next_from));
        }
        for token in batch.tokens {
            match merged2.last_mut() {
                Some(last) if last.kind == token.kind && last.range.end == token.range.start => {
                    last.range.end = token.range.end;
                }
                _ => merged2.push(token),
            }
        }
        from = batch.next_from;
        if batch.complete { break; }
    }
    cases.check(
        "tiny-slice-block-edge-crab-at-4095",
        calls2 <= 500 && nonprog2 == 0 && merged2 == sliced_full && boundaries_ok(&sliced_source, &merged2),
        format!("calls={calls2} non_progress={nonprog2} merged={} full={} boundaries={}", merged2.len(), sliced_full.len(), boundaries_ok(&sliced_source, &merged2)),
    );
    cases.observe("tiny-slice-block-edge-crab-at-4095", format!("next_from_mid_char_count={mid_next} final_from={from}"));
    let at4096 = sliced_doc.highlight(ByteRange { start: 4096, end: sliced_doc.len_bytes() }, Duration::from_secs(60));
    let expected4096 = clip_merge(&sliced_full, 4095, sliced_doc.len_bytes());
    cases.check(
        "range-start-4096-inside-crab",
        at4096.complete && at4096.tokens == expected4096 && boundaries_ok(&sliced_source, &at4096.tokens),
        format!("tokens={} expected={} complete={}", at4096.tokens.len(), expected4096.len(), at4096.complete),
    );
    let mut docp = Document::open(&reg, rust, &source).expect("open pending");
    let at = source.find("value + 42").expect("edit pos") as u32;
    let edit = input_edit(&source, ByteRange { start: at, end: at }, "x").expect("edit");
    docp.edited(&[edit]);
    let pend = docp.highlight(ByteRange { start: crab + 1, end: crab + 30 }, Duration::from_secs(60));
    cases.check("pending-edits-mid-char", pend.tokens.is_empty() && !pend.complete, format!("tokens={} complete={}", pend.tokens.len(), pend.complete));
    cases.observe("pending-edits-mid-char", format!("next_from={} is_boundary={}", pend.next_from, source.is_char_boundary(pend.next_from as usize)));
    cases.done("syntax-snap")
}

struct Capture {
    events: Arc<Mutex<Vec<String>>>,
}

struct Visit {
    fields: Vec<String>,
}

impl tracing::field::Visit for Visit {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.fields.push(format!("{}={value:?}", field.name()));
    }
}

impl tracing::Subscriber for Capture {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut visitor = Visit { fields: Vec::new() };
        event.record(&mut visitor);
        self.events.lock().expect("capture lock").push(visitor.fields.join(" "));
    }
    fn enter(&self, _span: &tracing::span::Id) {}
    fn exit(&self, _span: &tracing::span::Id) {}
}

fn broken_spec(id: &str) -> PackSpec {
    let packs = scode_languages::builtin_packs().expect("builtin packs");
    let mut spec = packs.into_iter().find(|s| s.id == "rust").expect("rust spec");
    spec.id = id.to_string();
    spec.extensions = vec!["brokentest".to_string()];
    spec.folds_query = Some("(function_item @fold".to_string());
    spec.brackets_query = Some("(((".to_string());
    spec
}

fn count_events(events: &Arc<Mutex<Vec<String>>>, needle: &str) -> usize {
    events.lock().expect("capture lock").iter().filter(|e| e.contains(needle)).count()
}

pub fn lazy_warn() -> i32 {
    let mut cases = Cases { failures: 0 };
    let captured = Arc::new(Mutex::new(Vec::new()));
    let dispatch = tracing::Dispatch::new(Capture { events: Arc::clone(&captured) });
    let pack = tracing::dispatcher::with_default(&dispatch, || {
        let (pack, warnings) = Pack::compile(broken_spec("broken-w35")).expect("compile");
        assert!(warnings.is_empty());
        assert!(pack.folds().is_none());
        assert!(pack.folds().is_none());
        assert!(pack.brackets().is_none());
        assert!(pack.brackets().is_none());
        pack
    });
    let total = count_events(&captured, "broken-w35");
    let folds_events = count_events(&captured, "Folds");
    let brackets_events = count_events(&captured, "Brackets");
    cases.check("single-thread-warn-once-per-aspect", total == 2 && folds_events == 1 && brackets_events == 1, format!("total={total} folds={folds_events} brackets={brackets_events} events={:?}", captured.lock().expect("lock")));
    cases.check("single-thread-drain-still-two", pack.drain_warnings().len() == 2, String::new());
    let captured2 = Arc::new(Mutex::new(Vec::new()));
    let (pack2, _w) = Pack::compile(broken_spec("broken-w35-concurrent")).expect("compile concurrent");
    let pack2 = Arc::new(pack2);
    let barrier = Arc::new(Barrier::new(32));
    std::thread::scope(|scope| {
        for _ in 0..32 {
            let pack2 = Arc::clone(&pack2);
            let barrier = Arc::clone(&barrier);
            let captured2 = Arc::clone(&captured2);
            scope.spawn(move || {
                let dispatch = tracing::Dispatch::new(Capture { events: captured2 });
                barrier.wait();
                tracing::dispatcher::with_default(&dispatch, || {
                    let _ = pack2.folds();
                    let _ = pack2.brackets();
                });
            });
        }
    });
    let total2 = count_events(&captured2, "broken-w35-concurrent");
    cases.check("concurrent-warn-once-per-aspect", total2 == 2, format!("total={total2} events={:?}", captured2.lock().expect("lock")));
    cases.check("concurrent-drain-two", pack2.drain_warnings().len() == 2, String::new());
    let captured3 = Arc::new(Mutex::new(Vec::new()));
    let dispatch3 = tracing::Dispatch::new(Capture { events: Arc::clone(&captured3) });
    let packs = scode_languages::builtin_packs().expect("builtin packs");
    let rust_spec = packs.into_iter().find(|s| s.id == "rust").expect("rust spec");
    tracing::dispatcher::with_default(&dispatch3, || {
        let (pack3, warnings) = Pack::compile(rust_spec).expect("compile valid");
        assert!(warnings.is_empty());
        assert!(pack3.folds().is_some());
        assert!(pack3.brackets().is_some());
    });
    cases.check("valid-pack-no-warn", count_events(&captured3, "rust") == 0, format!("events={:?}", captured3.lock().expect("lock")));
    let (pack4, _w4) = Pack::compile(broken_spec("broken-w35-nosub")).expect("compile nosub");
    assert!(pack4.folds().is_none());
    let drained4 = pack4.drain_warnings();
    cases.observe("no-subscriber-first-use", format!("drained={} (warn event had no subscriber in this process; drain is the only in-process record)", drained4.len()));
    cases.done("lazy-warn")
}

struct CapSink {
    token: Option<CancelToken>,
    gen: u64,
    cancel_on_match: Option<usize>,
    cancel_in_on_file: bool,
    cancel_in_on_done: bool,
    count: usize,
    done_calls: usize,
    files: Vec<PathBuf>,
    done_after_cancel: usize,
}

impl CapSink {
    fn new(token: CancelToken) -> Self {
        let gen = token.generation();
        Self { token: Some(token), gen, cancel_on_match: None, cancel_in_on_file: false, cancel_in_on_done: false, count: 0, done_calls: 0, files: Vec::new(), done_after_cancel: 0 }
    }
}

impl MatchSink for CapSink {
    fn on_file(&mut self, path: &Path) -> bool {
        self.files.push(path.to_path_buf());
        if self.cancel_in_on_file {
            if let Some(t) = &self.token {
                t.cancel();
            }
        }
        true
    }
    fn on_match(&mut self, _m: &FileMatch) -> bool {
        self.count += 1;
        if self.cancel_on_match == Some(self.count) {
            if let Some(t) = &self.token {
                t.cancel();
            }
        }
        true
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[FileMatch]) {
        self.done_calls += 1;
        if let Some(t) = &self.token {
            if !t.is_current(self.gen) {
                self.done_after_cancel += 1;
            }
            if self.cancel_in_on_done && self.done_calls == 1 {
                t.cancel();
            }
        }
    }
}

fn needle_query(max_results: usize) -> TextQuery {
    TextQuery { pattern: "needle".to_string(), case: Case::Sensitive, max_results, ..TextQuery::default() }
}

fn probe_root(tag: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| PathBuf::from("target"));
    base.join(format!("w35-probe-{tag}-{}", std::process::id()))
}

fn write_files(root: &Path, nfiles: usize, per_file: usize) {
    std::fs::create_dir_all(root).expect("root");
    for i in 0..nfiles {
        let mut content = String::new();
        for _ in 0..per_file {
            content.push_str("needle");
            content.push(nl());
        }
        std::fs::write(root.join(format!("f{i}.txt")), content).expect("write");
    }
}

pub fn search_cap_cancel() -> i32 {
    let mut cases = Cases { failures: 0 };
    let root = probe_root("capcancel");
    let _ = std::fs::remove_dir_all(&root);
    write_files(&root, 5, 1);
    let token = CancelToken::new();
    let mut sink = CapSink::new(token.clone());
    sink.cancel_on_match = Some(5);
    let report = search_text(None, &root, &needle_query(100), &mut sink, &token, 1).expect("disk final cancel");
    cases.check("disk-cancel-final-match", sink.count == 5 && report.cancelled && sink.done_calls == 4 && sink.done_after_cancel == 0, format!("count={} done={} after_cancel={} files={} report={report:?}", sink.count, sink.done_calls, sink.done_after_cancel, sink.files.len()));
    let token = CancelToken::new();
    let mut sink = CapSink::new(token.clone());
    sink.cancel_on_match = Some(5);
    let report = search_slice(Path::new("x.txt"), "needleneedle".as_bytes(), &needle_query(100), &mut sink, &token);
    let _ = report;
    let mut slice_content = String::new();
    for _ in 0..5 {
        slice_content.push_str("needle");
        slice_content.push(nl());
    }
    let token = CancelToken::new();
    let mut sink = CapSink::new(token.clone());
    sink.cancel_on_match = Some(5);
    let report = search_slice(Path::new("x.txt"), slice_content.as_bytes(), &needle_query(100), &mut sink, &token).expect("slice final cancel");
    cases.check("slice-cancel-final-match", sink.count == 5 && report.cancelled && sink.done_calls == 0 && sink.done_after_cancel == 0, format!("count={} done={} after_cancel={} report={report:?}", sink.count, sink.done_calls, sink.done_after_cancel));
    let root2 = probe_root("capcancel2");
    let _ = std::fs::remove_dir_all(&root2);
    write_files(&root2, 3, 2);
    let token = CancelToken::new();
    let mut sink = CapSink::new(token.clone());
    sink.cancel_on_match = Some(2);
    let report = search_text(None, &root2, &needle_query(2), &mut sink, &token, 1).expect("disk cap cancel");
    cases.check("disk-cap-and-cancel-at-cap", sink.count == 2 && report.cancelled && sink.done_calls == 0, format!("count={} done={} files={} report={report:?}", sink.count, sink.done_calls, sink.files.len()));
    let token = CancelToken::new();
    let mut sink = CapSink::new(token.clone());
    let report = search_text(None, &root2, &needle_query(3), &mut sink, &token, 1).expect("disk cap no cancel");
    cases.check("disk-cap-prefix-done", sink.count == 3 && sink.done_calls == 2 && report.truncated, format!("count={} done={} files={} report={report:?}", sink.count, sink.done_calls, sink.files.len()));
    let token = CancelToken::new();
    let mut sink = CapSink::new(token.clone());
    sink.cancel_on_match = Some(2);
    let report = search_slice(Path::new("x.txt"), slice_content.as_bytes(), &needle_query(2), &mut sink, &token).expect("slice cap cancel");
    cases.check("slice-cap-and-cancel-at-cap", sink.count == 2 && report.cancelled && sink.done_calls == 0, format!("count={} done={} report={report:?}", sink.count, sink.done_calls));
    let token = CancelToken::new();
    let mut sink = CapSink::new(token.clone());
    sink.cancel_in_on_file = true;
    let report = search_text(None, &root2, &needle_query(100), &mut sink, &token, 1).expect("disk cancel in on_file");
    cases.check("disk-cancel-in-on-file", sink.count == 0 && sink.done_calls == 0 && report.cancelled && sink.files.len() == 1, format!("count={} done={} files={} report={report:?}", sink.count, sink.done_calls, sink.files.len()));
    let token = CancelToken::new();
    let mut sink = CapSink::new(token.clone());
    sink.cancel_in_on_file = true;
    let report = search_slice(Path::new("x.txt"), slice_content.as_bytes(), &needle_query(100), &mut sink, &token).expect("slice cancel in on_file");
    cases.check("slice-cancel-in-on-file", sink.count == 0 && sink.done_calls == 0 && report.cancelled, format!("count={} done={} report={report:?}", sink.count, sink.done_calls));
    let token = CancelToken::new();
    let mut sink = CapSink::new(token.clone());
    sink.cancel_in_on_done = true;
    let report = search_text(None, &root2, &needle_query(100), &mut sink, &token, 1).expect("disk cancel in on_file_done");
    cases.check("disk-cancel-in-on-file-done", sink.count == 2 && sink.done_calls == 1 && report.cancelled && sink.files.len() == 1, format!("count={} done={} files={} report={report:?}", sink.count, sink.done_calls, sink.files.len()));
    let root3 = probe_root("capcancel3");
    let _ = std::fs::remove_dir_all(&root3);
    write_files(&root3, 200, 20);
    let token = CancelToken::new();
    let mut sink = CapSink::new(token.clone());
    let token2 = token.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(2));
        token2.cancel();
    });
    let report = search_text(None, &root3, &needle_query(100000), &mut sink, &token, 1).expect("concurrent cancel");
    let _ = canceller.join();
    cases.observe("concurrent-external-cancel", format!("count={} done={} done_after_cancel={} cancelled={}", sink.count, sink.done_calls, sink.done_after_cancel, report.cancelled));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root2);
    let _ = std::fs::remove_dir_all(&root3);
    cases.done("search-cap-cancel")
}

pub fn watch_concurrent() -> i32 {
    let mut cases = Cases { failures: 0 };
    let base = probe_root("watchfff");
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("root");
    let storage_root = base.join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::write(root.join("a.rs"), "fn a() {}").expect("write a");
    let index = FffIndex::open(&root, &StoragePaths::new(storage_root)).expect("open fff");
    let started = Instant::now();
    let results: Vec<(Duration, Result<scode_index::WatchHandle, String>)> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..16 {
            let index_ref = &index;
            handles.push(scope.spawn(move || {
                let t0 = Instant::now();
                let result = index_ref.watch().map_err(|e| format!("{} {}", e.code.as_str(), e.message));
                (t0.elapsed(), result)
            }));
        }
        let mut out = Vec::new();
        for h in handles {
            out.push(h.join().expect("watch thread panic"));
        }
        out
    });
    let mut ok_handles = Vec::new();
    let mut ok_count = 0usize;
    let mut min_ms = u128::MAX;
    let mut max_ms = 0u128;
    for (elapsed, result) in results {
        let ms = elapsed.as_millis();
        if ms < min_ms { min_ms = ms; }
        if ms > max_ms { max_ms = ms; }
        match result {
            Ok(handle) => {
                ok_count += 1;
                ok_handles.push(handle);
            }
            Err(e) => println!("OBSERVE watch-concurrent err={e} elapsed_ms={ms}"),
        }
    }
    cases.observe("watch-concurrent-timing", format!("ok={ok_count} min_ms={min_ms} max_ms={max_ms} total_ms={}", started.elapsed().as_millis()));
    cases.check("watch-concurrent-all-ok", ok_count == 16, format!("ok={ok_count}"));
    std::fs::write(root.join("zz.rs"), "fn zz() {}").expect("write zz");
    let mut got_event = false;
    if let Some(handle) = ok_handles.first() {
        if let Ok(batch) = handle.recv_timeout(Duration::from_secs(8)) {
            got_event = batch.iter().any(|ev| ev.path.file_name().map(|n| n == "zz.rs").unwrap_or(false));
            println!("OBSERVE watch-concurrent batch={:?}", batch.iter().map(|ev| ev.path.clone()).collect::<Vec<_>>());
        }
    }
    cases.check("watch-concurrent-event-after-ok", got_event, format!("got_event={got_event}"));
    drop(ok_handles);
    let close_started = Instant::now();
    let close_result = index.close();
    cases.check("watch-concurrent-close", close_result.is_ok(), format!("close_ms={} result={close_result:?}", close_started.elapsed().as_millis()));
    let _ = std::fs::remove_dir_all(&base);
    cases.done("watch-concurrent")
}

fn sim_hc_style(grammar: &tree_sitter::Language, highlights_query: &str) -> tree_sitter::Query {
    let injection_query = "";
    let locals_query = "";
    let mut query_source = String::with_capacity(injection_query.len() + locals_query.len() + highlights_query.len());
    query_source.push_str(injection_query);
    let locals_query_offset = injection_query.len();
    query_source.push_str(locals_query);
    let highlights_query_offset = injection_query.len() + locals_query.len();
    query_source.push_str(highlights_query);
    let mut query = tree_sitter::Query::new(grammar, &query_source).expect("hc-style query");
    let mut locals_pattern_index = 0usize;
    let mut highlights_pattern_index = 0usize;
    for i in 0..query.pattern_count() {
        let pattern_offset = query.start_byte_for_pattern(i);
        if pattern_offset < highlights_query_offset {
            highlights_pattern_index += 1;
            if pattern_offset < locals_query_offset {
                locals_pattern_index += 1;
            }
        }
    }
    let mut combined_injections_query = tree_sitter::Query::new(grammar, injection_query).expect("hc-style injections query");
    for pattern_index in 0..locals_pattern_index {
        let settings = query.property_settings(pattern_index);
        if settings.iter().any(|s| &*s.key == "injection.combined") {
            query.disable_pattern(pattern_index);
        } else {
            combined_injections_query.disable_pattern(pattern_index);
        }
    }
    for i in 0..query.pattern_count() {
        let non_local = query.property_predicates(i).iter().any(|(prop, positive)| !*positive && prop.key.as_ref() == "local");
        std::hint::black_box(non_local);
    }
    std::hint::black_box((highlights_pattern_index, &combined_injections_query));
    query
}

pub fn hc_real() -> i32 {
    let mut cases = Cases { failures: 0 };
    let packs = scode_languages::builtin_packs().expect("builtin packs");
    let mut spec = packs.into_iter().find(|s| s.id == "rust").expect("rust spec");
    spec.folds_query = None;
    spec.brackets_query = None;
    let grammar = spec.grammar.clone();
    let highlights_query = spec.highlights_query.clone();
    for _ in 0..2 {
        std::hint::black_box(Pack::compile(spec.clone()).expect("warm pack").0.id.len());
        std::hint::black_box(sim_hc_style(&grammar, &highlights_query).pattern_count());
        std::hint::black_box(tree_sitter::Query::new(&grammar, &highlights_query).expect("warm direct").pattern_count());
        std::hint::black_box(tree_sitter_highlight::HighlightConfiguration::new(grammar.clone(), "rust", &highlights_query, "", "").expect("warm hc").query.pattern_count());
    }
    let reps = 15usize;
    let mut pack_min = f64::INFINITY;
    let mut direct_min = f64::INFINITY;
    let mut sim_min = f64::INFINITY;
    let mut real_min = f64::INFINITY;
    for _ in 0..reps {
        let t0 = Instant::now();
        let (pack, warnings) = Pack::compile(spec.clone()).expect("pack");
        pack_min = pack_min.min(t0.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box((pack.id.len(), warnings.len()));
        let t0 = Instant::now();
        let query = tree_sitter::Query::new(&grammar, &highlights_query).expect("direct");
        direct_min = direct_min.min(t0.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(query.pattern_count());
        let t0 = Instant::now();
        let query = sim_hc_style(&grammar, &highlights_query);
        sim_min = sim_min.min(t0.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(query.pattern_count());
        let t0 = Instant::now();
        let config = tree_sitter_highlight::HighlightConfiguration::new(grammar.clone(), "rust", &highlights_query, "", "").expect("real hc");
        real_min = real_min.min(t0.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(config.query.pattern_count());
    }
    println!("hc-real pack_min={pack_min:.3}ms direct_min={direct_min:.3}ms sim_min={sim_min:.3}ms real_min={real_min:.3}ms sim_minus_real={:.3}ms real_minus_direct={:.3}ms", sim_min - real_min, real_min - direct_min);
    cases.check("hc-simulation-close-to-real", (sim_min - real_min).abs() < 1.0, format!("sim={sim_min:.3} real={real_min:.3}"));
    cases.check("direct-beats-real-hc-by-1ms", direct_min + 1.0 <= real_min, format!("direct={direct_min:.3} real={real_min:.3}"));
    cases.done("hc-real")
}
