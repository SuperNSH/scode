use scode_app::testing::ShadowFakeDocument;
use scode_app::{
    App, AppConfig, AppEvent, ConflictResolution, DirtyPolicy, DocHandle, OpenOpts, ProjectHandle,
    SharedSink, TrustDecision,
};
use scode_proto::{
    DocId, DocumentSink, DocumentSource, EditBatch, ErrorCode, Revision, ScodeError, ScodeResult,
    Subscription, TextSnapshot,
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
        .unwrap_or_else(|| PathBuf::from("target/w54-tests"));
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

fn plain_pair(
    doc_id: u32,
    text: &str,
) -> (ShadowFakeDocument, Arc<dyn DocumentSource>, SharedSink) {
    let fake = ShadowFakeDocument::new(DocId::new(doc_id), text);
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let sink: SharedSink = Arc::new(Mutex::new(fake.clone()));
    (fake, source, sink)
}

fn conflict_of(app: &App, doc: DocHandle) -> Option<ConflictView> {
    app.document(doc).ok().map(|i| i.conflict)
}

fn disk_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn doc_is_shared(app: &App, doc: DocHandle) -> bool {
    let text = app.document_text(doc).unwrap_or_default();
    matches!(app.document_edited(doc, &text), Err(e) if e.code == ErrorCode::Conflict)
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

#[derive(Clone, Copy, PartialEq)]
enum Script {
    RejectAll,
    Delegate,
}

struct ScriptedSink {
    fake: ShadowFakeDocument,
    script: Arc<Mutex<Script>>,
}

impl DocumentSink for ScriptedSink {
    fn edit(&mut self, batch: EditBatch) -> ScodeResult<()> {
        match *self.script.lock().unwrap_or_else(|p| p.into_inner()) {
            Script::RejectAll => Err(ScodeError::new(
                ErrorCode::Conflict,
                "scripted sink rejection",
            )),
            Script::Delegate => DocumentSink::edit(&mut self.fake, batch),
        }
    }
}

fn scripted_pair(
    doc_id: u32,
    text: &str,
) -> (
    ShadowFakeDocument,
    Arc<dyn DocumentSource>,
    SharedSink,
    Arc<Mutex<Script>>,
) {
    let fake = ShadowFakeDocument::new(DocId::new(doc_id), text);
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let script = Arc::new(Mutex::new(Script::RejectAll));
    let sink: SharedSink = Arc::new(Mutex::new(ScriptedSink {
        fake: fake.clone(),
        script: script.clone(),
    }));
    (fake, source, sink, script)
}

struct RejectAll;

impl DocumentSink for RejectAll {
    fn edit(&mut self, _batch: EditBatch) -> ScodeResult<()> {
        Err(ScodeError::new(ErrorCode::Conflict, "reject"))
    }
}

#[test]
fn w53_01_save_marks_saved_the_revision_it_wrote_not_one_typed_during_the_write() {
    let (_fx, app, p, path) = quiet_project("w54-marksaved-save-", "a.txt", "base\n");
    let (fake, source, sink) = hooked_pair(801, "base\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    fake.insert_utf16(0, "TYPED ").expect("type");
    app.save_document(doc).expect("control save");
    assert!(!app.document(doc).expect("info").dirty);
    fake.insert_utf16(0, "MORE ").expect("type more");
    source.skip.store(1, Ordering::SeqCst);
    source.arm.store(true, Ordering::SeqCst);
    let report = app.save_document(doc).expect("race save");
    let fired = source.fired.load(Ordering::SeqCst);
    let info = app.document(doc).expect("info");
    assert_eq!(
        fired, 1,
        "W53-01 regression (save): the scripted keystroke must land inside the save window"
    );
    assert_eq!(
        (report.revision, report.bytes_written),
        (Revision(2), "MORE TYPED base\n".len() as u64),
        "the report names the revision whose bytes were written"
    );
    assert_eq!(
        disk_text(&path),
        "MORE TYPED base\n",
        "W53-01 regression (save): the written bytes are the snapshot's"
    );
    assert_eq!(
        (fake.text(), fake.saved_revision(), info.dirty),
        ("MORE TYPED base\nX".to_string(), Revision(1), true),
        "W53-01 regression (save): a keystroke typed during the write was marked saved without being written"
    );
}

#[test]
fn w53_01_clean_reload_marks_saved_the_revision_it_loaded_not_one_typed_after_the_sink_edit() {
    let (_fx, app, p, path) = quiet_project("w54-marksaved-watch-", "a.txt", "one\n");
    let (fake, source, sink) = hooked_pair(802, "one\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    std::fs::write(&path, "two\n").expect("external write");
    source.arm.store(true, Ordering::SeqCst);
    let events = poll_until(
        &app,
        Duration::from_secs(10),
        |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc),
    );
    let fired = source.fired.load(Ordering::SeqCst);
    let reload_rev = events
        .iter()
        .find_map(|ev| match ev {
            AppEvent::DocumentReloaded { doc: d, rev, .. } if *d == doc => Some(*rev),
            _ => None,
        })
        .expect("reload event");
    let info = app.document(doc).expect("info");
    assert_eq!(
        fired, 1,
        "the scripted keystroke must land inside the reload window"
    );
    assert_eq!(
        reload_rev,
        Revision(1),
        "the reload names the revision it loaded"
    );
    assert_eq!(disk_text(&path), "two\n");
    assert_eq!(
        (fake.text(), fake.saved_revision(), info.dirty),
        ("two\nX".to_string(), Revision(0), true),
        "W53-01 regression (reload): a keystroke typed after the sink edit was marked saved without being on disk"
    );
}

#[test]
fn w53_01_control_shared_save_and_reload_without_a_keystroke_mark_the_written_revision_clean() {
    let (_fx, app, p, path) = quiet_project("w54-marksaved-control-", "a.txt", "base\n");
    let (fake, source, sink) = hooked_pair(803, "base\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    fake.insert_utf16(0, "TYPED ").expect("type");
    let report = app.save_document(doc).expect("save");
    assert_eq!(
        (report.revision, fake.saved_revision()),
        (Revision(1), Revision(1))
    );
    assert!(!app.document(doc).expect("info").dirty);
    std::fs::write(&path, "two\n").expect("external write");
    poll_until(
        &app,
        Duration::from_secs(10),
        |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc),
    );
    assert_eq!(
        (fake.text(), fake.saved_revision(), fake.revision()),
        ("two\n".to_string(), Revision(2), Revision(2))
    );
    assert!(!app.document(doc).expect("info").dirty);
    assert_eq!(conflict_of(&app, doc), Some(ConflictView::Clean));
}

#[test]
fn w53_02_detached_ro_sees_atomic_replace_and_later_writes() {
    let fx = make_fixture("w54-ro-atomic-");
    let path = write_file(&fx.base, "outside.txt", "v1\n");
    let app = plain_app(&fx.storage);
    let ro = app.open_document_read_only(&path).expect("open ro");
    settle(&app, 2);
    let tmp = fx.base.join("outside.txt.tmp");
    std::fs::write(&tmp, "v2\n").expect("write temp");
    std::fs::rename(&tmp, &path).expect("atomic replace");
    poll_until(
        &app,
        Duration::from_secs(6),
        |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == ro),
    );
    assert_eq!(
        (
            app.document_text(ro).unwrap_or_default(),
            conflict_of(&app, ro)
        ),
        ("v2\n".to_string(), Some(ConflictView::Clean)),
        "W53-02 regression: an atomic replace of a detached read-only document must reload the new text"
    );
    std::fs::write(&path, "v3\n").expect("in-place write of the replaced file");
    poll_until(
        &app,
        Duration::from_secs(6),
        |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == ro),
    );
    assert_eq!(
        (
            app.document_text(ro).unwrap_or_default(),
            conflict_of(&app, ro)
        ),
        ("v3\n".to_string(), Some(ConflictView::Clean)),
        "W53-02 regression: the watch must survive the inode replacement"
    );
}

#[test]
fn w53_02_control_detached_ro_in_place_change_reloads_exactly_once() {
    let fx = make_fixture("w54-ro-single-");
    let path = write_file(&fx.base, "outside.txt", "v1\n");
    let app = plain_app(&fx.storage);
    let ro = app.open_document_read_only(&path).expect("open ro");
    std::fs::write(&path, "v2\n").expect("in-place write");
    let events = settle(&app, 4);
    let reloads = events
        .iter()
        .filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == ro))
        .count();
    let conflicts = events
        .iter()
        .filter(|e| matches!(e, AppEvent::Conflict { doc: d, .. } if *d == ro))
        .count();
    assert_eq!((reloads, conflicts), (1, 0), "events={events:?}");
    assert_eq!(app.document_text(ro).unwrap_or_default(), "v2\n");
    assert_eq!(conflict_of(&app, ro), Some(ConflictView::Clean));
}

