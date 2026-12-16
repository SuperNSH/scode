//! W43 shared-document acceptance tests (ADR-0013 core side):
//! attach, batch ingestion, sink edits, mock-LSP didChange, and
//! the counting-allocator typing-path budget.

use scode_app::testing::{ShadowFakeDocument, document_source_conformance, shadow_fake_pair};
use scode_app::{App, AppConfig, DirtyPolicy, EditOrigin, OpenOpts, TrustDecision};
use scode_lsp::mock_server::{mock_args, mock_exe, read_record, wait_for_record};
use scode_lsp::router::{Recipe, Recipes};
use scode_proto::{DocId, ErrorCode, Revision, TextEdit};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn mock_server_entry() {
    scode_lsp::mock_server::maybe_run_mock_server();
}

thread_local! {
    static ALLOC_MEASURING: Cell<bool> = const { Cell::new(false) };
    static ALLOC_LARGE_BYTES: Cell<usize> = const { Cell::new(0) };
    static ALLOC_LARGE_SIZES: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct CountingAllocator;

fn set_alloc_measuring(on: bool) {
    let _ = ALLOC_MEASURING.try_with(|c| c.set(on));
}

fn reset_large_bytes() {
    let _ = ALLOC_LARGE_BYTES.try_with(|c| c.set(0));
    let _ = ALLOC_LARGE_SIZES.try_with(|c| c.borrow_mut().clear());
}

fn large_sizes() -> Vec<usize> {
    ALLOC_LARGE_SIZES
        .try_with(|c| c.borrow().clone())
        .unwrap_or_default()
}

fn large_bytes() -> usize {
    ALLOC_LARGE_BYTES.try_with(|c| c.get()).unwrap_or(0)
}

// SAFETY: delegates to System and only counts on success.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null()
            && layout.size() >= 1024
            && ALLOC_MEASURING.try_with(|c| c.get()).unwrap_or(false)
        {
            let _ = ALLOC_LARGE_BYTES.try_with(|c| c.set(c.get() + layout.size()));
            let _ = ALLOC_LARGE_SIZES.try_with(|c| c.borrow_mut().push(layout.size()));
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null()
            && new_size > layout.size()
            && new_size >= 1024
            && ALLOC_MEASURING.try_with(|c| c.get()).unwrap_or(false)
        {
            let _ = ALLOC_LARGE_BYTES.try_with(|c| c.set(c.get() + (new_size - layout.size())));
            let _ = ALLOC_LARGE_SIZES.try_with(|c| c.borrow_mut().push(new_size - layout.size()));
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL_ALLOCATOR: CountingAllocator = CountingAllocator;

fn unit_tmp(label: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join("cache/tmp"))
                .filter(|p| !p.as_os_str().is_empty())
        })
        .unwrap_or_else(|| PathBuf::from("target/w43-unit"));
    let dir = base.join(format!(
        "{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(dir.join("proj")).expect("unit proj");
    std::fs::create_dir_all(dir.join("storage")).expect("unit storage");
    dir
}

fn setup_untrusted(
    dir: &Path,
    file_name: &str,
    text: &str,
) -> (App, scode_app::ProjectHandle, PathBuf) {
    let root = dir.join("proj");
    let path = root.join(file_name);
    std::fs::write(&path, text).expect("unit file");
    let app = App::new(AppConfig::with_storage_root(dir.join("storage"))).expect("unit app");
    let project = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("unit project");
    (app, project, path)
}

fn mock_recipes(record: &Path) -> Recipes {
    let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), "default".into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into(),
    );
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    recipes
}

#[test]
fn conformance_fake_passes() {
    document_source_conformance(|text: &str| Ok(shadow_fake_pair(DocId::new(77), text)))
        .expect("shadow fake conformance");
}

