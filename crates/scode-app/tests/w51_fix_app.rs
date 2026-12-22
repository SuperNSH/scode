use scode_app::testing::ShadowFakeDocument;
use scode_app::{App, AppConfig, DocHandle, OpenOpts, SharedSink, TrustDecision};
use scode_proto::{DocumentSink, ErrorCode};
use scode_workspace::{ConflictView, Encoding, Eol};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn tmp_base() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join("cache/tmp"))
                .filter(|p| !p.as_os_str().is_empty())
        })
        .unwrap_or_else(|| PathBuf::from("target/w51-tests"));
    std::fs::create_dir_all(&base).expect("create tmp base");
    base
}

struct Fixture {
    _dir: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
    storage: PathBuf,
}

fn make_fixture(label: &str) -> Fixture {
    let dir = tempfile::Builder::new()
        .prefix(label)
        .tempdir_in(tmp_base())
        .expect("tempdir under TMPDIR");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("create project root");
    std::fs::create_dir_all(&storage).expect("create storage root");
    Fixture {
        base: dir.path().to_path_buf(),
        _dir: dir,
        root,
        storage,
    }
}

fn write_file(root: &Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(&path, content).expect("write fixture file");
    path
}

fn write_bytes(root: &Path, rel: &str, content: &[u8]) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(&path, content).expect("write fixture file");
    path
}

fn plain_app(storage: &Path) -> App {
    App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("App::new")
}

fn open_untrusted(app: &App, root: &Path) -> scode_app::ProjectHandle {
    app.open_project(root, TrustDecision::Untrusted)
        .expect("open project")
}

fn utf16le_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFFu8, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn plain_pair(
    doc_id: u32,
    text: &str,
) -> (
    ShadowFakeDocument,
    Arc<dyn scode_proto::DocumentSource>,
    SharedSink,
) {
    let fake = ShadowFakeDocument::new(scode_proto::DocId::new(doc_id), text);
    let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
    let sink: SharedSink = Arc::new(Mutex::new(fake.clone()));
    (fake, source, sink)
}

#[derive(Clone, Copy, PartialEq)]
enum Script {
    RejectAll,
    TypeOnce,
    Delegate,
}

struct ScriptedSink {
    fake: ShadowFakeDocument,
    script: Arc<Mutex<Script>>,
}

impl DocumentSink for ScriptedSink {
    fn edit(&mut self, batch: scode_proto::EditBatch) -> scode_proto::ScodeResult<()> {
        let mut guard = self.script.lock().unwrap_or_else(|p| p.into_inner());
        match *guard {
            Script::RejectAll => Err(scode_proto::ScodeError::new(
                ErrorCode::Conflict,
                "scripted sink rejection",
            )),
            Script::Delegate => {
                drop(guard);
                DocumentSink::edit(&mut self.fake, batch)
            }
            Script::TypeOnce => {
                *guard = Script::Delegate;
                drop(guard);
                let _ = self.fake.insert_utf16(0, "TYPED ");
                Err(scode_proto::ScodeError::new(
                    ErrorCode::Conflict,
                    "scripted stale base rejection",
                ))
            }
        }
    }
}

fn scripted_pair(
    doc_id: u32,
    text: &str,
    script: Script,
) -> (
    ShadowFakeDocument,
    Arc<dyn scode_proto::DocumentSource>,
    SharedSink,
) {
    let fake = ShadowFakeDocument::new(scode_proto::DocId::new(doc_id), text);
    let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
    let sink: SharedSink = Arc::new(Mutex::new(ScriptedSink {
        fake: fake.clone(),
        script: Arc::new(Mutex::new(script)),
    }));
    (fake, source, sink)
}

fn conflict_of(app: &App, doc: DocHandle) -> Option<ConflictView> {
    app.document(doc).ok().map(|i| i.conflict)
}

fn doc_is_shared(app: &App, doc: DocHandle) -> bool {
    let text = app.document_text(doc).unwrap_or_default();
    matches!(app.document_edited(doc, &text), Err(e) if e.code == ErrorCode::Conflict)
}

fn settle_until(app: &App, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if done() {
            return;
        }
        let _ = app.poll_events(Duration::from_millis(20));
    }
}

