use scode_lsp::features::{FileOps, path_to_file_uri};
use scode_lsp::mock_server::{mock_args, mock_exe, wait_for_record};
use scode_lsp::positions::{PositionEncoding, line_col_to_lsp, utf16_offset_to_lsp};
use scode_lsp::router::{Recipe, Recipes};
use scode_lsp::server::{DiagnosticsStore, ServerState};
use scode_lsp::sync::{DocumentSync, SyncConfig};
use scode_lsp::transport::{CappedLspReader, encode_frame};
use scode_lsp::{Client, ClientConfig, WorkspaceTrust};
use scode_proto::{
    ChangeOrigin, DocDelta, DocId, EditList, ErrorCode, LineCol, Revision, TextEdit,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

// why: thread-local counting only on the serial holder's thread keeps prior tests' tokio teardown out of the window; worker-thread allocations are excluded by design, so bounds here are thread-local counts.
use std::cell::Cell;

thread_local! {
    static ALLOC_MEASURING: Cell<bool> = const { Cell::new(false) };
    static ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
    static ALLOC_BYTES: Cell<usize> = const { Cell::new(0) };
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

fn record_counted_bytes(bytes: usize) {
    if ALLOC_MEASURING.try_with(|c| c.get()).unwrap_or(false) {
        let _ = ALLOC_BYTES.try_with(|c| c.set(c.get() + bytes));
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_counted_alloc();
            record_counted_bytes(layout.size());
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            record_counted_bytes(new_size);
        }
        new_ptr
    }
}

fn alloc_snapshot() -> usize {
    ALLOC_COUNT.try_with(|c| c.get()).unwrap_or(0)
}

fn alloc_bytes_snapshot() -> usize {
    ALLOC_BYTES.try_with(|c| c.get()).unwrap_or(0)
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
fn w47_did_change_10mib_touches_few_lines_and_allocs_little() {
    let _serial = serial();
    let text = text_lines(10 * 1024 * 1024);
    let sync = DocumentSync::new(SyncConfig::default());
    let doc = DocId::new(9103);
    sync.did_open(doc, "file:///w47-lazy.rs", "rust", &text)
        .unwrap();
    let len_utf16 = sync.coords(doc).unwrap().len_utf16();
    sync.did_change(&make_delta(
        doc,
        0,
        vec![TextEdit::insert(0, "y")],
        len_utf16 + 1,
    ))
    .unwrap();
    let mid = len_utf16 / 2;
    let delta = make_delta(doc, 1, vec![TextEdit::insert(mid, "z")], len_utf16 + 2);
    let before_count = alloc_snapshot();
    let before_bytes = alloc_bytes_snapshot();
    let before_computations = sync.coords(doc).unwrap().line_cache_computations();
    sync.did_change(&delta).unwrap();
    let allocs = alloc_snapshot().saturating_sub(before_count);
    let bytes = alloc_bytes_snapshot().saturating_sub(before_bytes);
    let computations = sync
        .coords(doc)
        .unwrap()
        .line_cache_computations()
        .saturating_sub(before_computations);
    eprintln!(
        "w47 did_change 10MiB allocs={allocs} bytes={bytes} line_computations={computations}"
    );
    assert!(
        allocs <= 32,
        "w47 regression: did_change on 10MiB doc allocated {allocs} times (bound 32)"
    );
    assert!(
        bytes <= 64 * 1024,
        "w47 regression: did_change on 10MiB doc allocated {bytes} bytes (bound 65536; a full line-start scan of this doc is ~1 MiB of allocator traffic)"
    );
    assert!(
        computations <= 64,
        "w47 regression: did_change on 10MiB doc computed {computations} lines (bound 64; a full scan touches every line)"
    );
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
        let lc = coords.utf16_to_line_col(start).unwrap();
        let c = line_col_to_lsp(lc, &coords, PositionEncoding::Utf16).unwrap();
        std::hint::black_box((a.line, b.line, c.line));
    }
    let mut best_fast = Duration::MAX;
    let mut best_checked = Duration::MAX;
    for _ in 0..20 {
        let started = Instant::now();
        for _ in 0..500 {
            let a = utf16_offset_to_lsp(start, &coords, PositionEncoding::Utf16).unwrap();
            let b = utf16_offset_to_lsp(end, &coords, PositionEncoding::Utf16).unwrap();
            std::hint::black_box((a.line + a.character + b.line + b.character) as usize);
        }
        best_fast = best_fast.min(started.elapsed() / 500);
        let started = Instant::now();
        for _ in 0..500 {
            let la = coords.utf16_to_line_col(start).unwrap();
            let a = line_col_to_lsp(la, &coords, PositionEncoding::Utf16).unwrap();
            let lb = coords.utf16_to_line_col(end).unwrap();
            let b = line_col_to_lsp(lb, &coords, PositionEncoding::Utf16).unwrap();
            std::hint::black_box((a.line + a.character + b.line + b.character) as usize);
        }
        best_checked = best_checked.min(started.elapsed() / 500);
    }
    let ceiling = if cfg!(debug_assertions) {
        Duration::from_micros(18)
    } else {
        Duration::from_micros(3)
    };
    let ratio = best_checked.as_nanos() as f64 / best_fast.as_nanos() as f64;
    eprintln!(
        "o6 fast={best_fast:?}/pair checked={best_checked:?}/pair ratio={ratio:.2} ceiling={ceiling:?}"
    );
    assert!(
        best_checked.as_nanos() * 2 >= best_fast.as_nanos() * 3,
        "O6 regression: fast/checked ratio {ratio:.2} (fast {best_fast:?}/pair, checked {best_checked:?}/pair, bound >= 1.5 in-process; pre-fix fast was the checked chain)"
    );
    assert!(
        best_fast <= ceiling,
        "O6 regression: unicode utf16 range conversion best {best_fast:?}/pair (ceiling {ceiling:?}, HEAD ~429ns release)"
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
    let (mut fast_frames, mut checked_frames) = rt.block_on(async {
        let mut stream = Vec::with_capacity(framed.len() * 40);
        for _ in 0..40 {
            stream.extend_from_slice(&framed);
        }
        let mut fast_frames: Vec<Duration> = Vec::new();
        let mut checked_frames: Vec<Duration> = Vec::new();
        for _ in 0..25 {
            let mut reader =
                CappedLspReader::new(BufReader::new(std::io::Cursor::new(stream.clone())));
            let mut cursor = BufReader::new(std::io::Cursor::new(stream.clone()));
            let mut body: Vec<u8> = Vec::with_capacity(envelope.len());
            let mut checked_body: Vec<u8> = Vec::with_capacity(envelope.len());
            for _ in 0..40 {
                let started = Instant::now();
                reader
                    .next_frame_with_body(&mut body)
                    .await
                    .unwrap()
                    .unwrap();
                fast_frames.push(started.elapsed());
                assert_eq!(body, envelope.as_bytes());
                std::hint::black_box(body.len());
                let started = Instant::now();
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    let n = cursor.read_line(&mut line).await.unwrap();
                    assert!(n > 0, "checked oracle hit EOF in frame header");
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("Content-Length:") {
                        content_len = value.trim().parse().unwrap();
                    }
                }
                checked_body.clear();
                checked_body.resize(content_len, 0);
                cursor.read_exact(&mut checked_body).await.unwrap();
                checked_frames.push(started.elapsed());
                assert_eq!(checked_body, envelope.as_bytes());
                std::hint::black_box(checked_body.len());
            }
        }
        (fast_frames, checked_frames)
    });
    let ceiling = if cfg!(debug_assertions) {
        Duration::from_millis(10)
    } else {
        Duration::from_micros(250)
    };
    let mut paired_ratios: Vec<f64> = fast_frames
        .iter()
        .zip(&checked_frames)
        .map(|(fast, checked)| checked.as_nanos() as f64 / fast.as_nanos() as f64)
        .collect();
    paired_ratios.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median_paired_ratio = paired_ratios[paired_ratios.len() / 2];
    fast_frames.sort();
    checked_frames.sort();
    let median_fast = fast_frames[fast_frames.len() / 2];
    let median_checked = checked_frames[checked_frames.len() / 2];
    let median_ratio = median_checked.as_nanos() as f64 / median_fast.as_nanos() as f64;
    eprintln!(
        "o7 frame650k median_fast={median_fast:?} median_checked={median_checked:?} median_ratio={median_ratio:.3} median_paired_ratio={median_paired_ratio:.3} n_fast={} n_checked={} ceiling={ceiling:?}",
        fast_frames.len(),
        checked_frames.len()
    );
    if !cfg!(debug_assertions) {
        assert!(
            median_paired_ratio >= 1.00,
            "O7 regression: median paired fast/checked ratio {median_paired_ratio:.3} (fast median {median_fast:?}, checked median {median_checked:?}, unpaired median ratio {median_ratio:.3}, bound >= 1.00 median of {} interleaved per-frame read pairs over 25 runs in-process)",
            fast_frames.len()
        );
    }
    assert!(
        median_fast <= ceiling,
        "O7 regression: 650KB frame read median avg {median_fast:?} (ceiling {ceiling:?}, HEAD reused-stream avg ~56us release at load 11)"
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
        tags: Vec::new(),
        related: Vec::new(),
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
    assert_eq!(warm.items.len(), 1000);
    let before = alloc_snapshot();
    let items =
        h.rt.block_on(h.client.completion(h.doc, LineCol::new(0, 3)))
            .unwrap();
    let allocs = alloc_snapshot().saturating_sub(before);
    eprintln!("o3 completion1000 allocs={allocs}");
    assert_eq!(items.items.len(), 1000);
    assert_eq!(items.items[0].label.as_ref(), "item_name_0");
    assert!(
        allocs <= 5000,
        "O3 regression: completion reply of 1000 items allocated {allocs} times on the calling thread (bound 5000 thread-local, pre-fix 7086 thread-local / ~21010 global-era)"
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

#[test]
fn w34_watchdog_recovers_from_spawn_failure_degraded() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("garbage-bin");
    std::fs::write(&bin, "this is not an executable format\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let recipe = Recipe::new("garbage", &bin.to_string_lossy(), &["rust"]);
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    let mut config = ClientConfig::new(dir.path().to_path_buf());
    config.recipes = recipes;
    config.supervisor_config.backoff_base = Duration::from_millis(20);
    config.supervisor_config.init_timeout = Duration::from_secs(2);
    config.supervisor_config.request_timeout = Duration::from_secs(2);
    config.request_timeout = Duration::from_secs(2);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let client = Client::start(config, WorkspaceTrust::Trusted, rt.handle().clone()).unwrap();
    let started = Instant::now();
    client
        .open_document(
            DocId::new(9201),
            "file:///w34-watchdog.rs",
            "rust",
            "fn main() {}\n",
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = client.status();
        if status.iter().any(|s| s.state == ServerState::Failed) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "W34 R1 regression: watchdog never reached Failed after spawn-failure Degraded: status={status:?} after {:?}",
            started.elapsed()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    eprintln!(
        "w34 watchdog reached Failed in {:?}: {:?}",
        started.elapsed(),
        client.status()
    );
    let restart = rt.block_on(client.restart_server("garbage"));
    eprintln!(
        "w34 manual restart -> {restart:?} status={:?}",
        client.status()
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = client.status();
        if status.iter().any(|s| s.state == ServerState::Failed) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "W34 R1 regression: watchdog never re-armed to Failed after manual restart: status={status:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}

#[test]
fn w34_invalid_document_uri_fails_at_open() {
    let _serial = serial();
    let sync = DocumentSync::new(SyncConfig::default());
    let doc = DocId::new(9202);
    let opened = sync.did_open(doc, "not a uri", "rust", "fn main() {}\n");
    let err = opened.expect_err("W34 R2 regression: did_open accepted an invalid document uri");
    assert_eq!(
        err.code,
        ErrorCode::Lsp,
        "W34 R2 regression: invalid uri error must be E_LSP, got {err:?}"
    );
    let rendered = format!("{} {}", err.message, err.detail.clone().unwrap_or_default());
    assert!(
        rendered.contains("invalid document uri") && rendered.contains("not a uri"),
        "W34 R2 regression: invalid uri error must name the uri, got {err:?}"
    );
    let delta = make_delta(doc, 0, vec![TextEdit::insert(13, "x")], 14);
    assert!(
        sync.did_change(&delta).is_err(),
        "W34 R2 regression: failed open must not leave a live document state"
    );
    assert!(
        sync.flush_due(Instant::now(), true).unwrap().is_empty(),
        "W34 R2 regression: failed open must leave nothing pending to wedge"
    );
    sync.did_open(doc, "file:///w34-valid.rs", "rust", "fn main() {}\n")
        .unwrap();
}

#[test]
fn w34_client_invalid_uri_fails_at_open_and_untitled_flushes() {
    let _serial = serial();
    let h = mock_client("normal", &|config| {
        config.sync_config.debounce = Duration::from_secs(3600);
    });
    let bad = h
        .client
        .open_document(DocId::new(9203), "not a uri", "rust", "fn main() {}\n");
    let err = bad.expect_err("W34 R2 regression: open_document accepted an invalid document uri");
    assert_eq!(
        err.code,
        ErrorCode::Lsp,
        "W34 R2 regression: invalid uri error must be E_LSP, got {err:?}"
    );
    let doc = DocId::new(9204);
    h.client
        .open_document(doc, "untitled:Untitled-1", "rust", "fn main() {}\n")
        .unwrap();
    wait_ready(&h);
    std::thread::sleep(Duration::from_millis(200));
    h.client
        .did_change(&make_delta(doc, 0, vec![TextEdit::insert(13, "x")], 14))
        .unwrap();
    let first = h.client.flush_documents(true);
    let second = h.client.flush_documents(true);
    assert_eq!(
        first,
        Ok(1),
        "W34 R2 regression: untitled uri flush1 must send, got {first:?}"
    );
    assert_eq!(
        second,
        Ok(0),
        "W34 R2 regression: untitled uri flush2 must be empty, got {second:?}"
    );
    assert!(
        wait_for_record(
            &h.record,
            "frame method=didChange version=2 changes=1 full=0 range=1 uri=untitled:Untitled-1",
            Duration::from_secs(5)
        ),
        "W34 R2 regression: didChange for untitled uri never reached the mock server"
    );
    teardown(h);
}

#[test]
fn w36_did_open_normalizes_parseable_uri() {
    let _serial = serial();
    for (input, canonical) in [
        ("file:///my file.rs", "file:///my%20file.rs"),
        ("file:///a/../b.rs", "file:///b.rs"),
        ("FILE:///UP.rs", "file:///UP.rs"),
    ] {
        let sync = DocumentSync::new(SyncConfig::default());
        let doc = DocId::new(9371);
        let opened = sync.did_open(doc, input, "rust", "fn main() {}\n").unwrap();
        assert_eq!(
            opened.uri.as_ref(),
            canonical,
            "W36 R2 regression: did_open returned verbatim uri {input:?} instead of canonical {canonical:?}"
        );
        assert_eq!(
            sync.uri_of(doc).as_deref(),
            Some(canonical),
            "W36 R2 regression: uri_of kept verbatim uri {input:?}"
        );
        sync.did_change(&make_delta(doc, 0, vec![TextEdit::insert(13, "x")], 14))
            .unwrap();
        let out = sync.flush_due(Instant::now(), true).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].uri.as_ref(),
            canonical,
            "W36 R2 regression: flush_due uri mismatched did_open uri for {input:?}"
        );
        let closed = sync.did_close(doc).unwrap();
        assert_eq!(
            closed.uri.as_ref(),
            canonical,
            "W36 R2 regression: did_close uri mismatched did_open uri for {input:?}"
        );
    }
}

#[test]
fn w36_client_open_change_close_use_canonical_uri() {
    let _serial = serial();
    let h = mock_client("normal", &|config| {
        config.sync_config.debounce = Duration::from_secs(3600);
    });
    let doc = DocId::new(9372);
    let opened = h
        .client
        .open_document(doc, "file:///my file.rs", "rust", "fn main() {}\n")
        .unwrap();
    assert_eq!(
        opened.uri.as_ref(),
        "file:///my%20file.rs",
        "W36 R2 regression: open_document returned verbatim uri instead of canonical"
    );
    wait_ready(&h);
    std::thread::sleep(Duration::from_millis(200));
    h.client
        .did_change(&make_delta(doc, 0, vec![TextEdit::insert(13, "x")], 14))
        .unwrap();
    assert_eq!(
        h.client.flush_documents(true),
        Ok(1),
        "W36 R2 regression: canonical uri flush must send"
    );
    assert!(
        wait_for_record(
            &h.record,
            "frame method=didOpen version=1 textlen=13 uri=file:///my%20file.rs",
            Duration::from_secs(5)
        ),
        "W36 R2 regression: didOpen did not carry the canonical uri"
    );
    assert!(
        wait_for_record(
            &h.record,
            "frame method=didChange version=2 changes=1 full=0 range=1 uri=file:///my%20file.rs",
            Duration::from_secs(5)
        ),
        "W36 R2 regression: didChange did not carry the canonical uri"
    );
    h.client.close_document(doc).unwrap();
    assert!(
        wait_for_record(
            &h.record,
            "frame method=didClose uri=file:///my%20file.rs",
            Duration::from_secs(5)
        ),
        "W36 R2 regression: didClose did not carry the canonical uri"
    );
    let record = std::fs::read_to_string(&h.record).unwrap_or_default();
    assert!(
        !record.contains("file:///my file.rs"),
        "W36 R2 regression: wire carried verbatim uri:\n{record}"
    );
    teardown(h);
}

#[test]
fn w36_rename_uri_rejects_invalid_and_normalizes() {
    let _serial = serial();
    let sync = DocumentSync::new(SyncConfig::default());
    let a = DocId::new(9373);
    let b = DocId::new(9374);
    sync.did_open(a, "file:///w36-a.rs", "rust", "fn main() {}\n")
        .unwrap();
    sync.did_open(b, "file:///w36-b.rs", "rust", "fn main() {}\n")
        .unwrap();
    let err = sync
        .rename_uri(a, "not a uri")
        .expect_err("W36 R3 regression: rename_uri accepted an invalid new uri");
    assert_eq!(
        err.code,
        ErrorCode::Lsp,
        "W36 R3 regression: invalid rename target must be E_LSP, got {err:?}"
    );
    let rendered = format!("{} {}", err.message, err.detail.clone().unwrap_or_default());
    assert!(
        rendered.contains("invalid document uri") && rendered.contains("not a uri"),
        "W36 R3 regression: invalid rename error must name the uri, got {err:?}"
    );
    assert!(
        err.detail
            .as_deref()
            .is_some_and(|d| d.contains("relative URL without a base")),
        "W36 R3 regression: invalid rename error detail must carry the parse error, got {err:?}"
    );
    assert_eq!(
        sync.uri_of(a).as_deref(),
        Some("file:///w36-a.rs"),
        "W36 R3 regression: failed rename mutated uri_of(A)"
    );
    sync.rename_uri(a, "file:///has space.rs").unwrap();
    assert_eq!(
        sync.uri_of(a).as_deref(),
        Some("file:///has%20space.rs"),
        "W36 R3 regression: rename_uri stored verbatim uri instead of canonical"
    );
    sync.did_change(&make_delta(a, 0, vec![TextEdit::insert(13, "x")], 14))
        .unwrap();
    let out = sync.flush_due(Instant::now(), true).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(
        out[0].uri.as_ref(),
        "file:///has%20space.rs",
        "W36 R3 regression: flush_due after rename carried verbatim uri"
    );
    let err = sync
        .rename_uri(a, "file:///x/../w36-b.rs")
        .expect_err("W36 R3 regression: rename_uri accepted a non-canonical alias of a held uri");
    assert_eq!(
        err.code,
        ErrorCode::Conflict,
        "W36 R3 regression: alias-of-held rename must be E_CONFLICT, got {err:?}"
    );
    assert_eq!(
        sync.uri_of(a).as_deref(),
        Some("file:///has%20space.rs"),
        "W36 R3 regression: conflicted alias rename mutated uri_of(A)"
    );
    assert_eq!(sync.uri_of(b).as_deref(), Some("file:///w36-b.rs"));
}

#[test]
fn w36_client_rename_to_held_uri_fails_and_both_docs_keep_syncing() {
    let _serial = serial();
    let h = mock_client("normal", &|config| {
        config.sync_config.debounce = Duration::from_secs(3600);
    });
    let a = DocId::new(9375);
    let b = DocId::new(9376);
    h.client
        .open_document(a, "file:///w36-ca.rs", "rust", "fn main() {}\n")
        .unwrap();
    wait_ready(&h);
    std::thread::sleep(Duration::from_millis(200));
    h.client
        .open_document(b, "file:///w36-cb.rs", "rust", "fn main() {}\n")
        .unwrap();
    assert!(
        wait_for_record(
            &h.record,
            "frame method=didOpen version=1 textlen=13 uri=file:///w36-cb.rs",
            Duration::from_secs(5)
        ),
        "W36 R1 setup: didOpen for B never reached the mock server"
    );
    h.client
        .did_change(&make_delta(a, 0, vec![TextEdit::insert(13, "x")], 14))
        .unwrap();
    assert_eq!(
        h.client.flush_documents(true),
        Ok(1),
        "W36 R1 setup: control flush for A must send"
    );
    assert!(
        wait_for_record(
            &h.record,
            "frame method=didChange version=2 changes=1 full=0 range=1 uri=file:///w36-ca.rs",
            Duration::from_secs(5)
        ),
        "W36 R1 setup: control didChange for A never reached the mock server"
    );
    let renamed = h
        .client
        .did_rename_files("file:///w36-ca.rs", "file:///w36-cb.rs");
    let err = renamed.expect_err(
        "W36 R1 regression: did_rename_files reported success renaming A onto held uri B",
    );
    assert_eq!(
        err.code,
        ErrorCode::Conflict,
        "W36 R1 regression: rename onto held uri must be E_CONFLICT, got {err:?}"
    );
    std::thread::sleep(Duration::from_millis(300));
    let record = std::fs::read_to_string(&h.record).unwrap_or_default();
    assert!(
        !record.contains("frame method=didRenameFiles"),
        "W36 R1 regression: servers were notified of a refused rename:\n{record}"
    );
    h.client
        .did_change(&make_delta(b, 0, vec![TextEdit::insert(13, "y")], 14))
        .unwrap();
    assert_eq!(
        h.client.flush_documents(true),
        Ok(1),
        "W36 R1 regression: B edit after refused rename must flush to the wire"
    );
    assert!(
        wait_for_record(
            &h.record,
            "frame method=didChange version=2 changes=1 full=0 range=1 uri=file:///w36-cb.rs",
            Duration::from_secs(5)
        ),
        "W36 R1 regression: B didChange after refused rename never reached the wire"
    );
    h.client
        .did_change(&make_delta(a, 1, vec![TextEdit::insert(14, "z")], 15))
        .unwrap();
    assert_eq!(
        h.client.flush_documents(true),
        Ok(1),
        "W36 R1 regression: A edit after refused rename must flush to the wire"
    );
    assert!(
        wait_for_record(
            &h.record,
            "frame method=didChange version=3 changes=1 full=0 range=1 uri=file:///w36-ca.rs",
            Duration::from_secs(5)
        ),
        "W36 R1 regression: A didChange after refused rename never reached the wire"
    );
    teardown(h);
}

#[test]
fn w36_client_rename_to_invalid_uri_fails_before_notifying() {
    let _serial = serial();
    let h = mock_client("normal", &|config| {
        config.sync_config.debounce = Duration::from_secs(3600);
    });
    let doc = DocId::new(9377);
    h.client
        .open_document(doc, "file:///w36-orig.rs", "rust", "fn main() {}\n")
        .unwrap();
    wait_ready(&h);
    std::thread::sleep(Duration::from_millis(200));
    let renamed = h
        .client
        .did_rename_files("file:///w36-orig.rs", "not a uri");
    let err = renamed.expect_err("W36 R3 regression: did_rename_files accepted an invalid new uri");
    assert_eq!(
        err.code,
        ErrorCode::Lsp,
        "W36 R3 regression: invalid rename target must be E_LSP, got {err:?}"
    );
    let rendered = format!("{} {}", err.message, err.detail.clone().unwrap_or_default());
    assert!(
        rendered.contains("invalid document uri") && rendered.contains("not a uri"),
        "W36 R3 regression: invalid rename error must name the uri, got {err:?}"
    );
    std::thread::sleep(Duration::from_millis(300));
    let record = std::fs::read_to_string(&h.record).unwrap_or_default();
    assert!(
        !record.contains("frame method=didRenameFiles"),
        "W36 R3 regression: servers were notified of a rename to an invalid uri:\n{record}"
    );
    h.client
        .did_change(&make_delta(doc, 0, vec![TextEdit::insert(13, "x")], 14))
        .unwrap();
    assert_eq!(
        h.client.flush_documents(true),
        Ok(1),
        "W36 R3 regression: edit after refused invalid rename must flush to the wire"
    );
    assert!(
        wait_for_record(
            &h.record,
            "frame method=didChange version=2 changes=1 full=0 range=1 uri=file:///w36-orig.rs",
            Duration::from_secs(5)
        ),
        "W36 R3 regression: didChange after refused invalid rename never reached the wire"
    );
    teardown(h);
}

#[test]
fn w38_r1_close_rename_watchdog_no_deadlock() {
    let _serial = serial();
    let sync = Arc::new(DocumentSync::new(SyncConfig::default()));
    let ops = Arc::new(AtomicU64::new(0));
    let idgen = Arc::new(AtomicU64::new(72000));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let mut handles = Vec::new();
    for t in 0..4u32 {
        let sync_c = Arc::clone(&sync);
        let ops_c = Arc::clone(&ops);
        let tx_c = tx.clone();
        handles.push(std::thread::spawn(move || {
            let doc = DocId::new(7100 + t);
            let u1 = format!("file:///w38-dl{t}a.rs");
            let u2 = format!("file:///w38-dl{t}b.rs");
            if sync_c.did_open(doc, &u1, "rust", "fn main() {}\n").is_ok() {
                let mut flip = false;
                for _ in 0..4000 {
                    let target = if flip { &u1 } else { &u2 };
                    let _ = sync_c.rename_uri(doc, target);
                    flip = !flip;
                    ops_c.fetch_add(1, Ordering::Relaxed);
                }
            }
            let _ = tx_c.send(());
        }));
    }
    for _ in 0..4 {
        let sync_c = Arc::clone(&sync);
        let ops_c = Arc::clone(&ops);
        let idgen_c = Arc::clone(&idgen);
        let tx_c = tx.clone();
        handles.push(std::thread::spawn(move || {
            for _ in 0..3000 {
                let id = idgen_c.fetch_add(1, Ordering::Relaxed);
                let doc = DocId::new(id as u32);
                let uri = format!("file:///w38-dlopen{id}.rs");
                if sync_c.did_open(doc, &uri, "rust", "fn main() {}\n").is_ok() {
                    let _ = sync_c.did_close(doc);
                    ops_c.fetch_add(1, Ordering::Relaxed);
                }
            }
            let _ = tx_c.send(());
        }));
    }
    drop(tx);
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut completed = 0usize;
    while completed < 8 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(()) => completed += 1,
            Err(_) => {
                panic!(
                    "W38 R1 regression: close/rename threads stalled (deadlock watchdog 15s, completed {completed}/8, ops={})",
                    ops.load(Ordering::Relaxed)
                );
            }
        }
    }
    for handle in handles {
        let _ = handle.join();
    }
    let total_ops = ops.load(Ordering::Relaxed);
    assert!(
        total_ops >= 16000,
        "W38 R1 regression: watchdog test was vacuous, ops={total_ops}"
    );
}

#[test]
fn w38_r3_did_open_duplicate_canonical_uri_conflicts() {
    let _serial = serial();
    let sync = DocumentSync::new(SyncConfig::default());
    let a = DocId::new(9701);
    let b = DocId::new(9702);
    sync.did_open(a, "file:///my file.rs", "rust", "fn main() {}\n")
        .unwrap();
    let err = sync
        .did_open(b, "file:///my%20file.rs", "rust", "fn main() {}\n")
        .expect_err(
            "W38 R3 regression: did_open accepted a second DocId for the same canonical uri",
        );
    assert_eq!(
        err.code,
        ErrorCode::Conflict,
        "W38 R3 regression: duplicate canonical uri open must be E_CONFLICT, got {err:?}"
    );
    assert!(
        err.message.contains("file:///my%20file.rs"),
        "W38 R3 regression: duplicate uri error must name the canonical uri, got {err:?}"
    );
    assert_eq!(
        sync.uri_of(b),
        None,
        "W38 R3 regression: refused second open left uri_of(B) behind"
    );
    assert_eq!(sync.uri_of(a).as_deref(), Some("file:///my%20file.rs"));
    let err_same_doc = sync
        .did_open(a, "file:///w38-other.rs", "rust", "fn main() {}\n")
        .expect_err("W38 R3 regression: did_open accepted an already-open DocId");
    assert_eq!(err_same_doc.code, ErrorCode::Conflict);
    sync.did_close(a).unwrap();
    sync.did_open(b, "file:///my file.rs", "rust", "fn main() {}\n")
        .unwrap();
    assert_eq!(sync.uri_of(b).as_deref(), Some("file:///my%20file.rs"));
    sync.did_change(&make_delta(b, 0, vec![TextEdit::insert(13, "x")], 14))
        .unwrap();
    let out = sync.flush_due(Instant::now(), true).unwrap();
    assert_eq!(out.len(), 1);
    sync.commit_flush(&out, Instant::now());
    assert_eq!(
        sync.pending_count(b),
        0,
        "W38 R3 regression: survivor flush commit did not land (pending stuck)"
    );
    assert!(sync.flush_due(Instant::now(), true).unwrap().is_empty());
}

#[test]
fn w38_r5_diagnostics_lookup_canonicalizes_uri() {
    let _serial = serial();
    let store = DiagnosticsStore::new();
    let range = scode_proto::LineColRange::new(LineCol::new(0, 0), LineCol::new(0, 1)).unwrap();
    let diag = scode_lsp::features::DiagnosticOut {
        range,
        severity: 1,
        message: "boom".into(),
        source: None,
        code: None,
        tags: Vec::new(),
        related: Vec::new(),
    };
    assert!(store.publish("mock", "file:///my%20file.rs", None, vec![diag.clone()]));
    assert_eq!(
        store.snapshot("file:///my file.rs").len(),
        1,
        "W38 R5 regression: snapshot(space-form) missed canonical diagnostics"
    );
    assert_eq!(
        store.snapshot("FILE:///my%20file.rs").len(),
        1,
        "W38 R5 regression: snapshot(FILE-scheme) missed canonical diagnostics"
    );
    assert_eq!(store.snapshot_shared("file:///my file.rs").len(), 1);
    assert!(
        store.has_entry("file:///my file.rs"),
        "W38 R5 regression: has_entry(space-form) missed canonical diagnostics"
    );
    assert_eq!(
        store.uri_generation("file:///my file.rs"),
        1,
        "W38 R5 regression: uri_generation(space-form) missed canonical diagnostics"
    );
    assert!(
        store.last_update("file:///my file.rs").is_some(),
        "W38 R5 regression: last_update(space-form) missed canonical diagnostics"
    );
    assert!(store.publish("mock", "file:///my file.rs", None, vec![diag.clone()]));
    assert_eq!(
        store.uri_generation("file:///my%20file.rs"),
        2,
        "W38 R5 regression: publish(space-form) did not insert under the canonical key"
    );
    assert!(store.snapshot("not a uri").is_empty());
    assert_eq!(store.uri_generation("not a uri"), 0);
    assert!(!store.has_entry("not a uri"));
    let h = mock_client("normal", &|config| {
        config.sync_config.debounce = Duration::from_secs(3600);
    });
    let doc = h.doc;
    h.client
        .open_document(doc, &h.uri, "rust", "fn main() {}\n")
        .unwrap();
    wait_ready(&h);
    std::thread::sleep(Duration::from_millis(200));
    h.client
        .did_change(&make_delta(doc, 0, vec![TextEdit::insert(13, "x")], 14))
        .unwrap();
    assert_eq!(h.client.flush_documents(true), Ok(1));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !h.client.has_diagnostics(&h.uri) {
        assert!(
            Instant::now() < deadline,
            "W38 R5 setup: diagnostics never arrived for canonical uri"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let alias = h.uri.replacen("file://", "FILE://", 1);
    let canonical_count = h.client.diagnostics(&h.uri).len();
    let alias_count = h.client.diagnostics(&alias).len();
    let canonical_generation = h.client.diagnostics_generation(&h.uri);
    let alias_generation = h.client.diagnostics_generation(&alias);
    let debounced_count = h.rt.block_on(h.client.diagnostics_debounced(&alias)).len();
    let unparseable_empty = h.client.diagnostics("not a uri").is_empty()
        && !h.client.has_diagnostics("not a uri")
        && h.client.diagnostics_generation("not a uri") == 0;
    teardown(h);
    assert!(
        canonical_count > 0,
        "W38 R5 setup: canonical diagnostics count was zero"
    );
    assert_eq!(
        alias_count, canonical_count,
        "W38 R5 regression: client diagnostics(FILE-scheme alias) missed canonical diagnostics"
    );
    assert_eq!(
        alias_generation, canonical_generation,
        "W38 R5 regression: client diagnostics_generation(FILE-scheme alias) missed canonical diagnostics"
    );
    assert!(
        alias_generation > 0,
        "W38 R5 regression: client diagnostics_generation(alias) was zero"
    );
    assert_eq!(
        debounced_count, canonical_count,
        "W38 R5 regression: client diagnostics_debounced(FILE-scheme alias) missed canonical diagnostics"
    );
    assert!(
        unparseable_empty,
        "W38 R5 regression: unparseable uri lookup must stay empty/0"
    );
}

#[test]
fn w38_r2_rename_race_no_stale_didchange() {
    let _serial = serial();
    let h = mock_client("normal", &|config| {
        config.sync_config.debounce = Duration::from_secs(3600);
    });
    let doc = DocId::new(9751);
    let uri1 = "file:///w38-race1.rs";
    let uri2 = "file:///w38-race2.rs";
    h.client
        .open_document(doc, uri1, "rust", "fn main() {}\n")
        .unwrap();
    wait_ready(&h);
    std::thread::sleep(Duration::from_millis(200));
    let stop = Arc::new(AtomicBool::new(false));
    let edits = Arc::new(AtomicU64::new(0));
    let flush_errs = Arc::new(AtomicU64::new(0));
    let renames = Arc::new(AtomicU64::new(0));
    let rename_errs = Arc::new(AtomicU64::new(0));
    let edit_client = Arc::clone(&h.client);
    let stop_e = Arc::clone(&stop);
    let edits_t = Arc::clone(&edits);
    let ferr_t = Arc::clone(&flush_errs);
    let edit_thread = std::thread::spawn(move || {
        let mut len: u32 = 13;
        let mut rev: u64 = 0;
        while !stop_e.load(Ordering::Relaxed) {
            let d = make_delta(doc, rev, vec![TextEdit::insert(len, "x")], len + 1);
            match edit_client.did_change(&d) {
                Ok(()) => {
                    rev += 1;
                    len += 1;
                }
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
            }
            if edit_client.flush_documents(true).is_err() {
                ferr_t.fetch_add(1, Ordering::Relaxed);
            }
            edits_t.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(Duration::from_micros(400));
        }
    });
    let rename_client = Arc::clone(&h.client);
    let stop_r = Arc::clone(&stop);
    let renames_t = Arc::clone(&renames);
    let rerr_t = Arc::clone(&rename_errs);
    let rename_thread = std::thread::spawn(move || {
        let mut cur = uri1;
        while !stop_r.load(Ordering::Relaxed) {
            let other = if cur == uri1 { uri2 } else { uri1 };
            match rename_client.did_rename_files(cur, other) {
                Ok(true) => {
                    cur = other;
                    renames_t.fetch_add(1, Ordering::Relaxed);
                }
                Ok(false) => {}
                Err(_) => {
                    rerr_t.fetch_add(1, Ordering::Relaxed);
                }
            }
            std::thread::sleep(Duration::from_micros(900));
        }
    });
    std::thread::sleep(Duration::from_secs(4));
    stop.store(true, Ordering::Relaxed);
    let _ = edit_thread.join();
    let _ = rename_thread.join();
    std::thread::sleep(Duration::from_millis(500));
    let record = std::fs::read_to_string(&h.record).unwrap_or_default();
    let mut current = uri1.to_string();
    let mut violations = 0usize;
    let mut n_change = 0usize;
    let mut n_rename = 0usize;
    let mut first_violation = String::new();
    for (i, line) in record.lines().enumerate() {
        if line.contains("method=didRenameFiles") {
            n_rename += 1;
            current = if current == uri1 {
                uri2.to_string()
            } else {
                uri1.to_string()
            };
        } else if line.contains("method=didChange") {
            n_change += 1;
            if let Some(pos) = line.rfind("uri=") {
                let u = line[pos + 4..].trim();
                if u != current {
                    violations += 1;
                    if first_violation.is_empty() {
                        first_violation = format!(
                            "line={i} didChange uri={u} expected-current={current} :: {line}"
                        );
                    }
                }
            }
        }
    }
    let edit_count = edits.load(Ordering::Relaxed);
    let rename_count = renames.load(Ordering::Relaxed);
    let rename_err_count = rename_errs.load(Ordering::Relaxed);
    let flush_err_count = flush_errs.load(Ordering::Relaxed);
    eprintln!(
        "w38_r2 edits={edit_count} renames_ok={rename_count} rename_errs={rename_err_count} flush_errs={flush_err_count} didChange={n_change} didRenameFiles={n_rename} violations={violations} first={first_violation}"
    );
    teardown(h);
    assert!(
        edit_count > 0 && rename_count > 0 && n_change > 0 && n_rename > 0,
        "W38 R2 regression: race test was vacuous edits={edit_count} renames_ok={rename_count} didChange={n_change} didRenameFiles={n_rename}"
    );
    assert_eq!(
        violations, 0,
        "W38 R2 regression: stale-URI didChanges on mock wire violations={violations} first: {first_violation} edits={edit_count} renames_ok={rename_count} rename_errs={rename_err_count} flush_errs={flush_err_count}"
    );
    assert_eq!(
        flush_err_count, 0,
        "W38 R2 regression: flush errors during rename race flush_errs={flush_err_count}"
    );
}

#[test]
fn w39_r1_client_file_ops_canonicalizes_alias_uri() {
    let _serial = serial();
    let h = mock_client("normal", &|config| {
        config.sync_config.debounce = Duration::from_secs(3600);
    });
    let root = h.dir.path().to_path_buf();
    let canon_uri = format!("file://{}/my%20file.rs", root.display());
    let space_uri = format!("file://{}/my file.rs", root.display());
    let upper_uri = canon_uri.replacen("file://", "FILE://", 1);
    let dotdot_uri = format!("file://{}/x/../my%20file.rs", root.display());
    let localhost_uri = format!("file://localhost{}/my%20file.rs", root.display());
    let distinct_uri = format!("file://{}/my%2efile.rs", root.display());
    let doc = DocId::new(9811);
    h.client
        .open_document(doc, &space_uri, "rust", "fn main() {}\n")
        .unwrap();
    wait_ready(&h);
    std::thread::sleep(Duration::from_millis(200));
    let ops = h.client.file_ops();
    let canon_version = ops.version_of(&canon_uri);
    let space_version = ops.version_of(&space_uri);
    let upper_version = ops.version_of(&upper_uri);
    let dotdot_version = ops.version_of(&dotdot_uri);
    let localhost_version = ops.version_of(&localhost_uri);
    let distinct_version = ops.version_of(&distinct_uri);
    let canon_read = ops.read_text(&canon_uri);
    let space_read = ops.read_text(&space_uri);
    let upper_read = ops.read_text(&upper_uri);
    let canon_write = ops.write_text(&canon_uri, "written-through-canon\n");
    let space_write = ops.write_text(&space_uri, "written-through-alias\n");
    let upper_write = ops.write_text(&upper_uri, "written-through-alias\n");
    let dotdot_write = ops.write_text(&dotdot_uri, "written-through-alias\n");
    let localhost_write = ops.write_text(&localhost_uri, "written-through-alias\n");
    let disk_path = root.join("my file.rs");
    let disk_exists = disk_path.exists();
    let disk_content = std::fs::read_to_string(&disk_path).ok();
    let unparseable_version = ops.version_of("not a uri");
    let unparseable_read_is_err = ops.read_text("not a uri").is_err();
    let unparseable_write_is_err = ops.write_text("not a uri", "x").is_err();
    drop(ops);
    teardown(h);
    assert_eq!(
        canon_version,
        Ok(Some(1)),
        "W39 R1 setup: version_of(canonical) must hit the open document, got {canon_version:?}"
    );
    for (label, version) in [
        ("space-form", &space_version),
        ("FILE-scheme", &upper_version),
        ("dotdot", &dotdot_version),
        ("localhost", &localhost_version),
    ] {
        assert_eq!(
            *version, canon_version,
            "W39 R1 regression: version_of({label}) missed the open document, got {version:?}"
        );
    }
    assert_eq!(
        space_read,
        Ok("fn main() {}\n".to_string()),
        "W39 R1 regression: read_text(space-form) missed the open document, got {space_read:?} canon={canon_read:?}"
    );
    assert_eq!(
        upper_read,
        Ok("fn main() {}\n".to_string()),
        "W39 R1 regression: read_text(FILE-scheme) missed the open document, got {upper_read:?} canon={canon_read:?}"
    );
    for (label, write) in [
        ("space-form", &space_write),
        ("FILE-scheme", &upper_write),
        ("dotdot", &dotdot_write),
        ("localhost", &localhost_write),
    ] {
        assert!(
            write.is_err() && write.as_ref().unwrap_err().code == ErrorCode::Permission,
            "W39 R1 regression: write_text({label}) must be refused exactly as the canonical spelling, got {write:?} canon={canon_write:?}"
        );
    }
    assert!(
        canon_write.is_err() && canon_write.as_ref().unwrap_err().code == ErrorCode::Permission,
        "W39 R1 setup: write_text(canonical) must be refused for an open document, got {canon_write:?}"
    );
    assert!(
        !disk_exists,
        "W39 R1 regression: write_text(space-form) wrote the open document to disk behind the editor, disk_content={disk_content:?}"
    );
    assert_eq!(
        distinct_version,
        Ok(None),
        "W39 R1 regression: the %2e spelling is a distinct canonical form and must not hit the open document, got {distinct_version:?}"
    );
    assert_eq!(
        unparseable_version,
        Ok(None),
        "W39 R1 regression: unparseable uri version_of must stay Ok(None), got {unparseable_version:?}"
    );
    assert!(
        unparseable_read_is_err && unparseable_write_is_err,
        "W39 R1 regression: unparseable uri must keep the existing disk error behaviour"
    );
}

#[test]
fn w39_r2_diagnostics_generation_canonicalizes_uri() {
    let _serial = serial();
    let store = DiagnosticsStore::new();
    let range = scode_proto::LineColRange::new(LineCol::new(0, 0), LineCol::new(0, 1)).unwrap();
    let diag = scode_lsp::features::DiagnosticOut {
        range,
        severity: 1,
        message: "boom".into(),
        source: None,
        code: None,
        tags: Vec::new(),
        related: Vec::new(),
    };
    let canonical = "file:///my%20file.rs";
    assert!(store.publish("mock", canonical, None, vec![diag.clone()]));
    assert_eq!(
        store.generation("mock", canonical),
        1,
        "W39 R2 setup: generation(canonical) must be 1"
    );
    for alias in [
        "file:///my file.rs",
        "FILE:///my%20file.rs",
        "file:///x/../my%20file.rs",
        "file://localhost/my%20file.rs",
    ] {
        assert_eq!(
            store.generation("mock", alias),
            1,
            "W39 R2 regression: generation({alias}) missed canonical diagnostics, generation={} uri_generation={}",
            store.generation("mock", alias),
            store.uri_generation(alias)
        );
        assert_eq!(store.uri_generation(alias), 1);
        assert_eq!(store.snapshot(alias).len(), 1);
    }
    assert_eq!(
        store.generation("mock", "file:///my%2efile.rs"),
        0,
        "W39 R2 regression: the %2e spelling is a distinct canonical form and must stay generation 0"
    );
    assert!(store.publish("mock", "file:///my file.rs", None, vec![diag.clone()]));
    assert_eq!(
        store.generation("mock", canonical),
        2,
        "W39 R2 regression: publish(space-form) did not bump the canonical generation"
    );
    assert_eq!(store.generation("mock", "file:///my file.rs"), 2);
    let unparseable = DiagnosticsStore::new();
    assert!(unparseable.publish("mock", "not a uri", None, vec![diag]));
    assert_eq!(
        unparseable.generation("mock", "not a uri"),
        1,
        "W39 R2 regression: unparseable uri generation must fall back verbatim"
    );
    assert_eq!(unparseable.snapshot("not a uri").len(), 1);
    assert_eq!(store.generation("mock", "not a uri"), 0);
}
