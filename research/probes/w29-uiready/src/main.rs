//! w29-uiready probe: (mode `dto`) JSON round-trips every `Serialize`
//! public DTO of `scode-proto` and prints its exact wire shape, with the
//! u64→JS-number precision check; (mode `sync`) times every sync-candidate
//! `scode-app` call on a 10k-line Rust document (untrusted project: no LSP),
//! p50/min/p95 + allocs/bytes per op, against memcpy and memchr oracles.

#![deny(unsafe_code)]

#[allow(unsafe_code)]
mod alloc_tracker;

use alloc_tracker::{AllocDelta, AllocSnapshot, CountingAllocator};
use scode_app::{
    App, AppConfig, AppEvent, DirtyPolicy, DocHandle, FindQuery, ProjectHandle, ReplaceScope,
    TrustDecision,
};
use scode_proto::{
    ByteEdit, ByteOffset, ByteRange, ChangeOrigin, DocDelta, DocId, DocumentConfig,
    DocumentConfigPatch, EditList, EditorConfig, EditorConfigPatch, EolKind, ErrorCode,
    LineCol, LineColByte, LineColRange, RequestId, Revision, ScodeError, TextEdit, Utf16Offset,
    Utf16Range, WorkspaceConfig, WorkspaceConfigPatch,
};

use serde::de::DeserializeOwned;
use std::fmt::Debug;
use std::hint::black_box;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[global_allocator]
static ALLOC: CountingAllocator = CountingAllocator;

fn loadavg() -> f64 {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse().ok()))
        .unwrap_or(f64::NAN)
}