#[test]
fn attack_shared_resync_retry_preserves_concurrent_typing() {
    let fx = make_fixture("w51-shared-resync-typing-");
    let path = write_file(&fx.root, "a.txt", "disk\n");
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let (fake, source, sink) = scripted_pair(230, "one\n", Script::TypeOnce);
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("open scripted typing");
    let reopened = app.reopen_with_encoding(p, doc, Encoding::Guessed);
    assert!(
        reopened.is_err(),
        "attack-shared-resync-retry-preserves-concurrent-typing: reopened={reopened:?} expected Err after sink rejection"
    );
    assert_eq!(
        fake.text(),
        "TYPED one\n",
        "attack-shared-resync-retry-preserves-concurrent-typing: typed editor text must survive a rejected resync"
    );
    let info = app.document(doc).expect("doc info");
    assert!(
        info.dirty,
        "attack-shared-resync-retry-preserves-concurrent-typing: dirty must stay true after rejected resync, info={info:?}"
    );
    assert_eq!(app.document_text(doc).expect("app text"), "TYPED one\n");
}

#[test]
fn attack_shared_open_over_editable_headless_attaches() {
    let fx = make_fixture("w51-shared-over-editable-");
    let path = write_file(&fx.root, "a.rs", "fn a() {}\n");
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let first = app.open_document(p, &path).expect("normal open first");
    let (fake, source, sink) = plain_pair(204, "fn a() {}\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("shared over editable");
    assert_eq!(doc, first);
    assert!(
        doc_is_shared(&app, doc),
        "attack-shared-open-over-editable-headless-attaches: shared=false text={:?}",
        app.document_text(doc).unwrap_or_default()
    );
    fake.insert_utf16(3, "X").expect("fake insert");
    let _ = app.poll_events(Duration::ZERO);
    assert_eq!(
        app.document_text(doc).expect("text after insert"),
        "fn Xa() {}\n"
    );
}

#[test]
fn attack_shared_open_over_readonly_headless_attaches() {
    let fx = make_fixture("w51-shared-over-ro-");
    let path = write_file(&fx.root, "a.rs", "fn a() {}\n");
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let _ro = app.open_document_read_only(&path).expect("ro open first");
    let (fake, source, sink) = plain_pair(203, "fn a() {}\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("shared over ro");
    assert!(
        doc_is_shared(&app, doc),
        "attack-shared-open-over-readonly-headless-attaches: shared=false text={:?}",
        app.document_text(doc).unwrap_or_default()
    );
    let info = app.document(doc).expect("info after shared over ro");
    assert!(
        info.read_only,
        "attack-shared-open-over-readonly-headless-attaches: RO doc must stay RO after conversion, info={info:?}"
    );
    assert_eq!(
        app.save_document(doc).expect_err("ro save refused").code,
        ErrorCode::Permission
    );
    fake.insert_utf16(3, "X").expect("fake insert");
    let _ = app.poll_events(Duration::ZERO);
    assert_eq!(
        app.document_text(doc).expect("text after insert"),
        "fn Xa() {}\n"
    );
}

#[test]
fn attack_shared_open_over_headless_mismatched_snapshot_conflicts() {
    let fx = make_fixture("w51-shared-over-mismatch-");
    let path = write_file(&fx.root, "a.rs", "fn a() {}\n");
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let first = app.open_document(p, &path).expect("normal open first");
    let (_fake, source, sink) = plain_pair(205, "different\n");
    let opened = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink);
    assert!(
        matches!(&opened, Err(e) if e.code == ErrorCode::Conflict),
        "attack-shared-open-over-headless-mismatched-snapshot-conflicts: opened={opened:?} expected E_CONFLICT"
    );
    assert!(
        app.document_edited(first, "fn b() {}\n").is_ok(),
        "mismatched shared open must leave the headless doc editable"
    );
}

#[test]
fn attack_shared_open_over_shared_different_source_conflicts() {
    let fx = make_fixture("w51-shared-over-shared-");
    let path = write_file(&fx.root, "a.rs", "fn a() {}\n");
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let (_fake, source, sink) = plain_pair(206, "fn a() {}\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("first shared open");
    let (_fake2, source2, sink2) = plain_pair(207, "fn a() {}\n");
    let opened = app.open_document_shared(p, &path, &OpenOpts::default(), source2, sink2);
    assert!(
        matches!(&opened, Err(e) if e.code == ErrorCode::Conflict),
        "attack-shared-open-over-shared-different-source-conflicts: opened={opened:?} expected E_CONFLICT"
    );
    assert!(doc_is_shared(&app, doc));
}

#[test]
fn attack_shared_watcher_sink_rejection_surfaces_conflict() {
    let fx = make_fixture("w51-shared-watch-reject-");
    let path = write_file(&fx.root, "a.txt", "one\n");
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let (fake, source, sink) = scripted_pair(231, "one\n", Script::RejectAll);
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("open scripted reject");
    std::fs::write(&path, "two\n").expect("external write");
    for _ in 0..150 {
        let _ = app.poll_events(Duration::from_millis(20));
    }
    assert_eq!(
        conflict_of(&app, doc),
        Some(ConflictView::ChangedOnDisk),
        "attack-shared-watcher-sink-rejection-surfaces-conflict: conflict={:?} text={:?} fake={:?}",
        conflict_of(&app, doc),
        app.document_text(doc).unwrap_or_default(),
        fake.text()
    );
    assert_eq!(fake.text(), "one\n");
}

#[test]
fn attack_shared_watcher_resync_keeps_editor_crlf_text() {
    let fx = make_fixture("w51-shared-watch-crlf-");
    let path = write_bytes(&fx.root, "a.txt", b"one\r\n");
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let (fake, source, sink) = plain_pair(233, "one\r\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("open shared watch crlf");
    std::fs::write(&path, b"two\r\n").expect("external write");
    settle_until(&app, || fake.text().starts_with("two"));
    assert_eq!(
        fake.text(),
        "two\r\n",
        "attack-shared-watcher-resync-keeps-editor-crlf-text: fake={:?} text={:?}",
        fake.text(),
        app.document_text(doc).unwrap_or_default()
    );
}

#[test]
fn attack_shared_reopen_guessed_utf16le_keeps_bytes() {
    let fx = make_fixture("w51-shared-reopen-guessed-");
    let bytes0 = utf16le_bom("a\r\nb\r\n");
    let path = write_bytes(&fx.root, "x.txt", &bytes0);
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let (fake, source, sink) = plain_pair(211, "a\r\nb\r\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("open shared reopen");
    let reopened = app.reopen_with_encoding(p, doc, Encoding::Guessed);
    let save = app.save_document(doc);
    let bytes = std::fs::read(&path).unwrap_or_default();
    assert!(
        reopened.is_ok() && save.is_ok(),
        "attack-shared-reopen-guessed-utf16le-keeps-bytes: reopened={reopened:?} save={save:?}"
    );
    assert_eq!(bytes, bytes0);
    assert_eq!(
        fake.text(),
        "a\r\nb\r\n",
        "attack-shared-reopen-guessed-utf16le-keeps-bytes: fake={:?}",
        fake.text()
    );
}

#[test]
fn attack_shared_nonexistent_crlf_open_save_keeps_crlf_bytes() {
    let fx = make_fixture("w51-shared-ghost-crlf-");
    let path = fx.root.join("ghost.rs");
    let text = "fn a() {}\r\nfn b() {}\r\n";
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let (_fake, source, sink) = plain_pair(201, text);
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("open shared ghost");
    let eol = app.document(doc).map(|i| i.eol);
    let saved = app.save_document(doc);
    let bytes = std::fs::read(&path).unwrap_or_default();
    assert_eq!(
        eol,
        Ok(Eol::Crlf),
        "attack-shared-nonexistent-crlf-open-save-keeps-crlf-bytes: eol={eol:?} save={saved:?}"
    );
    assert!(
        saved.is_ok(),
        "attack-shared-nonexistent-crlf-open-save-keeps-crlf-bytes: save={saved:?}"
    );
    assert_eq!(bytes, text.as_bytes());
}

#[test]
fn attack_detached_ro_external_change_surfaces_conflict() {
    let fx = make_fixture("w51-detached-ro-");
    let outside = fx.base.join("outside.txt");
    std::fs::write(&outside, "out1\n").expect("outside file");
    let app = plain_app(&fx.storage);
    let ro = app.open_document_read_only(&outside).expect("ro outside");
    let edited = app.document_edited(ro, "out-edited\n");
    std::fs::write(&outside, "out2\n").expect("external write");
    settle_until(&app, || {
        conflict_of(&app, ro) == Some(ConflictView::ChangedOnDisk)
    });
    assert_eq!(
        conflict_of(&app, ro),
        Some(ConflictView::ChangedOnDisk),
        "attack-detached-ro-external-change-surfaces-conflict: edited={edited:?} before={:?} text={:?}",
        conflict_of(&app, ro),
        app.document_text(ro).unwrap_or_default()
    );
}
