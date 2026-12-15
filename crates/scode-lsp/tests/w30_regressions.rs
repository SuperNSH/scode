use scode_lsp::features::path_to_file_uri;
use scode_lsp::mock_server::{mock_args, mock_exe, wait_for_record};
use scode_lsp::positions::{PositionEncoding, utf16_offset_to_lsp};
use scode_lsp::router::{Recipe, Recipes};
use scode_lsp::server::{DiagnosticsStore, ServerState};
use scode_lsp::sync::{DocumentSync, SyncConfig};
use scode_lsp::transport::{CappedLspReader, encode_frame};
use scode_lsp::{Client, ClientConfig, WorkspaceTrust};
use scode_proto::{ChangeOrigin, DocDelta, DocId, EditList, LineCol, Revision, TextEdit};
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::io::BufReader;

// Thread-local counting allocator: counts only on the thread that holds the
// `serial()` guard, so a tokio runtime winding down from a previous test
// cannot leak allocations into the next test's measurement window (the
// measured paths here all run on the calling thread; the pattern is the one
// `scode-doc/tests/diff_edge_cases.rs` has used since W3).
use std::cell::Cell;

thread_local! {
    static ALLOC_MEASURING: Cell<bool> = const { Cell::new(false) };
    static ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
}
static SERIAL: Mutex<()> = Mutex::new(());

struct Counting;

#[global_allocator]
static GLOBAL: Counting = Counting;

fn record_counted_alloc() {
    if ALLOC_MEASURING.try_with(|c| c.get()).unwrap_or(false) {
        let _ = ALLOC_COUNT.try_with(|c| c.set(c.get() + 1));
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_counted_alloc();
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

fn alloc_snapshot() -> usize {
    ALLOC_COUNT.try_with(|c| c.get()).unwrap_or(0)
}

struct Serial {
    _guard: MutexGuard<'static, ()>,
    restore: bool,
}

impl Drop for Serial {
    fn drop(&mut self) {
        if self.restore {
            let _ = ALLOC_MEASURING.try_with(|c| c.set(false));
        }
    }
}

fn serial() -> Serial {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let was = ALLOC_MEASURING.try_with(|c| c.get()).unwrap_or(false);
    let _ = ALLOC_MEASURING.try_with(|c| c.set(true));
    Serial {
        _guard: guard,
        restore: !was,
    }
}

#[test]
fn mock_server_entry() {
    scode_lsp::mock_server::maybe_run_mock_server();
}

fn voluntary_switches() -> u64 {
    let mut total: u64 = 0;
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
        return 0;
    };
    for entry in tasks.flatten() {
        let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
            continue;
        };
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
                total += rest.trim().parse::<u64>().unwrap_or(0);
            }
        }
    }
    total
}

