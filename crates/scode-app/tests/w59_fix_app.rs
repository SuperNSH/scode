use scode_app::testing::ShadowFakeDocument;
use scode_app::{
    App, AppConfig, AppEvent, DocHandle, OpenOpts, ProjectHandle, SharedSink, TrustDecision,
};
use scode_proto::{
    DocId, DocumentSource, EditBatch, ErrorCode, Revision, Subscription, TextSnapshot,
};
use scode_workspace::ConflictView;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
        .unwrap_or_else(|| PathBuf::from("target/w59-tests"));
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

fn plain_app(storage: &Path) -> App {
    App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("App::new")
}

fn open_untrusted(app: &App, root: &Path) -> ProjectHandle {
    app.open_project(root, TrustDecision::Untrusted)
        .expect("open project")
}

fn poll_until(
    app: &App,
    timeout: Duration,
    mut pred: impl FnMut(&AppEvent) -> bool,
) -> Vec<AppEvent> {
    let deadline = Instant::now() + timeout;
    let mut all = Vec::new();
    while Instant::now() < deadline {
        for ev in app.poll_events(Duration::from_millis(20)) {
            let hit = pred(&ev);
            all.push(ev);
            if hit {
                return all;
            }
        }
    }
    all
}

fn settle(app: &App, secs: u64) -> Vec<AppEvent> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut all = Vec::new();
    while Instant::now() < deadline {
        all.extend(app.poll_events(Duration::from_millis(20)));
    }
    all
}

fn quiet_project(label: &str, file: &str, text: &str) -> (Fixture, App, ProjectHandle, PathBuf) {
    let fx = make_fixture(label);
    let path = write_file(&fx.root, file, text);
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    poll_until(&app, Duration::from_secs(60), |ev| {
        matches!(ev, AppEvent::IndexReady { complete: true, .. })
    });
    settle(&app, 1);
    (fx, app, p, path)
}

fn conflict_of(app: &App, doc: DocHandle) -> Option<ConflictView> {
    app.document(doc).ok().map(|i| i.conflict)
}

fn disk_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

struct HookedSource {
    fake: ShadowFakeDocument,
    arm: AtomicBool,
    fired: Arc<AtomicUsize>,
}

impl DocumentSource for HookedSource {
    fn id(&self) -> u64 {
        self.fake.id()
    }
    fn revision(&self) -> Revision {
        if self.arm.load(Ordering::SeqCst) {
            self.arm.store(false, Ordering::SeqCst);
            let text = self.fake.text();
            let at = u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX);
            let _ = self.fake.insert_utf16(at, "X");
            self.fired.fetch_add(1, Ordering::SeqCst);
        }
        self.fake.revision()
    }
    fn snapshot(&self) -> TextSnapshot {
        self.fake.snapshot()
    }
    fn subscribe(&self, callback: Box<dyn Fn(&EditBatch) + Send + Sync>) -> Subscription {
        self.fake.subscribe(callback)
    }
    fn is_dirty(&self) -> bool {
        self.fake.is_dirty()
    }
    fn saved_revision(&self) -> Revision {
        self.fake.saved_revision()
    }
    fn note_saved(&self, rev: Revision) {
        self.fake.note_saved(rev)
    }
}

fn hooked_pair(doc_id: u32, text: &str) -> (ShadowFakeDocument, Arc<HookedSource>, SharedSink) {
    let fake = ShadowFakeDocument::new(DocId::new(doc_id), text);
    let source = Arc::new(HookedSource {
        fake: fake.clone(),
        arm: AtomicBool::new(false),
        fired: Arc::new(AtomicUsize::new(0)),
    });
    let sink: SharedSink = Arc::new(Mutex::new(fake.clone()));
    (fake, source, sink)
}

#[test]
fn w58_02_real_watcher_genuine_rename_to_backup_shape_clean_stays_deleted_at_source() {
    let (_fx, app, p, path) = quiet_project("w59-backup-real-clean-", "a.txt", "v1\n");
    let doc = app.open_document(p, &path).expect("open doc");
    let backup = path.with_file_name("a.txt.orig");
    settle(&app, 1);
    std::fs::rename(&path, &backup).expect("rename to backup-shape");
    let ev = poll_until(
        &app,
        Duration::from_secs(8),
        |ev| matches!(ev, AppEvent::Conflict { doc: d, view: ConflictView::DeletedOnDisk } if *d == doc),
    );
    let info = app.document(doc).expect("info");
    assert_eq!(info.path, path);
    assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
    assert!(!info.dirty);
    assert_eq!(app.document_text(doc).unwrap_or_default(), "v1\n");
    assert_eq!(disk_text(&backup), "v1\n");
    assert_eq!(
        app.save_document(doc).map_err(|e| e.code),
        Err(ErrorCode::Conflict)
    );
    assert!(
        ev.iter()
            .any(|e| matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::DeletedOnDisk } if *d == doc)),
        "missing DeletedOnDisk event: {ev:?}"
    );
    std::fs::write(&path, "v2\n").expect("rewrite source");
    poll_until(
        &app,
        Duration::from_secs(8),
        |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc),
    );
    let info = app.document(doc).expect("info after source rewrite");
    assert_eq!(info.path, path);
    assert_eq!(info.conflict, ConflictView::Clean);
    assert_eq!(app.document_text(doc).unwrap_or_default(), "v2\n");
    assert_eq!(disk_text(&backup), "v1\n");
}

