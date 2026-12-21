#![allow(clippy::too_many_arguments, clippy::type_complexity)]
mod missed;
mod readdir;
mod w54;
mod w58;
mod w60;
mod w62;
mod w64;
mod w66;
#[cfg(feature = "w71")]
mod w71;
#[cfg(feature = "w71")]
mod w72;
#[cfg(feature = "w71")]
mod w73;
#[cfg(feature = "w71")]
mod w74;
#[cfg(feature = "w71")]
mod w75;
#[cfg(feature = "w71")]
mod w76;
#[cfg(feature = "w71")]
mod w77;
#[cfg(feature = "w71")]
mod w78;
#[cfg(feature = "w71")]
mod w79;
#[cfg(feature = "w71")]
mod w80;
#[cfg(feature = "w71")]
mod w82;
#[cfg(feature = "w71")]
mod w84;
#[cfg(feature = "w71")]
mod w86;
#[cfg(feature = "w71")]
mod w86w;
#[cfg(feature = "w71")]
mod w87;
mod watch_seam;

pub use scode_app_seam as sapp;

pub fn hash_bytes(bytes: &[u8]) -> u64 {
    scode_workspace::hash_bytes(bytes)
}
pub use scode_app_seam::w55_seam as seam;
pub use scode_app_seam::w74_seam as seam74;
pub use scode_app_seam::w75_seam as seam75;
pub use scode_app_seam::w76_seam as seam76;
pub use scode_app_seam::w77_seam as seam77;
pub use scode_app_seam::w78_seam as seam78;
pub use scode_app_seam::w79_seam as seam79;
pub use scode_app_seam::w80_seam as seam80;
pub use scode_app_seam::w82_seam as seam82;
pub use scode_app_seam::w82_poll_seam as seam82poll;
pub use scode_app_seam::w84_seam as seam84;
pub use scode_app_seam::w84_poll_seam as seam84poll;
pub use scode_app_seam::w86_seam as seam86;

use sapp::{
    App, AppConfig, AppEvent, ConflictResolution, DirtyPolicy, DocHandle, OpenOpts, ProjectHandle,
    SharedSink, TrustDecision,
};
use scode_proto::{
    DocId, DocumentSink, DocumentSource, EditBatch, ErrorCode, Revision, ScodeError, ScodeResult,
    Subscription, TextEdit, TextSnapshot,
};
use scode_workspace::{ConflictView, Encoding, Eol};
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

pub fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

pub fn fixture(label: &str) -> Fx {
    let base = tmp_base().join(format!("w55-{label}-{}-{}", std::process::id(), nanos()));
    let root = base.join("proj");
    let storage = base.join("storage");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&storage).unwrap();
    Fx { base, root, storage }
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
    app.open_project(root, TrustDecision::Untrusted)
        .expect("open untrusted")
}