fn cache_dir(label: &str) -> PathBuf {
    let base = PathBuf::from(std::env::var("HOME").expect("HOME")).join("cache/w29-uiready");
    let dir = base.join(format!("{label}-{}-{}", std::process::id(), nanos()));
    std::fs::create_dir_all(&dir).expect("create cache dir");
    dir
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

// ---------------------------------------------------------------- dto mode

fn rt<T>(name: &str, v: T) -> bool
where
    T: serde::Serialize + DeserializeOwned + PartialEq + Debug,
{
    let json = serde_json::to_string(&v).expect("serialize");
    let back: T = serde_json::from_str(&json).expect("deserialize");
    let ok = back == v;
    println!("{ok}\t{name}\t{json}");
    ok
}

fn dto_mode() {
    let mut all_ok = true;
    println!("round_trip\ttype\twire_json");
    all_ok &= rt("DocId", DocId::new(7));
    all_ok &= rt("Revision(2^53+1)", Revision::new((1u64 << 53) + 1));
    all_ok &= rt("RequestId", RequestId::new(3));
    all_ok &= rt("ByteOffset", ByteOffset::new(5));
    all_ok &= rt("Utf16Offset", Utf16Offset::new(6));
    all_ok &= rt("ByteRange", ByteRange { start: 1, end: 9 });
    all_ok &= rt("Utf16Range", Utf16Range { start: 1, end: 9 });
    all_ok &= rt("LineCol", LineCol::new(2, 3));
    all_ok &= rt("LineColByte", LineColByte::new(2, 3));
    all_ok &= rt("LineColRange", LineColRange { start: LineCol::new(1, 2), end: LineCol::new(3, 4) });
    all_ok &= rt("EolKind::CrLf", EolKind::CrLf);
    all_ok &= rt("TextEdit", TextEdit { start_utf16: 1, end_utf16: 2, new_text: "x".into() });
    all_ok &= rt("ByteEdit", ByteEdit { start_byte: 1, end_byte: 2, new_text: "y".into() });
    let mut edits: EditList = EditList::new();
    edits.push(TextEdit::insert(0, "a"));
    edits.push(TextEdit::delete(2, 3).unwrap());
    all_ok &= rt("EditList(2)", edits.clone());
    all_ok &= rt("ChangeOrigin", ChangeOrigin::ExternalReload);
    all_ok &= rt(
        "DocDelta",
        DocDelta::new(DocId::new(1), Revision::ZERO, Revision::new(1), ChangeOrigin::UserTyping, edits, 42),
    );
    all_ok &= rt("ErrorCode::LspTimeout", ErrorCode::LspTimeout);
    all_ok &= rt(
        "ScodeError(minimal)",
        ScodeError::new(ErrorCode::Io, "disk full"),
    );
    all_ok &= rt(
        "ScodeError(full)",
        ScodeError::new(ErrorCode::LspTimeout, "slow")
            .with_detail("rust-analyzer did not answer")
            .with_retryable(true)
            .with_source("rust-analyzer"),
    );
    all_ok &= rt("DocumentConfig", DocumentConfig::default());
    all_ok &= rt("EditorConfig", EditorConfig::default());
    all_ok &= rt("WorkspaceConfig", WorkspaceConfig::default());
    all_ok &= rt("DocumentConfigPatch", DocumentConfigPatch::default());
    all_ok &= rt("EditorConfigPatch", EditorConfigPatch::default());
    all_ok &= rt("WorkspaceConfigPatch", WorkspaceConfigPatch::empty());

    println!("\nprecision\tvalue\tjson\tsame_after_f64");
    for (label, n) in [
        ("Revision(2^53)", 1u64 << 53),
        ("Revision(2^53+1)", (1u64 << 53) + 1),
        ("Revision(u64::MAX)", u64::MAX),
        ("RequestId(u64::MAX)", u64::MAX),
    ] {
        let json = serde_json::to_string(&n).unwrap();
        let back: serde_json::Value = serde_json::from_str(&json).unwrap();
        let as_f64 = back.as_f64().unwrap();
        println!("{label}\t{n}\t{json}\t{}", (as_f64 as u64) == n);
    }
    println!("\nDTO_ROUND_TRIP_ALL_OK={all_ok}");
}

// --------------------------------------------------------------- sync mode

struct Row {
    name: &'static str,
    p50_us: f64,
    min_us: f64,
    p95_us: f64,
    allocs: f64,
    bytes: f64,
}

fn measure<R, F: FnMut(usize) -> R>(name: &'static str, warmup: usize, iters: usize, mut f: F) -> Row {
    for i in 0..warmup {
        black_box(f(i));
    }
    let mut times = vec![0u128; iters];
    let start = AllocSnapshot::now();
    for (i, t) in times.iter_mut().enumerate() {
        let a = Instant::now();
        let out = f(i);
        *t = a.elapsed().as_nanos();
        black_box(&out);
    }
    let d = AllocDelta::since(start);
    times.sort_unstable();
    let p95_idx = ((iters as f64 * 0.95).ceil() as usize).saturating_sub(1);
    Row {
        name,
        p50_us: times[iters / 2] as f64 / 1000.0,
        min_us: times[0] as f64 / 1000.0,
        p95_us: times[p95_idx] as f64 / 1000.0,
        allocs: d.alloc_count as f64 / iters as f64,
        bytes: d.bytes_allocated as f64 / iters as f64,
    }
}

fn print_row(r: &Row) {
    println!(
        "{:<44} p50 {:>10.1} us  min {:>10.1} us  p95 {:>10.1} us  allocs/op {:>7.1}  bytes/op {:>10.0}",
        r.name, r.p50_us, r.min_us, r.p95_us, r.allocs, r.bytes
    );
}

fn text_1k() -> String {
    let mut s = String::with_capacity(1024 * 48);
    for i in 0..1024 {
        s.push_str(&format!("fn function_{i}() -> i32 {{ let value = {i}; value }}\n"));
    }
    s
}

fn text_10k() -> String {
    let mut s = String::with_capacity(10_000 * 48);
    for i in 0..10_000 {
        s.push_str(&format!("fn function_{i}() -> i32 {{ let value = {i}; value }}\n"));
    }
    s
}

fn wait_index_ready(app: &App, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let batch = app.poll_events(Duration::from_millis(20));
        if batch.iter().any(|ev| matches!(ev, AppEvent::IndexReady { complete: true, .. })) {
            return;
        }
        assert!(Instant::now() < deadline, "IndexReady complete never arrived");
    }
}