#[test]
fn w53_03_shared_open_over_dirty_headless_with_equal_text_keeps_dirty_and_mutates_nothing() {
    let fx = make_fixture("w54-convert-dirty-equal-");
    let path = write_file(&fx.root, "a.rs", "fn a() {}\n");
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let doc = app.open_document(p, &path).expect("open headless");
    app.document_edited(doc, "fn a() { let x = 1; }\n")
        .expect("edit headless");
    let before = app.document(doc).expect("info before");
    let (fake, source, sink) = plain_pair(810, "fn a() { let x = 1; }\n");
    let opened = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .map_err(|e| e.code);
    let after = app.document(doc).expect("info after");
    fake.insert_utf16(0, "Z").expect("editor insert");
    let _ = app.poll_events(Duration::ZERO);
    assert_eq!(
        opened,
        Err(ErrorCode::Conflict),
        "W53-03 regression: a clean editor over a dirty headless doc discarded the dirty state"
    );
    assert!(!doc_is_shared(&app, doc), "the headless doc stays headless");
    assert_eq!(
        (after.revision, after.dirty, after.path.clone()),
        (before.revision, true, before.path.clone()),
        "nothing mutated"
    );
    assert_eq!(
        app.document_text(doc).unwrap_or_default(),
        "fn a() { let x = 1; }\n",
        "the editor's later keystroke must not reach a refused conversion"
    );
    assert_eq!(disk_text(&path), "fn a() {}\n");
}