pub fn poll_until(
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

pub fn quiet_project(label: &str, file: &str, text: &str) -> (Fx, App, ProjectHandle, PathBuf) {
    let fx = fixture(label);
    let path = write_text(&fx.root, file, text);
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    wait_index_complete(&app, p);
    settle(&app, 1);
    (fx, app, p, path)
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

pub fn dirty_of(app: &App, doc: DocHandle) -> bool {
    app.document(doc).map(|i| i.dirty).unwrap_or(true)
}

pub fn shared_pair(doc_id: u32, text: &str) -> (sapp::testing::ShadowFakeDocument, Arc<dyn DocumentSource>, SharedSink) {
    let fake = sapp::testing::ShadowFakeDocument::new(DocId::new(doc_id), text);
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let sink: SharedSink = Arc::new(Mutex::new(fake.clone()));
    (fake, source, sink)
}

pub fn doc_is_shared(app: &App, doc: DocHandle) -> bool {
    seam::doc_is_shared(app, doc).unwrap_or(false)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Script {
    RejectAll,
    Delegate,
}

pub struct ScriptedSink {
    pub fake: sapp::testing::ShadowFakeDocument,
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
        }
    }
}

pub fn scripted_pair(
    doc_id: u32,
    text: &str,
) -> (
    sapp::testing::ShadowFakeDocument,
    Arc<dyn DocumentSource>,
    SharedSink,
    Arc<Mutex<Script>>,
    Arc<AtomicUsize>,
) {
    let fake = sapp::testing::ShadowFakeDocument::new(DocId::new(doc_id), text);
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let script = Arc::new(Mutex::new(Script::RejectAll));
    let rejections = Arc::new(AtomicUsize::new(0));
    let sink: SharedSink = Arc::new(Mutex::new(ScriptedSink {
        fake: fake.clone(),
        script: script.clone(),
        rejections: rejections.clone(),
    }));
    (fake, source, sink, script, rejections)
}

/// A `DocumentSource` whose `revision()` inserts one character into the
/// editor document the first time it is called while armed (after `skip`
/// armed calls): it models a keystroke that lands at a chosen call site.
pub struct HookedSource {
    pub fake: sapp::testing::ShadowFakeDocument,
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

pub fn hooked_pair(doc_id: u32, text: &str) -> (sapp::testing::ShadowFakeDocument, Arc<HookedSource>, SharedSink) {
    let fake = sapp::testing::ShadowFakeDocument::new(DocId::new(doc_id), text);
    let source = Arc::new(HookedSource {
        fake: fake.clone(),
        arm: AtomicBool::new(false),
        skip: AtomicUsize::new(0),
        fired: Arc::new(AtomicUsize::new(0)),
    });
    let sink: SharedSink = Arc::new(Mutex::new(fake.clone()));
    (fake, source, sink)
}

/// A non-conformant source: `note_saved` snaps the saved revision to the
/// *current* revision ("clear the dirty flag"), and when armed it types
/// one character first (a keystroke between the app's `revision()` check
/// and its `note_saved(rev)` call). Models the W54 residual #5 window.
pub struct SnapSource {
    pub fake: sapp::testing::ShadowFakeDocument,
    pub arm: AtomicBool,
    pub fired: Arc<AtomicUsize>,
}

impl DocumentSource for SnapSource {
    fn id(&self) -> u64 {
        self.fake.id()
    }
    fn revision(&self) -> Revision {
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
        if self.arm.load(Ordering::SeqCst) {
            self.arm.store(false, Ordering::SeqCst);
            let text = self.fake.text();
            let at = u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX);
            let _ = self.fake.insert_utf16(at, "X");
            self.fired.fetch_add(1, Ordering::SeqCst);
            self.fake.note_saved(self.fake.revision());
            return;
        }
        self.fake.note_saved(rev);
    }
}

pub fn snap_pair(doc_id: u32, text: &str) -> (sapp::testing::ShadowFakeDocument, Arc<SnapSource>, SharedSink) {
    let fake = sapp::testing::ShadowFakeDocument::new(DocId::new(doc_id), text);
    let source = Arc::new(SnapSource {
        fake: fake.clone(),
        arm: AtomicBool::new(false),
        fired: Arc::new(AtomicUsize::new(0)),
    });
    let sink: SharedSink = Arc::new(Mutex::new(fake.clone()));
    (fake, source, sink)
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

pub fn disk_bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_default()
}

pub fn short(events: &[AppEvent], doc: DocHandle) -> String {
    let mut s = Vec::new();
    for ev in events {
        let t = match ev {
            AppEvent::DocumentReloaded { doc: d, rev } if *d == doc => format!("Reloaded(rev={rev:?})"),
            AppEvent::Conflict { doc: d, view } if *d == doc => format!("Conflict({view:?})"),
            AppEvent::FileChanged { path, .. } => format!("FileChanged({})", path.file_name().unwrap().to_string_lossy()),
            AppEvent::RescanNeeded { .. } => "RescanNeeded".to_string(),
            AppEvent::IndexReady { complete, .. } => format!("IndexReady(complete={complete})"),
            #[cfg(feature = "w71")]
            AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => format!("MoveCandidates({})", candidates.iter().map(|c| c.path.file_name().unwrap_or_default().to_string_lossy()).collect::<Vec<_>>().join(",")),
            AppEvent::SessionRestored { .. } => "SessionRestored".to_string(),
            AppEvent::BackupOffered { .. } => "BackupOffered".to_string(),
            AppEvent::LspStatus { .. } => "LspStatus".to_string(),
            AppEvent::SettingsChanged { .. } => "SettingsChanged".to_string(),
            other => format!("{other:?}"),
        };
        s.push(t);
    }
    format!("[{}]", s.join(", "))
}

pub fn encoding_of(app: &App, doc: DocHandle) -> (Encoding, bool, bool, Eol, Eol) {
    seam::encoding(app, doc).expect("encoding")
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut failures: Vec<String> = Vec::new();
    let started = Instant::now();
    let only = args.get(1).cloned();
    let filter = |name: &str| only.as_deref().is_none_or(|o| name.contains(o));
    if filter("w54") {
        w54::run_all(&mut failures, &only);
    }
    if filter("readdir") {
        readdir::run_all(&mut failures);
    }
    if filter("missed") {
        missed::run_all(&mut failures);
    }
    let run_w58 = only.as_deref().is_some_and(|o| {
        o == "w58" || ["backup", "watcher", "ignore", "saveall", "drain"].iter().any(|g| o.contains(g))
    });
    if run_w58 {
        w58::run_all(&mut failures, &only);
    }
    let run_w60 = only.as_deref().is_some_and(|o| {
        o == "w60" || o == "w60diag" || ["w60backup", "w60genuine", "w60attack", "w60retarget", "w60saveas"].iter().any(|g| o.contains(g))
    });
    if run_w60 {
        w60::run_all(&mut failures, &only);
    }
    let run_w62 = only.as_deref().is_some_and(|o| o == "w62" || o == "w62diag" || o.contains("w62") || o.contains("backup") || o.contains("retarget") || o.contains("control-w62"));
    if run_w62 && !only.as_deref().is_some_and(|o| o.contains("w64")) {
        w62::run_all(&mut failures, &only);
    }
    let run_w64 = only.as_deref().is_some_and(|o| o.contains("w64"));
    if run_w64 {
        w64::run_all(&mut failures, &only);
    }
    let run_w66 = only.as_deref().is_some_and(|o| o.contains("w66"));
    if run_w66 {
        w66::run_all(&mut failures, &only);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o.contains("w71")) {
        w71::run_all(&mut failures, &only);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o.contains("w72")) {
        w72::run_all(&mut failures, &only);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o.contains("w73")) {
        w73::run_all(&mut failures, &only);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o.contains("w74")) {
        w74::run_all(&mut failures, &only);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o.contains("w75")) {
        w75::run_all(&mut failures, &only);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o.contains("w76")) {
        w76::run_all(&mut failures, &only);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o.contains("w77")) {
        w77::run_all(&mut failures, &only);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o.contains("w78")) {
        w78::run_all(&mut failures, &only);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o.contains("w79")) {
        w79::run_all(&mut failures, &only);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o.contains("w80")) {
        w80::run_all(&mut failures, &only);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o == "w82") {
        w82::run_all(&mut failures);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o == "w84") {
        w84::run_all(&mut failures);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o == "w86") {
        w86::run_all(&mut failures);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o == "w86w") {
        w86w::run_all(&mut failures);
    }
    #[cfg(feature = "w71")]
    if only.as_deref().is_some_and(|o| o == "w87") {
        w87::run_all(&mut failures);
    }
    println!("FAILURES {} {:?} ({} s)", failures.len(), failures, started.elapsed().as_secs());
    std::process::exit(if failures.is_empty() { 0 } else { 1 });
}
