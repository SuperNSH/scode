#![allow(clippy::too_many_arguments)]
mod missed;
mod overflow;
mod w51;
mod w52;

use scode_app::testing::ShadowFakeDocument;
use scode_app::{
    App, AppConfig, AppEvent, ConflictResolution, DirtyPolicy, DocHandle, ListOpts, ProjectHandle,
    SharedSink, TrustDecision,
};
use scode_proto::{
    DocId, DocumentSink, DocumentSource, EditBatch, ErrorCode, Revision, ScodeError, ScodeResult,
    Subscription, TextEdit, TextSnapshot,
};
use scode_workspace::{ConflictView, Eol};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Fx {
    pub base: PathBuf,
    pub root: PathBuf,
    pub storage: PathBuf,
}

pub fn tmp_base() -> PathBuf {
    std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"))
}

pub fn fixture(label: &str) -> Fx {
    let base = tmp_base().join(format!("w53-{label}-{}-{}", std::process::id(), nanos()));
    let root = base.join("proj");
    let storage = base.join("storage");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&storage).unwrap();
    Fx { base, root, storage }
}

pub fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

pub fn write_bytes(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

pub fn write_text(root: &Path, rel: &str, text: &str) -> PathBuf {
    write_bytes(root, rel, text.as_bytes())
}

pub fn new_app(storage: &Path) -> App {
    App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("app")
}

pub fn open_untrusted(app: &App, root: &Path) -> ProjectHandle {
    app.open_project(root, TrustDecision::Untrusted).expect("open untrusted")
}

pub fn poll_until(app: &App, timeout: Duration, mut pred: impl FnMut(&AppEvent) -> bool) -> Vec<AppEvent> {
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

pub fn settle(app: &App, secs: u64) -> Vec<AppEvent> {
    settle_ms(app, secs * 1000)
}

pub fn settle_ms(app: &App, ms: u64) -> Vec<AppEvent> {
    let deadline = Instant::now() + Duration::from_millis(ms);
    let mut all = Vec::new();
    while Instant::now() < deadline {
        all.extend(app.poll_events(Duration::from_millis(20)));
    }
    all
}

pub fn wait_index_complete(app: &App, project: ProjectHandle) {
    poll_until(app, Duration::from_secs(60), |ev| {
        matches!(ev, AppEvent::IndexReady { project: p, complete: true, .. } if *p == project)
    });
}

pub fn check(failures: &mut Vec<String>, name: &str, ok: bool, detail: String) {
    println!("{} {name} {detail}", if ok { "PASS" } else { "FAIL" });
    if !ok {
        failures.push(name.to_string());
    }
}

pub fn info(name: &str, detail: String) {
    println!("INFO {name} {detail}");
}

pub fn conflict_of(app: &App, doc: DocHandle) -> Option<ConflictView> {
    app.document(doc).ok().map(|i| i.conflict)
}

pub fn shared_pair(doc_id: u32, text: &str) -> (ShadowFakeDocument, Arc<dyn DocumentSource>, SharedSink) {
    let fake = ShadowFakeDocument::new(DocId::new(doc_id), text);
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let sink: SharedSink = Arc::new(Mutex::new(fake.clone()));
    (fake, source, sink)
}

pub fn doc_is_shared(app: &App, doc: DocHandle) -> bool {
    let text = app.document_text(doc).unwrap_or_default();
    matches!(app.document_edited(doc, &text), Err(e) if e.code == ErrorCode::Conflict)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Script {
    RejectAll,
    Delegate,
    TypeOnce,
}

pub struct ScriptedSink {
    pub fake: ShadowFakeDocument,
    pub script: Arc<Mutex<Script>>,
    pub rejections: Arc<AtomicUsize>,
}

impl DocumentSink for ScriptedSink {
    fn edit(&mut self, batch: EditBatch) -> ScodeResult<()> {
        let mode = *self.script.lock().unwrap_or_else(|p| p.into_inner());
        match mode {
            Script::RejectAll => {
                self.rejections.fetch_add(1, Ordering::SeqCst);
                Err(ScodeError::new(ErrorCode::Conflict, "scripted sink rejection"))
            }
            Script::Delegate => DocumentSink::edit(&mut self.fake, batch),
            Script::TypeOnce => {
                *self.script.lock().unwrap_or_else(|p| p.into_inner()) = Script::Delegate;
                let _ = self.fake.insert_utf16(0, "TYPED ");
                self.rejections.fetch_add(1, Ordering::SeqCst);
                Err(ScodeError::new(ErrorCode::Conflict, "scripted stale base rejection"))
            }
        }
    }
}

pub fn scripted_pair(doc_id: u32, text: &str, script: Script) -> (ShadowFakeDocument, Arc<dyn DocumentSource>, SharedSink, Arc<Mutex<Script>>, Arc<AtomicUsize>) {
    let fake = ShadowFakeDocument::new(DocId::new(doc_id), text);
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let script = Arc::new(Mutex::new(script));
    let rejections = Arc::new(AtomicUsize::new(0));
    let sink: SharedSink = Arc::new(Mutex::new(ScriptedSink {
        fake: fake.clone(),
        script: script.clone(),
        rejections: rejections.clone(),
    }));
    (fake, source, sink, script, rejections)
}

/// A `DocumentSource` whose `revision()` inserts one character into the
/// editor document the first time it is called while armed: it models a
/// keystroke that lands between the app reading the text and reading the
/// revision (the real window is the text flatten; see note).
pub struct HookedSource {
    pub fake: ShadowFakeDocument,
    pub arm: AtomicBool,
    pub skip: AtomicUsize,
    pub fired: Arc<AtomicUsize>,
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

pub fn hooked_pair(doc_id: u32, text: &str) -> (ShadowFakeDocument, Arc<HookedSource>, SharedSink) {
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

pub fn plain_pair(doc_id: u32, text: &str) -> (ShadowFakeDocument, Arc<dyn DocumentSource>, SharedSink) {
    shared_pair(doc_id, text)
}

pub fn utf16le_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFFu8, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

pub fn disk_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}


fn measure_window() {
    for (label, bytes) in [("64KiB", 64 << 10), ("1MiB", 1 << 20), ("10MiB", 10 << 20)] {
        let text: String = std::iter::repeat("fn line() {}\n").take(bytes / 14).collect();
        let fake = ShadowFakeDocument::new(DocId::new(1), &text);
        let _ = DocumentSource::snapshot(&fake).text();
        let n = 20u32;
        let started = Instant::now();
        for _ in 0..n {
            let _ = std::hint::black_box(DocumentSource::snapshot(&fake).text());
        }
        info(
            "w53-01-window",
            format!("{label}: {:?} per source.snapshot().text() (fake source = ShadowDoc rope flatten, release)", started.elapsed() / n),
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("prepfalse-rename") {
        std::process::exit(if w51::prepfalse_rename() { 0 } else { 1 });
    }
    if args.get(1).map(String::as_str) == Some("prepnull-rename") {
        std::process::exit(if w51::prepnull_rename() { 0 } else { 1 });
    }
    let mut failures: Vec<String> = Vec::new();
    let started = Instant::now();
    measure_window();
    w51::run_all(&mut failures);
    missed::run_all(&mut failures);
    w52::run_all(&mut failures);
    overflow::run_all(&mut failures);
    println!("FAILURES {} {:?} ({} s)", failures.len(), failures, started.elapsed().as_secs());
    std::process::exit(if failures.is_empty() { 0 } else { 1 });
}