#[test]
fn w53_03_control_shared_open_over_dirty_headless_with_dirty_editor_converts() {
    let fx = make_fixture("w54-convert-dirty-dirty-");
    let path = write_file(&fx.root, "a.rs", "fn a() {}\n");
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let doc = app.open_document(p, &path).expect("open headless");
    app.document_edited(doc, "fn a() { let x = 1; }\n")
        .expect("edit headless");
    let (fake, source, sink) = plain_pair(811, "fn a() {}\n");
    fake.insert_utf16(8, " let x = 1; ")
        .expect("type the same text into the editor");
    assert_eq!(fake.text(), "fn a() { let x = 1; }\n");
    let opened = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("dirty editor owns the dirty state");
    assert_eq!(opened, doc);
    assert!(doc_is_shared(&app, doc));
    let info = app.document(doc).expect("info");
    assert!(info.dirty, "the dirty state is preserved: {info:?}");
    assert_eq!(
        app.document_text(doc).unwrap_or_default(),
        "fn a() { let x = 1; }\n"
    );
}

#[test]
fn w53_04_keepmine_save_after_refused_clean_reload_reports_the_overwrite() {
    let (_fx, app, p, path) = quiet_project("w54-clean-reject-", "a.txt", "one\n");
    let (fake, source, sink, script) = scripted_pair(820, "one\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("open shared");
    std::fs::write(&path, "two\n").expect("external write");
    settle(&app, 2);
    let before = conflict_of(&app, doc);
    *script.lock().unwrap() = Script::Delegate;
    let kept = app.resolve_conflict(doc, ConflictResolution::KeepMine);
    let saved = app
        .save_document(doc)
        .map(|r| (r.overwrote_external, r.consented));
    assert_eq!(before, Some(ConflictView::ChangedOnDisk));
    assert!(kept.is_ok());
    assert_eq!(
        (fake.text(), disk_text(&path)),
        ("one\n".to_string(), "one\n".to_string())
    );
    assert_eq!(
        saved,
        Ok((true, true)),
        "W53-04 regression: KeepMine + Save after a refused clean reload overwrote the external change unflagged"
    );
}

#[test]
fn w53_05_fresh_shared_open_over_a_buffer_differing_from_disk_shows_the_conflict_and_refuses_the_silent_overwrite()
 {
    let (fx, app, p, path) = quiet_project("w54-fresh-mismatch-", "b.txt", "b\n");
    let (fake, source, sink) = plain_pair(830, "b typed\n");
    let fresh = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("fresh shared open");
    let info = app.document(fresh).expect("info at open");
    assert_eq!(app.document_text(fresh).unwrap_or_default(), "b typed\n");
    assert!(!info.dirty);
    assert_eq!(
        info.conflict,
        ConflictView::ChangedOnDisk,
        "W53-05 regression: a buffer that differs from the disk opened Clean and a later save overwrote the disk silently"
    );
    fake.insert_utf16(0, "T").expect("type");
    let refused = app.save_document(fresh).map_err(|e| e.code);
    assert_eq!(
        refused,
        Err(ErrorCode::Conflict),
        "the save needs consent first"
    );
    assert_eq!(
        disk_text(&path),
        "b\n",
        "the disk is untouched until the user decides"
    );
    app.resolve_conflict(fresh, ConflictResolution::KeepMine)
        .expect("keep mine");
    let saved = app
        .save_document(fresh)
        .map(|r| (r.overwrote_external, r.consented));
    assert_eq!(saved, Ok((true, true)));
    assert_eq!(disk_text(&path), "Tb typed\n");
    assert_eq!(conflict_of(&app, fresh), Some(ConflictView::Clean));
    let _ = app.close_document(p, fresh, DirtyPolicy::Discard);
    let _ = fx;
}

#[test]
fn w53_05_control_fresh_shared_open_over_equal_disk_text_is_clean() {
    let (_fx, app, p, path) = quiet_project("w54-fresh-equal-", "b.txt", "b\n");
    let (fake, source, sink) = plain_pair(831, "b\n");
    let fresh = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("fresh shared open");
    assert_eq!(conflict_of(&app, fresh), Some(ConflictView::Clean));
    fake.insert_utf16(0, "T").expect("type");
    let saved = app
        .save_document(fresh)
        .map(|r| (r.overwrote_external, r.consented));
    assert_eq!(saved, Ok((false, false)));
    assert_eq!(disk_text(&path), "Tb\n");
}

#[test]
fn w53_05_fresh_shared_open_of_a_crlf_file_with_an_lf_editor_buffer_is_clean() {
    let fx = make_fixture("w54-fresh-crlf-");
    let path = fx.root.join("c.txt");
    std::fs::write(&path, b"a\r\nb\r\n").expect("crlf file");
    let app = plain_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let (_fake, source, sink) = plain_pair(832, "a\nb\n");
    let fresh = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("fresh shared open");
    assert_eq!(
        conflict_of(&app, fresh),
        Some(ConflictView::Clean),
        "the comparison is EOL-normalized"
    );
}

#[test]
fn w53_04_refused_clean_reload_keeps_the_conflict_view_and_the_buffer() {
    let (fx, app, p, path) = quiet_project("w54-refused-state-", "a.txt", "one\n");
    let (fake, source, _sink) = plain_pair(821, "one\n");
    let sink: SharedSink = Arc::new(Mutex::new(RejectAll));
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("open shared");
    std::fs::write(&path, "two\n").expect("external write");
    let events = settle(&app, 3);
    let conflicts = events
        .iter()
        .filter(|e| matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::ChangedOnDisk } if *d == doc))
        .count();
    assert_eq!(conflicts, 1, "events={events:?}");
    assert_eq!(fake.text(), "one\n", "the buffer keeps the user's text");
    assert_eq!(conflict_of(&app, doc), Some(ConflictView::ChangedOnDisk));
    assert!(!app.document(doc).expect("info").dirty);
    let _ = fx;
}
