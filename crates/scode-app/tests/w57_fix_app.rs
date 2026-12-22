use scode_app::testing::ShadowFakeDocument;
use scode_app::{
    App, AppConfig, AppEvent, ConflictResolution, DirtyPolicy, DocHandle, OpenOpts, ProjectHandle,
    SharedSink, TrustDecision,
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
        .unwrap_or_else(|| PathBuf::from("target/w57-tests"));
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
    skip: AtomicUsize,
    fired: Arc<AtomicUsize>,
}

impl DocumentSource for HookedSource {
    fn id(&self) -> u64 {
        self.fake.id()
    }
    fn revision(&self) -> Revision {
        if self.arm.load(Ordering::SeqCst) {
            if self.skip.load(Ordering::SeqCst) > 0 {
                self.skip.fetch_sub(1, Ordering::SeqCst);
            } else {
                self.arm.store(false, Ordering::SeqCst);
                let text = self.fake.text();
                let at = u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX);
                let _ = self.fake.insert_utf16(at, "X");
                self.fired.fetch_add(1, Ordering::SeqCst);
            }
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
        skip: AtomicUsize::new(0),
        fired: Arc::new(AtomicUsize::new(0)),
    });
    let sink: SharedSink = Arc::new(Mutex::new(fake.clone()));
    (fake, source, sink)
}

fn arm_after_pending_guard(source: &HookedSource) {
    source.skip.store(1, Ordering::SeqCst);
    source.arm.store(true, Ordering::SeqCst);
}

#[test]
fn w55_01_real_watcher_backup_rename_then_rewrite_keeps_doc_on_source() {
    let (_fx, app, p, path) = quiet_project("w57-backup-real-", "a.txt", "v1\n");
    let doc = app.open_document(p, &path).expect("open doc");
    let backup = path.with_file_name("a.txt~");
    settle(&app, 1);
    std::fs::rename(&path, &backup).expect("rename to backup");
    std::fs::write(&path, "v2\n").expect("rewrite source");
    poll_until(
        &app,
        Duration::from_secs(8),
        |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc),
    );
    let info = app.document(doc).expect("info");
    assert_eq!(
        info.path, path,
        "W55-01 regression: the document followed the backup rename"
    );
    assert_eq!(app.document_text(doc).unwrap_or_default(), "v2\n");
    assert_eq!(info.conflict, ConflictView::Clean);
    assert!(!info.dirty);
    assert_eq!(disk_text(&backup), "v1\n");
    let saved = app.save_document(doc).expect("save");
    assert_eq!(saved.path, path);
    assert_eq!(disk_text(&path), "v2\n");
    assert_eq!(disk_text(&backup), "v1\n");
}

#[test]
fn w55_01_real_watcher_dirty_backup_rename_conflicts_and_keepmine_saves_source() {
    let (_fx, app, p, path) = quiet_project("w57-backup-dirty-", "a.txt", "v1\n");
    let doc = app.open_document(p, &path).expect("open doc");
    app.document_edited(doc, "USER EDITS\n").expect("edit");
    let backup = path.with_file_name("a.txt~");
    settle(&app, 1);
    std::fs::rename(&path, &backup).expect("rename to backup");
    std::fs::write(&path, "EXTERNAL v2\n").expect("rewrite source");
    poll_until(
        &app,
        Duration::from_secs(8),
        |ev| matches!(ev, AppEvent::Conflict { doc: d, view: ConflictView::ChangedOnDisk } if *d == doc),
    );
    let info = app.document(doc).expect("info");
    assert_eq!(info.path, path);
    assert_eq!(info.conflict, ConflictView::ChangedOnDisk);
    assert!(info.dirty);
    assert_eq!(disk_text(&path), "EXTERNAL v2\n");
    assert_eq!(disk_text(&backup), "v1\n");
    assert_eq!(
        app.save_document(doc).map_err(|e| e.code),
        Err(ErrorCode::Conflict)
    );
    app.resolve_conflict(doc, ConflictResolution::KeepMine)
        .expect("keep mine");
    let saved = app.save_document(doc).expect("save after keep mine");
    assert_eq!(saved.path, path);
    assert_eq!(disk_text(&path), "USER EDITS\n");
    assert_eq!(disk_text(&backup), "v1\n");
}