fn sync_mode() {
    let dir = cache_dir("sync");
    let root = dir.join("proj");
    let storage = dir.join("storage");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(&storage).unwrap();
    let text = text_10k();
    std::fs::write(root.join("src/big.rs"), &text).unwrap();
    for i in 0..40 {
        std::fs::write(root.join(format!("src/mod_{i}.rs")), format!("pub fn m{i}() {{}}\n")).unwrap();
    }
    println!("loadavg_start={:.2}", loadavg());
    println!("doc: {} lines, {} bytes (UTF-8), {} UTF-16 units", 10_000usize, text.len(), text.encode_utf16().count());

    // Oracles over the working set.
    let bytes = text.as_bytes().to_vec();
    let mut dst = vec![0u8; bytes.len()];
    let cp = measure("ORACLE memcpy(doc bytes)", 3, 30, |_| {
        dst.copy_from_slice(&bytes);
        black_box(&dst);
    });
    print_row(&cp);
    let mc = measure("ORACLE memchr(b'\\n', doc)", 3, 30, |_| {
        memchr::memchr(b'\n', black_box(&bytes)).expect("newline")
    });
    print_row(&mc);
    drop((dst, bytes));

    // Lifecycle context (not sync-candidates; the UI calls them once).
    let t_new = measure("App::new (packs registered, runtime)", 1, 10, |_| {
        App::new(AppConfig::with_storage_root(storage.join("lt")))
            .expect("app")
    });
    print_row(&t_new);

    let app = App::new(AppConfig::with_storage_root(storage.clone())).expect("app");
    let t_open = measure("open_project(untrusted, 41 files)->ret", 0, 5, |i| {
        let p = app.open_project(&root, TrustDecision::Untrusted);
        wait_index_ready(&app, Duration::from_secs(10));
        app.close_project(p.unwrap(), DirtyPolicy::Discard).unwrap();
        black_box(i);
    });
    print_row(&t_open);
    let project: ProjectHandle = app.open_project(&root, TrustDecision::Untrusted).expect("open project");
    wait_index_ready(&app, Duration::from_secs(10));
    let big = root.join("src/big.rs");
    let t_open_doc = measure("open_document(10k lines) [close+open]", 2, 30, |_| {
        let d = app.open_document(project, &big).expect("open");
        app.close_document(project, d, DirtyPolicy::Discard).expect("close");
    });
    print_row(&t_open_doc);
    let doc: DocHandle = app.open_document(project, &big).expect("open doc");

    // Edit variants: toggle one char at the end (typing) and in the middle.
    let base = text.clone();
    let end_a = format!("{base}// x\n");
    let end_b = format!("{base}// y\n");
    let mut mid_a = base.clone();
    let mut mid_b = base.clone();
    let mid_byte = base.find("fn function_5000()").expect("mid") + 3;
    mid_a.replace_range(mid_byte..mid_byte + 1, "X");
    mid_b.replace_range(mid_byte..mid_byte + 1, "Y");
    let mut toggle = false;
    macro_rules! cur_end {
        () => {
            if toggle { &end_b } else { &end_a }
        };
    }
    macro_rules! cur_mid {
        () => {
            if toggle { &mid_b } else { &mid_a }
        };
    }
    let rows = [
        measure("document_edited 1-char toggle at END", 3, 30, |_| {
            toggle = !toggle;
            app.document_edited(doc, black_box(cur_end!())).expect("edit")
        }),
        measure("document_edited no-op echo (same value)", 3, 30, |_| {
            app.document_edited(doc, black_box(cur_end!())).expect("echo")
        }),
        measure("document_text (whole text clone)", 3, 30, |_| {
            app.document_text(doc).expect("text")
        }),
        measure("document (DocumentInfo)", 3, 30, |_| app.document(doc).expect("info")),
        measure("documents(project) [1 doc]", 3, 30, |_| app.documents(project)),
        measure("undo_boundary", 3, 30, |_| app.undo_boundary(doc)),
        measure("diagnostics (no client: cache path)", 3, 30, |_| app.diagnostics(doc)),
        measure("has_diagnostics", 3, 30, |_| app.has_diagnostics(doc)),
        measure("lsp_status(project)", 3, 30, |_| app.lsp_status(project)),
        measure("capabilities(root)", 3, 30, |_| app.capabilities(&root)),
        measure("find_in_document literal 'value'", 3, 30, |_| {
            app.find_in_document(doc, &FindQuery::literal("value")).expect("find")
        }),
        measure("find_in_document regex 'fn function_\\d+'", 3, 30, |_| {
            app.find_in_document(doc, &FindQuery::regex(r"fn function_\d+")).expect("find")
        }),
        measure("quick_open 'func' limit 50 (41 files)", 3, 30, |_| {
            app.quick_open(project, "func", 50).expect("qo")
        }),
        measure("palette 200 commands, 'fmt'", 3, 30, |_| {
            let cmds: Vec<&str> = (0..200).map(|i| COMMANDS[i % COMMANDS.len()]).collect();
            app.palette(&cmds, "fmt", 12)
        }),
        measure("poll_events(ZERO) idle", 3, 30, |_| app.poll_events(Duration::ZERO)),
    ];
    for r in &rows {
        print_row(r);
    }
    // A/B: same text as plain text (no syntax document) isolates the
    // syntax bookkeeping cost (pre_text clone + input_edits_for_delta).
    std::fs::write(root.join("plain.txt"), &base).unwrap();
    let plain = app.open_document(project, &root.join("plain.txt")).expect("plain");
    let plain_a = format!("{base}// x\n");
    let plain_b = format!("{base}// y\n");
    let mut ptoggle = false;
    let rows_ab = [
        measure("document_edited END, plain .txt (no syntax)", 3, 30, |_| {
            ptoggle = !ptoggle;
            app.document_edited(plain, black_box(if ptoggle { &plain_b } else { &plain_a })).expect("edit")
        }),
        measure("utf16_to_byte_in_str(text, len) [features.rs:58]", 3, 30, |_| {
            scode_doc::utf16_to_byte_in_str(black_box(&base), black_box(base.encode_utf16().count())).expect("u16")
        }),
        measure("pre_text clone + to_string (features.rs:45)", 3, 30, |_| {
            let pre = black_box(&base).clone();
            let evolving = pre.to_string();
            black_box(evolving)
        }),
        measure("ShadowDoc::observe END edit (scode-doc alone)", 3, 30, |_| {
            ptoggle = !ptoggle;
            let mut sd = scode_doc::ShadowDoc::new(scode_proto::DocId::new(99), black_box(if ptoggle { &base } else { &plain_a }));
            sd.observe(black_box(if ptoggle { &plain_a } else { &base })).expect("observe").map(|_| ())
        }),
    ];
    for r in &rows_ab {
        print_row(r);
    }
    let _ = app.close_document(project, plain, DirtyPolicy::Discard);
    // Reset to base before the mid-doc and syntax rows.
    app.document_edited(doc, &base).expect("reset");
    let rows2 = [
        measure("document_edited 1-char toggle at MIDDLE", 3, 30, |_| {
            toggle = !toggle;
            app.document_edited(doc, black_box(cur_mid!())).expect("edit")
        }),
        measure("apply_edits insert 1 line at END + echo", 3, 30, |_| {
            let len = app.document(doc).expect("info").len_utf16;
            app.apply_edits(doc, &[TextEdit::insert(len, "// z\n")], scode_app::EditOrigin::Programmatic).expect("apply")
        }),
        measure("replace_in_document One + echo", 3, 30, |_| {
            let m = app.find_in_document(doc, &FindQuery::literal("let value")).expect("find");
            let r = m[0].range;
            let edits = app.replace_in_document(doc, &FindQuery::literal("let value"), "let vlaue", ReplaceScope::One { range: r }).expect("replace");
            let t = app.document_text(doc).expect("text");
            app.document_edited(doc, &t).expect("echo");
            edits
        }),
        measure("folds", 3, 30, |_| app.folds(doc).expect("folds")),
        measure("bracket_at(mid byte)", 3, 30, |_| app.bracket_at(doc, mid_byte as u32 + 2).expect("bracket")),
        measure("highlight steady (no edit since last), budget 4ms", 3, 30, |_| {
            let len = app.document_text(doc).expect("text").len() as u32;
            app.highlight(doc, ByteRange { start: 0, end: len }, Duration::from_millis(4)).expect("hl")
        }),
        measure("edit(MIDDLE)+highlight reparse, budget 4ms", 3, 30, |_| {
            toggle = !toggle;
            app.document_edited(doc, black_box(cur_mid!())).expect("edit");
            let len = app.document(doc).expect("info").len_bytes as u32;
            app.highlight(doc, ByteRange { start: 0, end: len }, Duration::from_millis(4)).expect("hl")
        }),
    ];
    for r in &rows2 {
        print_row(r);
    }
    // Viewport (60 lines from line 5000) highlight: what NSH asks per slice.
    let line5000 = base.match_indices('\n').nth(4999).map(|m| m.0 as u32 + 1).expect("line 5000");
    let line5060 = base.match_indices('\n').nth(5059).map(|m| m.0 as u32 + 1).expect("line 5060");
    let vp = ByteRange { start: line5000, end: line5060 };
    let rows_vp = [
        measure("highlight viewport 60 lines, budget 4ms", 3, 30, |_| {
            app.highlight(doc, vp, Duration::from_millis(4)).expect("hl")
        }),
        measure("edit(MIDDLE)+highlight viewport 60 lines", 3, 30, |_| {
            toggle = !toggle;
            app.document_edited(doc, black_box(cur_mid!())).expect("edit");
            app.highlight(doc, vp, Duration::from_millis(4)).expect("hl")
        }),
    ];
    for r in &rows_vp {
        print_row(r);
    }
    // 050 §8 budget fixture: 1k-line Rust file (folds <= 1 ms, reparse <= 8 ms p95).
    std::fs::write(root.join("one_k.rs"), text_1k()).unwrap();
    let dok = app.open_document(project, &root.join("one_k.rs")).expect("1k");
    let t1k = app.document_text(dok).expect("t1k");
    let k_a = format!("{t1k}// x\n");
    let k_b = format!("{t1k}// y\n");
    let mut ktoggle = false;
    let len1k = t1k.len() as u32;
    let rows_1k = [
        measure("1k lines: folds", 3, 30, |_| app.folds(dok).expect("folds")),
        measure("1k lines: highlight whole doc, budget 4ms", 3, 30, |_| {
            app.highlight(dok, ByteRange { start: 0, end: len1k }, Duration::from_millis(4)).expect("hl")
        }),
        measure("1k lines: edit END + highlight whole doc", 3, 30, |_| {
            ktoggle = !ktoggle;
            app.document_edited(dok, black_box(if ktoggle { &k_b } else { &k_a })).expect("edit");
            app.highlight(dok, ByteRange { start: 0, end: len1k }, Duration::from_millis(4)).expect("hl")
        }),
        measure("1k lines: document_edited END (syntax doc)", 3, 30, |_| {
            ktoggle = !ktoggle;
            app.document_edited(dok, black_box(if ktoggle { &k_b } else { &k_a })).expect("edit")
        }),
    ];
    for r in &rows_1k {
        print_row(r);
    }
    let _ = app.close_document(project, dok, DirtyPolicy::Discard);
    // I/O class (one call each per iteration; the doc is dirty from the edits above).
    // reload mints a new handle each time: chain it.
    let mut cur = doc;
    let rows3 = [
        measure("save_document (10k lines, dirty)", 2, 30, |_| {
            app.document_edited(doc, &format!("{}// s\n", base)).expect("dirty").map(|_| ());
            app.save_document(doc).expect("save")
        }),
        measure("reload_document (read + recreate)", 2, 30, |_| {
            cur = app.reload_document(cur).expect("reload");
            black_box(cur)
        }),
    ];
    for r in &rows3 {
        print_row(r);
    }
    // poll_events with a 1 ms timeout (what a 3 ms poll loop costs).
    let r = measure("poll_events(1 ms timeout) idle", 3, 30, |_| app.poll_events(Duration::from_millis(1)));
    print_row(&r);
    let _ = app.close_project(project, DirtyPolicy::Discard);
    println!("loadavg_end={:.2}", loadavg());
    let _ = std::fs::remove_dir_all(&dir);
}