fn text_lines(total_bytes: usize) -> String {
    let line = "line 01234 some ordinary content here\n";
    let mut text = String::with_capacity(total_bytes + line.len());
    while text.len() < total_bytes {
        text.push_str(line);
    }
    text.truncate(total_bytes);
    while !text.is_char_boundary(text.len()) {
        text.pop();
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

fn make_delta(doc: DocId, from: u64, edits: Vec<TextEdit>, full_len: u32) -> DocDelta {
    let mut list = EditList::new();
    list.extend(edits);
    DocDelta::new(
        doc,
        Revision::new(from),
        Revision::new(from + 1),
        ChangeOrigin::UserTyping,
        list,
        full_len,
    )
}

struct MockClient {
    rt: tokio::runtime::Runtime,
    client: Arc<Client>,
    dir: tempfile::TempDir,
    record: PathBuf,
    doc: DocId,
    uri: String,
}

fn mock_client(script: &str, configure: &dyn Fn(&mut ClientConfig)) -> MockClient {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let file = root.join("main.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();
    let uri = path_to_file_uri(&file);
    let record = root.join("mock-record.txt");
    let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), script.into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into_boxed_str(),
    );
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    let mut config = ClientConfig::new(root);
    config.recipes = recipes;
    config.supervisor_config.backoff_base = Duration::from_millis(20);
    config.supervisor_config.init_timeout = Duration::from_secs(5);
    config.supervisor_config.request_timeout = Duration::from_secs(5);
    config.supervisor_config.shutdown_timeout = Duration::from_millis(600);
    config.request_timeout = Duration::from_secs(5);
    configure(&mut config);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let client = Client::start(config, WorkspaceTrust::Trusted, rt.handle().clone()).unwrap();
    MockClient {
        rt,
        client: Arc::new(client),
        dir,
        record,
        doc: DocId::new(1),
        uri,
    }
}

fn wait_ready(h: &MockClient) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = h.client.status();
        if status
            .iter()
            .any(|s| s.server_id.as_ref() == "mock" && s.state == ServerState::Ready)
        {
            return;
        }
        assert!(Instant::now() < deadline, "server never Ready: {status:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn teardown(h: MockClient) {
    let MockClient {
        rt,
        client,
        dir: _dir,
        record: _record,
        doc: _doc,
        uri: _uri,
    } = h;
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}

#[test]
fn o2_did_change_allocs_on_1mb_doc() {
    let _serial = serial();
    let text = text_lines(1_000_000);
    let sync = DocumentSync::new(SyncConfig::default());
    let doc = DocId::new(9101);
    sync.did_open(doc, "file:///w30-o2.rs", "rust", &text)
        .unwrap();
    let len_utf16 = sync.coords(doc).unwrap().len_utf16();
    let delta = make_delta(doc, 0, vec![TextEdit::insert(0, "y")], len_utf16 + 1);
    let before = alloc_snapshot();
    sync.did_change(&delta).unwrap();
    let allocs = alloc_snapshot().saturating_sub(before);
    eprintln!("o2 did_change 1MB allocs={allocs}");
    assert!(
        allocs <= 20,
        "O2 regression: did_change on 1MB doc allocated {allocs} times (bound 20, pre-fix ~1103)"
    );
    let snapshot = sync.text_snapshot(doc).unwrap();
    assert!(snapshot.starts_with('y'));
    assert_eq!(snapshot.len(), text.len() + 1);
}

#[test]
fn o5_flush_peek_shares_change_text() {
    let _serial = serial();
    let sync = DocumentSync::new(SyncConfig::default());
    let doc = DocId::new(9102);
    sync.did_open(doc, "file:///w30-o5.rs", "rust", "").unwrap();
    let chunk = "z".repeat(4096);
    for i in 0..200u64 {
        let at = (i as u32) * 4096;
        let delta = make_delta(
            doc,
            i,
            vec![TextEdit::insert(at, chunk.as_str())],
            at + 4096,
        );
        sync.did_change(&delta).unwrap();
    }
    let before = alloc_snapshot();
    let peek1 = sync.flush_due(Instant::now(), true).unwrap();
    let allocs = alloc_snapshot().saturating_sub(before);
    let peek2 = sync.flush_due(Instant::now(), true).unwrap();
    assert_eq!(peek1.len(), 1);
    assert_eq!(peek1[0].changes.len(), 200);
    let first1 = peek1[0].changes[0].text.as_ptr();
    let first2 = peek2[0].changes[0].text.as_ptr();
    assert!(
        std::ptr::eq(first1, first2),
        "O5 regression: second peek reallocated change text (peek must clone refcounts, not bytes)"
    );
    eprintln!("o5 peek200 allocs={allocs}");
    assert!(
        allocs <= 20,
        "O5 regression: peek of 200x4KB changes allocated {allocs} times (bound 20, pre-fix 200 text clones)"
    );
    assert_eq!(peek1[0].changes[0].text.len(), 4096);
}

#[test]
fn o6_utf16_offset_to_lsp_unicode_fast() {
    let _serial = serial();
    let mut text = String::new();
    for i in 0..2000 {
        text.push_str(&format!(
            "fn f{i}(x) {{ let s = \"café \u{1f980} ß {i}\"; }}\n"
        ));
        text.push_str("    // ordinary ascii line here\n");
        text.push_str("    let yé = \u{1f980}\u{1f980} + ß;\n");
    }
    let coords = scode_doc::DocCoords::new(&text);
    let mut bounds: Vec<u32> = vec![0];
    let mut acc: u32 = 0;
    for ch in text.chars() {
        acc += ch.len_utf16() as u32;
        bounds.push(acc);
    }
    let mid = bounds.len() / 2;
    let start = bounds[mid];
    let end = bounds[mid + 2];
    for _ in 0..200 {
        let a = utf16_offset_to_lsp(start, &coords, PositionEncoding::Utf16).unwrap();
        let b = utf16_offset_to_lsp(end, &coords, PositionEncoding::Utf16).unwrap();
        std::hint::black_box((a.line, b.line));
    }
    let mut best = Duration::MAX;
    for _ in 0..20 {
        let started = Instant::now();
        for _ in 0..500 {
            let a = utf16_offset_to_lsp(start, &coords, PositionEncoding::Utf16).unwrap();
            let b = utf16_offset_to_lsp(end, &coords, PositionEncoding::Utf16).unwrap();
            std::hint::black_box((a.line + a.character + b.line + b.character) as usize);
        }
        let per_pair = started.elapsed() / 500;
        if per_pair < best {
            best = per_pair;
        }
    }
    let bound = if cfg!(debug_assertions) {
        Duration::from_micros(18)
    } else {
        Duration::from_nanos(900)
    };
    eprintln!("o6 conversion best={best:?}/pair bound={bound:?}");
    assert!(
        best <= bound,
        "O6 regression: unicode utf16 range conversion best {best:?}/pair (bound {bound:?}, pre-fix ~1.6us release)"
    );
}

#[test]
fn o9_frame_header_line_allocs() {
    let _serial = serial();
    let payload: &[u8] = br#"{"jsonrpc":"2.0","id":7,"result":[{"label":"mock_item","kind":6}]}"#;
    let mut framed = Vec::new();
    for _ in 0..200 {
        encode_frame(payload, &mut framed);
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut reader = CappedLspReader::new(BufReader::new(std::io::Cursor::new(framed)));
    let mut body: Vec<u8> = Vec::with_capacity(1024);
    let before = alloc_snapshot();
    rt.block_on(async {
        for _ in 0..200 {
            reader
                .next_frame_with_body(&mut body)
                .await
                .unwrap()
                .unwrap();
            std::hint::black_box(body.len());
        }
    });
    let allocs = alloc_snapshot().saturating_sub(before);
    assert_eq!(body, payload);
    eprintln!("o9 200headers allocs={allocs}");
    assert!(
        allocs <= 20,
        "O9 regression: 200 frame headers allocated {allocs} times (bound 20, pre-fix 400 header to_string calls)"
    );
}

#[test]
fn o7_large_frame_read_time_min() {
    let _serial = serial();
    let mut envelope = String::from(
        "{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{\"uri\":\"file:///fixture.rs\",\"version\":3,\"diagnostics\":[",
    );
    for i in 0..5000 {
        if i > 0 {
            envelope.push(',');
        }
        envelope.push_str(&format!("{{\"range\":{{\"start\":{{\"line\":{i},\"character\":0}},\"end\":{{\"line\":{i},\"character\":4}}}},\"severity\":2,\"message\":\"warning number {i} with some text\",\"source\":\"bench\"}}"));
    }
    envelope.push_str("]}}");
    let mut framed = Vec::new();
    encode_frame(envelope.as_bytes(), &mut framed);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let best = rt.block_on(async {
        let mut best = Duration::MAX;
        for _ in 0..100 {
            let mut reader =
                CappedLspReader::new(BufReader::new(std::io::Cursor::new(framed.clone())));
            let mut body: Vec<u8> = Vec::with_capacity(envelope.len());
            let started = Instant::now();
            reader
                .next_frame_with_body(&mut body)
                .await
                .unwrap()
                .unwrap();
            let elapsed = started.elapsed();
            assert_eq!(body, envelope.as_bytes());
            std::hint::black_box(body.len());
            if elapsed < best {
                best = elapsed;
            }
        }
        best
    });
    let bound = if cfg!(debug_assertions) {
        Duration::from_millis(1)
    } else {
        Duration::from_micros(24)
    };
    eprintln!("o7 frame650k best={best:?} bound={bound:?}");
    assert!(
        best <= bound,
        "O7 regression: 650KB frame read best {best:?} (bound {bound:?}, pre-fix ~27.7us resize+copy release)"
    );
}

#[test]
fn o11_generation_lookup_allocs_zero() {
    let _serial = serial();
    let store = DiagnosticsStore::new();
    let range = scode_proto::LineColRange::new(LineCol::new(0, 0), LineCol::new(0, 4)).unwrap();
    let diag = scode_lsp::features::DiagnosticOut {
        range,
        severity: 2,
        message: "one".into(),
        source: None,
        code: None,
    };
    assert!(store.publish("rust-analyzer", "file:///fixture.rs", Some(1), vec![diag]));
    let before = alloc_snapshot();
    let generation = store.generation("rust-analyzer", "file:///fixture.rs");
    let allocs = alloc_snapshot().saturating_sub(before);
    eprintln!("o11 generation={generation} allocs={allocs}");
    assert_eq!(generation, 1);
    assert_eq!(
        allocs, 0,
        "O11 regression: generation lookup allocated {allocs} times (bound 0, pre-fix 2)"
    );
}

#[test]
fn o3_completion_1000_allocs() {
    let _serial = serial();
    let h = mock_client("big_completion", &|_| {});
    h.client
        .open_document(h.doc, &h.uri, "rust", "fn main() {}\n")
        .unwrap();
    wait_ready(&h);
    let warm =
        h.rt.block_on(h.client.completion(h.doc, LineCol::new(0, 3)))
            .unwrap();
    assert_eq!(warm.len(), 1000);
    let before = alloc_snapshot();
    let items =
        h.rt.block_on(h.client.completion(h.doc, LineCol::new(0, 3)))
            .unwrap();
    let allocs = alloc_snapshot().saturating_sub(before);
    eprintln!("o3 completion1000 allocs={allocs}");
    assert_eq!(items.len(), 1000);
    assert_eq!(items[0].label.as_ref(), "item_name_0");
    assert!(
        allocs <= 6000,
        "O3 regression: completion reply of 1000 items allocated {allocs} times (bound 6000, pre-fix ~21010)"
    );
    teardown(h);
}

#[test]
fn o4_didchange_flush_200_allocs() {
    let _serial = serial();
    let h = mock_client("normal", &|config| {
        config.sync_config.debounce = Duration::from_secs(3600);
    });
    h.client.open_document(h.doc, &h.uri, "rust", "").unwrap();
    wait_ready(&h);
    let mut len_utf16: u32 = 0;
    for i in 0..200u64 {
        let inserted = format!("inserted text number {i} here");
        let delta = make_delta(
            h.doc,
            i,
            vec![TextEdit::insert(len_utf16, inserted.as_str())],
            len_utf16 + inserted.len() as u32,
        );
        h.client.did_change(&delta).unwrap();
        len_utf16 += inserted.len() as u32;
    }
    let before = alloc_snapshot();
    let sent = h.client.flush_documents(true).unwrap();
    let allocs = alloc_snapshot().saturating_sub(before);
    eprintln!("o4 flush200 allocs={allocs} sent={sent}");
    assert_eq!(sent, 1);
    assert!(
        allocs <= 400,
        "O4 regression: 200-change didChange flush allocated {allocs} times (bound 400, pre-fix ~5217)"
    );
    assert!(wait_for_record(
        &h.record,
        "frame method=didChange version=201 changes=200",
        Duration::from_secs(5)
    ));
    teardown(h);
}

#[test]
fn o1_idle_client_switches() {
    let _serial = serial();
    let h = mock_client("normal", &|_| {});
    h.client
        .open_document(h.doc, &h.uri, "rust", "fn main() {}\n")
        .unwrap();
    wait_ready(&h);
    std::thread::sleep(Duration::from_millis(200));
    let before = voluntary_switches();
    std::thread::sleep(Duration::from_secs(2));
    let switches = voluntary_switches().saturating_sub(before);
    eprintln!("o1 idle switches over 2s={switches}");
    assert!(
        switches <= 20,
        "O1 regression: idle voluntary switches {switches} over 2s (bound 20, pre-fix ~106)"
    );
    teardown(h);
}

#[test]
fn o11_diagnostics_debounced_switches() {
    let _serial = serial();
    let h = mock_client("normal", &|_| {});
    h.client
        .open_document(h.doc, &h.uri, "rust", "aaaa\n")
        .unwrap();
    wait_ready(&h);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let client_bg = Arc::clone(&h.client);
    let doc_bg = h.doc;
    let generation_before = h.client.diagnostics_generation(&h.uri);
    let publisher = std::thread::spawn(move || {
        let started = Instant::now();
        let mut rev: u64 = 0;
        let mut len_utf16: u32 = 5;
        while started.elapsed() < Duration::from_millis(600) && !stop_bg.load(Ordering::SeqCst) {
            let at = len_utf16 - 1;
            let delta = make_delta(doc_bg, rev, vec![TextEdit::insert(at, "b")], len_utf16 + 1);
            if client_bg.did_change(&delta).is_ok() {
                rev += 1;
                len_utf16 += 1;
                let _ = client_bg.flush_documents(true);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let sync_deadline = Instant::now() + Duration::from_secs(5);
    while h.client.diagnostics_generation(&h.uri) <= generation_before {
        assert!(Instant::now() < sync_deadline, "publisher never published");
        std::thread::sleep(Duration::from_millis(2));
    }
    let before = voluntary_switches();
    let diags = h.rt.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(5),
            h.client.diagnostics_debounced(&h.uri),
        )
        .await
        .unwrap()
    });
    let switches = voluntary_switches().saturating_sub(before);
    stop.store(true, Ordering::SeqCst);
    let _ = publisher.join();
    eprintln!("o11 debounced switches={switches} diags={}", diags.len());
    assert!(!diags.is_empty(), "mock diagnostics must arrive");
    assert!(
        switches <= 60,
        "O11 regression: diagnostics_debounced voluntary switches {switches} while awaiting (bound 60, pre-fix 10ms poll ~90+)"
    );
    teardown(h);
}