#[test]
fn w55_02_close_document_saveall_refuses_and_keeps_doc_when_dirtied_during_write() {
    let (_fx, app, p, path) = quiet_project("w57-close-doc-", "a.txt", "base\n");
    let (fake, source, sink) = hooked_pair(1000, "base\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    fake.insert_utf16(0, "TYPED ").expect("type");
    let _ = app.poll_events(Duration::ZERO);
    arm_after_pending_guard(&source);
    let err = app
        .close_document(p, doc, DirtyPolicy::SaveAll)
        .expect_err("close must refuse a doc dirtied during the write");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(err.message.contains(&path.to_string_lossy().to_string()));
    assert_eq!(source.fired.load(Ordering::SeqCst), 1);
    assert!(app.document(doc).is_ok(), "doc must remain open");
    assert_eq!(fake.text(), "TYPED base\nX");
    assert_eq!(disk_text(&path), "TYPED base\nX");
}

#[test]
fn w55_02_close_project_saveall_refuses_and_keeps_project_when_dirtied_during_write() {
    let (_fx, app, p, path) = quiet_project("w57-close-proj-", "a.txt", "base\n");
    let (fake, source, sink) = hooked_pair(1001, "base\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    fake.insert_utf16(0, "TYPED ").expect("type");
    let _ = app.poll_events(Duration::ZERO);
    arm_after_pending_guard(&source);
    let err = app
        .close_project(p, DirtyPolicy::SaveAll)
        .expect_err("close_project must refuse when a doc is dirtied during the write");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(err.message.contains(&path.to_string_lossy().to_string()));
    assert_eq!(source.fired.load(Ordering::SeqCst), 1);
    assert!(app.document(doc).is_ok(), "doc must remain open");
    assert_eq!(app.document_text(doc).unwrap_or_default(), "TYPED base\nX");
    assert_eq!(disk_text(&path), "TYPED base\nX");
    assert_eq!(
        app.close_project(p, DirtyPolicy::Discard)
            .map(|r| r.closed)
            .map_err(|e| e.code),
        Ok(true)
    );
}

#[test]
fn w55_02_delete_file_saveall_refuses_and_keeps_file_when_dirtied_during_write() {
    let (_fx, app, p, path) = quiet_project("w57-delete-file-", "a.txt", "base\n");
    let (fake, source, sink) = hooked_pair(1002, "base\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    fake.insert_utf16(0, "TYPED ").expect("type");
    let _ = app.poll_events(Duration::ZERO);
    arm_after_pending_guard(&source);
    let err = app
        .delete_file(p, &path, DirtyPolicy::SaveAll)
        .expect_err("delete_file must refuse when a doc is dirtied during the write");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(err.message.contains(&path.to_string_lossy().to_string()));
    assert_eq!(source.fired.load(Ordering::SeqCst), 1);
    assert!(app.document(doc).is_ok(), "doc must remain open");
    assert!(path.exists(), "file must not be deleted");
    assert_eq!(fake.text(), "TYPED base\nX");
    assert_eq!(disk_text(&path), "TYPED base\nX");
}

#[test]
fn w55_02_save_all_rechecks_dirty_and_saves_the_keystroke() {
    let (_fx, app, p, path) = quiet_project("w57-save-all-", "a.txt", "base\n");
    let (fake, source, sink) = hooked_pair(1003, "base\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    fake.insert_utf16(0, "TYPED ").expect("type");
    let _ = app.poll_events(Duration::ZERO);
    arm_after_pending_guard(&source);
    let report = app.save_all(p).expect("save_all");
    assert_eq!(source.fired.load(Ordering::SeqCst), 1);
    assert_eq!(report.saved.len(), 1);
    assert!(report.failed.is_empty());
    assert_eq!(report.saved[0].path, path);
    let info = app.document(doc).expect("info");
    assert!(
        !info.dirty,
        "save_all must not report a still-dirty doc as saved"
    );
    assert_eq!(fake.text(), "TYPED base\nX");
    assert_eq!(disk_text(&path), "TYPED base\nX");
}

#[test]
fn w55_03_detached_ro_rename_within_directory_keeps_watch_on_new_path() {
    let fx = make_fixture("w57-ro-rename-");
    let file = write_file(&fx.base, "watched.txt", "v1\n");
    let app = plain_app(&fx.storage);
    let doc = app.open_document_read_only(&file).expect("open ro");
    settle(&app, 2);
    let file2 = fx.base.join("watched2.txt");
    std::fs::rename(&file, &file2).expect("rename watched file");
    poll_until(
        &app,
        Duration::from_secs(8),
        |ev| matches!(ev, AppEvent::FileChanged { path, .. } if *path == file2),
    );
    assert_eq!(app.document(doc).map(|i| i.path).unwrap_or_default(), file2);
    std::fs::write(&file2, "v4\n").expect("write renamed file");
    poll_until(
        &app,
        Duration::from_secs(8),
        |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc),
    );
    assert_eq!(app.document_text(doc).unwrap_or_default(), "v4\n");
    assert_eq!(conflict_of(&app, doc), Some(ConflictView::Clean));
}

#[test]
fn w55_04_detached_ro_under_default_ignored_component_is_watched() {
    let fx = make_fixture("w57-ro-ignored-");
    let file = write_file(&fx.base, "target/build.log", "v1\n");
    let app = plain_app(&fx.storage);
    let doc = app.open_document_read_only(&file).expect("open ro");
    settle(&app, 2);
    std::fs::write(&file, "v2\n").expect("write ignored-component file");
    poll_until(
        &app,
        Duration::from_secs(8),
        |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc),
    );
    assert_eq!(app.document_text(doc).unwrap_or_default(), "v2\n");
    assert_eq!(conflict_of(&app, doc), Some(ConflictView::Clean));
}

#[test]
fn w55_05_shared_save_keystroke_at_pending_guard_is_not_refused() {
    let (_fx, app, p, path) = quiet_project("w57-pending-", "a.txt", "base\n");
    let (fake, source, sink) = hooked_pair(1010, "base\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    fake.insert_utf16(0, "TYPED ").expect("type");
    let _ = app.poll_events(Duration::ZERO);
    source.arm.store(true, Ordering::SeqCst);
    let saved = app
        .save_document(doc)
        .map(|r| r.revision)
        .map_err(|e| e.code);
    assert_eq!(source.fired.load(Ordering::SeqCst), 1);
    assert_eq!(saved, Ok(Revision(1)));
    assert_eq!(disk_text(&path), "TYPED base\n");
    let info = app.document(doc).expect("info");
    assert!(info.dirty, "the keystroke fired during save stays dirty");
    assert_eq!(app.document_text(doc).unwrap_or_default(), "TYPED base\nX");
    let again = app.save_document(doc).expect("retry save");
    assert_eq!(again.revision, Revision(2));
    assert_eq!(disk_text(&path), "TYPED base\nX");
    assert!(!app.document(doc).expect("info").dirty);
}