fn seq_mode() {
    let dir = cache_dir("seq");
    let root = dir.join("proj");
    let storage = dir.join("storage");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(&storage).unwrap();
    let base = text_10k();
    std::fs::write(root.join("src/big.rs"), &base).unwrap();
    let app = App::new(AppConfig::with_storage_root(storage.clone())).expect("app");
    let project = app.open_project(&root, TrustDecision::Untrusted).expect("open");
    wait_index_ready(&app, Duration::from_secs(10));
    let doc = app.open_document(project, &root.join("src/big.rs")).expect("doc");
    let mut mid = base.clone();
    let mid_byte = base.find("fn function_5000()").unwrap() + 3;
    mid.replace_range(mid_byte..mid_byte + 1, "X");
    println!("edit mid: {:?}", app.document_edited(doc, &mid).map(|d| d.map(|d| (d.from.as_u64(), d.to.as_u64(), d.edits_slice().len()))));
    for i in 0..3 {
        let len = app.document(doc).unwrap().len_utf16;
        let r = app.apply_edits(doc, &[TextEdit::insert(len, "// z\n")], scode_app::EditOrigin::Programmatic);
        println!("apply {i}: len={len} -> {:?}", r.map(|e| e.len()));
    }
    let info = app.document(doc).unwrap();
    println!("info rev={} dirty={} pending? len16={} bytes={}", info.revision.as_u64(), info.dirty, info.len_utf16, info.len_bytes);
    let t = app.document_text(doc).unwrap();
    println!("text head={:?} tail={:?} lines={}", &t[..40], &t[t.len()-40..], t.lines().count());
    println!("has fn function_1(: {}", t.contains("fn function_1("));
    println!("find fn function_1( -> {:?}", app.find_in_document(doc, &FindQuery::literal("fn function_1(")).map(|v| v.len()));
    println!("find value -> {:?}", app.find_in_document(doc, &FindQuery::literal("value")).map(|v| v.len()));
    let _ = app.close_project(project, DirtyPolicy::Discard);
}

const COMMANDS: [&str; 12] = [
    "editor: format document", "editor: toggle comment", "file: save", "file: save all",
    "view: toggle explorer", "view: toggle panel", "go: to line", "go: to definition",
    "lsp: restart server", "search: find in files", "preferences: open settings", "project: rename symbol",
];

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    match mode.as_str() {
        "dto" => dto_mode(),
        "sync" => sync_mode(),
        "seq" => seq_mode(),
        "debug" => {
            let text = text_10k();
            for pat in ["fn function_1(", "value", "fn function_5000()"] {
                let esc = regex::escape(pat);
                let re = regex::Regex::new(&esc);
                match re {
                    Ok(re) => println!("{pat:?} -> {esc:?} ok, captures={}", re.captures_iter(&text).count()),
                    Err(e) => println!("{pat:?} -> {esc:?} ERR {e}"),
                }
            }
        }
        other => {
            eprintln!("usage: w29-uiready-probe <dto|sync> (got {other:?})");
            std::process::exit(2);
        }
    }
}