#[test]
fn shared_typing_ingests_and_syntax_tracks() {
    let dir = unit_tmp("w43-typing");
    let text = "fn main() {}\n";
    let (app, project, path) = setup_untrusted(&dir, "main.rs", text);
    let fake = ShadowFakeDocument::new(DocId::new(90), text);
    let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
    let sink: scode_app::SharedSink = Arc::new(std::sync::Mutex::new(fake.clone()));
    let doc = app
        .open_document_shared(project, &path, &OpenOpts::default(), source, sink)
        .expect("open shared");
    let rev0 = app.document(doc).expect("info").revision;
    fake.insert_utf16(3, "X").expect("editor insert");
    let info = app.document(doc).expect("info after insert");
    assert_eq!(info.revision, Revision(rev0.as_u64() + 1));
    assert_eq!(app.document_text(doc).expect("text"), "fn Xmain() {}\n");
    let batch = app
        .highlight(
            doc,
            scode_proto::ByteRange { start: 0, end: 14 },
            Duration::from_millis(50),
        )
        .expect("highlight after shared edit");
    assert!(batch.complete, "highlight complete: {batch:?}");
    fake.delete_utf16(3, 1).expect("editor delete");
    let _ = app.poll_events(Duration::ZERO);
    assert_eq!(app.document_text(doc).expect("text"), text);
    assert_eq!(
        app.document(doc).expect("info").revision,
        Revision(rev0.as_u64() + 2)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn document_edited_on_shared_is_conflict() {
    let dir = unit_tmp("w43-edited");
    let text = "hello\n";
    let (app, project, path) = setup_untrusted(&dir, "a.txt", text);
    let (source, sink) = shadow_fake_pair(DocId::new(91), text);
    let doc = app
        .open_document_shared(project, &path, &OpenOpts::default(), source, sink)
        .expect("open shared");
    let err = app
        .document_edited(doc, "changed\n")
        .expect_err("shared echo");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        err.message,
        "document is editor-shared; edits arrive as batches"
    );
    assert_eq!(app.document_text(doc).expect("text"), text);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn apply_edits_shared_goes_through_sink_and_returns_empty() {
    let dir = unit_tmp("w43-apply");
    let text = "fn main() {}\n";
    let (app, project, path) = setup_untrusted(&dir, "main.rs", text);
    let fake = ShadowFakeDocument::new(DocId::new(92), text);
    let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
    let sink: scode_app::SharedSink = Arc::new(std::sync::Mutex::new(fake.clone()));
    let doc = app
        .open_document_shared(project, &path, &OpenOpts::default(), source, sink)
        .expect("open shared");
    let applied = app
        .apply_edits(doc, &[TextEdit::insert(3, "X")], EditOrigin::Programmatic)
        .expect("apply edits");
    assert!(
        applied.is_empty(),
        "shared apply returns empty: {applied:?}"
    );
    assert_eq!(fake.text(), "fn Xmain() {}\n");
    assert_eq!(app.document_text(doc).expect("text"), "fn Xmain() {}\n");
    let before = fake.text();
    let err = app
        .apply_edits(
            doc,
            &[TextEdit::insert(9999, "y")],
            EditOrigin::Programmatic,
        )
        .expect_err("invalid edit");
    assert_eq!(err.code, ErrorCode::Parse);
    assert_eq!(fake.text(), before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn thread_driven_editor_batches_all_ingest() {
    let dir = unit_tmp("w43-thread");
    let text = "fn main() {}\n";
    let (app, project, path) = setup_untrusted(&dir, "main.rs", text);
    let fake = ShadowFakeDocument::new(DocId::new(93), text);
    let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
    let sink: scode_app::SharedSink = Arc::new(std::sync::Mutex::new(fake.clone()));
    let doc = app
        .open_document_shared(project, &path, &OpenOpts::default(), source, sink)
        .expect("open shared");
    let rev0 = app.document(doc).expect("info").revision;
    let editor = fake.clone();
    let handle = std::thread::spawn(move || {
        for _ in 0..50 {
            editor.insert_utf16(3, "X").expect("thread insert");
            editor.delete_utf16(3, 1).expect("thread delete");
        }
    });
    handle.join().expect("editor thread");
    let target = Revision(rev0.as_u64() + 100);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let _ = app.poll_events(Duration::ZERO);
        if app.document(doc).expect("info").revision == target {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "ingestion timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.document_text(doc).expect("text"), text);
    assert_eq!(fake.text(), text);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shared_save_writes_snapshot_and_clears_dirty() {
    let dir = unit_tmp("w43-save");
    let text = "fn main() {}\n";
    let (app, project, path) = setup_untrusted(&dir, "main.rs", text);
    let fake = ShadowFakeDocument::new(DocId::new(94), text);
    let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
    let sink: scode_app::SharedSink = Arc::new(std::sync::Mutex::new(fake.clone()));
    let doc = app
        .open_document_shared(project, &path, &OpenOpts::default(), source, sink)
        .expect("open shared");
    fake.insert_utf16(3, "X").expect("editor insert");
    assert!(app.document(doc).expect("info").dirty);
    let report = app.save_document(doc).expect("save shared");
    assert_eq!(report.revision, Revision(1));
    assert_eq!(
        std::fs::read_to_string(&path).expect("disk"),
        "fn Xmain() {}\n"
    );
    assert!(!app.document(doc).expect("info").dirty);
    let _ = app.close_document(project, doc, DirtyPolicy::Prompt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shared_mock_lsp_receives_did_change() {
    let dir = unit_tmp("w43-mock");
    let root = dir.join("proj");
    let path = root.join("main.rs");
    std::fs::write(&path, "fn main() {}\n").expect("unit file");
    let record = dir.join("mock-record.txt");
    let app = App::new(
        AppConfig::with_storage_root(dir.join("storage")).with_recipes(mock_recipes(&record)),
    )
    .expect("unit app");
    let project = app
        .open_project(&root, TrustDecision::Trusted)
        .expect("unit project");
    let fake = ShadowFakeDocument::new(DocId::new(95), "fn main() {}\n");
    let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
    let sink: scode_app::SharedSink = Arc::new(std::sync::Mutex::new(fake.clone()));
    let doc = app
        .open_document_shared(project, &path, &OpenOpts::default(), source, sink)
        .expect("open shared");
    assert!(
        wait_for_record(&record, "method=didOpen", Duration::from_secs(30)),
        "mock never saw didOpen: {}",
        read_record(&record)
    );
    fake.insert_utf16(3, "X").expect("editor insert");
    let _ = app.poll_events(Duration::ZERO);
    assert!(
        wait_for_record(&record, "method=didChange", Duration::from_secs(30)),
        "mock never saw didChange: {}",
        read_record(&record)
    );
    assert_eq!(app.document_text(doc).expect("text"), "fn Xmain() {}\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shared_ingestion_allocates_no_large_text() {
    let dir = unit_tmp("w43-alloc");
    let mut text = String::new();
    while text.len() < 256 * 1024 {
        text.push_str("fn f() {}\n");
    }
    let (app, project, path) = setup_untrusted(&dir, "big.txt", &text);
    let fake = ShadowFakeDocument::new(DocId::new(96), &text);
    let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
    let sink: scode_app::SharedSink = Arc::new(std::sync::Mutex::new(fake.clone()));
    let doc = app
        .open_document_shared(project, &path, &OpenOpts::default(), source, sink)
        .expect("open shared");
    fake.insert_utf16(10, "x").expect("warmup insert");
    let _ = app.document(doc).expect("warmup drain");
    fake.delete_utf16(10, 1).expect("warmup delete");
    let _ = app.document(doc).expect("warmup drain");
    // Let the fixture's own file-write watcher events drain before measuring: the
    // reconcile pass reads and hashes a file on a `Modified` observation, which is
    // watcher work, not text ingestion, and under parallel load it landed inside
    // the measured window.
    for _ in 0..40 {
        let events = app.poll_events(Duration::from_millis(50));
        if events.is_empty() {
            break;
        }
    }
    reset_large_bytes();
    for _ in 0..500 {
        set_alloc_measuring(false);
        fake.insert_utf16(10, "x").expect("insert");
        set_alloc_measuring(true);
        let _ = app.document(doc).expect("drain insert");
        set_alloc_measuring(false);
        fake.delete_utf16(10, 1).expect("delete");
        set_alloc_measuring(true);
        let _ = app.document(doc).expect("drain delete");
        set_alloc_measuring(false);
    }
    assert_eq!(
        large_bytes(),
        0,
        "large text allocations on ingestion path: {:?}",
        large_sizes()
    );
    assert_eq!(app.document(doc).expect("info").revision, Revision(1002));
    set_alloc_measuring(false);
    assert_eq!(app.document_text(doc).expect("text"), text);
    let _ = std::fs::remove_dir_all(&dir);
}