#[test]
fn w58_02_real_watcher_genuine_rename_to_backup_shape_dirty_stays_deleted_at_source() {
    let (_fx, app, p, path) = quiet_project("w59-backup-real-dirty-", "d.txt", "v1\n");
    let doc = app.open_document(p, &path).expect("open doc");
    app.document_edited(doc, "USER EDITS\n").expect("edit");
    let backup = path.with_file_name("d.txt~");
    settle(&app, 1);
    std::fs::rename(&path, &backup).expect("rename to backup-shape");
    poll_until(
        &app,
        Duration::from_secs(8),
        |ev| matches!(ev, AppEvent::Conflict { doc: d, view: ConflictView::DeletedOnDisk } if *d == doc),
    );
    let info = app.document(doc).expect("info");
    assert_eq!(info.path, path);
    assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
    assert!(info.dirty);
    assert_eq!(app.document_text(doc).unwrap_or_default(), "USER EDITS\n");
    assert_eq!(disk_text(&backup), "v1\n");
    assert_eq!(
        app.save_document(doc).map_err(|e| e.code),
        Err(ErrorCode::Conflict)
    );
    std::fs::write(&path, "EXTERNAL v2\n").expect("rewrite source");
    poll_until(
        &app,
        Duration::from_secs(8),
        |ev| matches!(ev, AppEvent::Conflict { doc: d, view: ConflictView::ChangedOnDisk } if *d == doc),
    );
    let info = app.document(doc).expect("info after source rewrite");
    assert_eq!(info.path, path);
    assert_eq!(info.conflict, ConflictView::ChangedOnDisk);
    assert!(info.dirty);
    assert_eq!(app.document_text(doc).unwrap_or_default(), "USER EDITS\n");
    assert_eq!(disk_text(&path), "EXTERNAL v2\n");
    assert_eq!(disk_text(&backup), "v1\n");
}

#[test]
fn w58_03_detached_ro_same_batch_rename_and_write_reloads_new_text() {
    let fx = make_fixture("w59-ro-same-batch-");
    let file = write_file(&fx.base, "watched.txt", "v1\n");
    let app = plain_app(&fx.storage);
    let doc = app.open_document_read_only(&file).expect("open ro");
    settle(&app, 2);
    let renamed = fx.base.join("watched2.txt");
    std::fs::rename(&file, &renamed).expect("rename watched file");
    std::fs::write(&renamed, "v2\n").expect("write renamed file");
    poll_until(
        &app,
        Duration::from_secs(8),
        |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc),
    );
    let info = app.document(doc).expect("info");
    assert_eq!(info.path, renamed);
    assert_eq!(info.conflict, ConflictView::Clean);
    assert_eq!(app.document_text(doc).unwrap_or_default(), "v2\n");
    assert_eq!(conflict_of(&app, doc), Some(ConflictView::Clean));
}

#[test]
fn w58_04_shared_save_as_keystroke_at_pending_guard_saves_snapshot() {
    let (_fx, app, p, path) = quiet_project("w59-saveas-guard-", "a.txt", "base\n");
    let (fake, source, sink) = hooked_pair(2300, "base\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    fake.insert_utf16(0, "TYPED ").expect("type");
    let _ = app.poll_events(Duration::ZERO);
    source.arm.store(true, Ordering::SeqCst);
    let target = _fx.root.join("b.txt");
    let res = app
        .save_as(p, doc, &target, false)
        .map(|r| r.path)
        .map_err(|e| e.code);
    assert_eq!(source.fired.load(Ordering::SeqCst), 1);
    assert_eq!(res, Ok(target.clone()));
    let info = app.document(doc).expect("info");
    assert_eq!(info.path, target);
    assert!(info.dirty);
    assert_eq!(app.document_text(doc).unwrap_or_default(), "TYPED base\nX");
    assert_eq!(disk_text(&target), "TYPED base\n");
    assert_eq!(disk_text(&path), "base\n");
    let retry = app
        .save_as(p, doc, &target, true)
        .map(|r| r.path)
        .map_err(|e| e.code);
    assert_eq!(retry, Ok(target.clone()));
    let info = app.document(doc).expect("info after retry");
    assert!(!info.dirty);
    assert_eq!(app.document_text(doc).unwrap_or_default(), "TYPED base\nX");
    assert_eq!(disk_text(&target), "TYPED base\nX");
}
