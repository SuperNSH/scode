#![allow(dead_code)]
use super::*;
use scode_workspace::FsEventKind;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct Snap {
    path: PathBuf,
    view: ConflictView,
    dirty: bool,
    text: String,
    fs: seam::FileStateView,
}

fn snap(app: &App, doc: DocHandle) -> Snap {
    let info = app.document(doc).expect("info");
    let fs = seam::file_state(app, doc).expect("file state");
    Snap {
        path: info.path.clone(),
        view: info.conflict,
        dirty: info.dirty,
        text: app.document_text(doc).unwrap_or_default(),
        fs,
    }
}

fn raw_file_state(app: &App, doc: DocHandle) -> seam::FileStateView {
    seam::file_state(app, doc).expect("file state")
}

fn relp(p: &Path, root: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

type Ev = (FsEventKind, PathBuf, Option<PathBuf>);

fn renamed(from: &Path, to: &Path) -> Ev {
    (FsEventKind::Renamed, to.to_path_buf(), Some(from.to_path_buf()))
}

fn removed(p: &Path) -> Ev {
    (FsEventKind::Removed, p.to_path_buf(), None)
}

fn created(p: &Path) -> Ev {
    (FsEventKind::Created, p.to_path_buf(), None)
}

fn modified(p: &Path) -> Ev {
    (FsEventKind::Modified, p.to_path_buf(), None)
}

fn renamed_without_old(p: &Path) -> Ev {
    (FsEventKind::Renamed, p.to_path_buf(), None)
}

fn fs_event(ev: &Ev) -> scode_workspace::FsEvent {
    scode_workspace::FsEvent {
        kind: ev.0,
        path: ev.1.clone(),
        old_path: ev.2.clone(),
        cookie: None,
    }
}

fn queue(app: &App, p: ProjectHandle, events: &[Ev]) {
    seam76::queue_events(app, p, events.iter().map(fs_event).collect());
}

fn inject(app: &App, p: ProjectHandle, events: &[Ev]) -> Vec<AppEvent> {
    seam::inject_batch(app, p, events)
}

fn drain(app: &App, ms: u64) -> Vec<AppEvent> {
    let deadline = Instant::now() + Duration::from_millis(ms);
    let mut all = Vec::new();
    while Instant::now() < deadline {
        all.extend(app.poll_events(Duration::from_millis(20)));
    }
    all
}

fn poll_queued(app: &App, p: ProjectHandle) -> (Vec<AppEvent>, usize) {
    let mut polls = 0usize;
    let mut out = Vec::new();
    while seam::pending_len(app, p) > 0 {
        polls += 1;
        out.extend(app.poll_events(Duration::from_millis(20)));
    }
    (out, polls)
}

fn offers_in(out: &[AppEvent], doc: DocHandle) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::MoveCandidates { doc: d, .. } if *d == doc))
        .count()
}

fn last_candidates(out: &[AppEvent], doc: DocHandle) -> Vec<String> {
    out.iter()
        .filter_map(|ev| match ev {
            AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => {
                Some(candidates.iter().map(|c| c.path.file_name().unwrap_or_default().to_string_lossy().to_string()).collect())
            }
            _ => None,
        })
        .next_back()
        .unwrap_or_default()
}

fn rescans_in(out: &[AppEvent]) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::RescanNeeded { .. }))
        .count()
}

fn reloads_in(out: &[AppEvent], doc: DocHandle) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc))
        .count()
}

fn views_in(out: &[AppEvent], doc: DocHandle) -> Vec<ConflictView> {
    out.iter()
        .filter_map(|e| match e {
            AppEvent::Conflict { doc: d, view } if *d == doc => Some(*view),
            _ => None,
        })
        .collect()
}

fn announced(out: &[AppEvent], path: &Path) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::FileChanged { path: p, .. } if p == path))
        .count()
}

fn announced_rel(out: &[AppEvent], root: &Path) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for ev in out {
        if let AppEvent::FileChanged { path, .. } = ev {
            *counts.entry(relp(path, root)).or_insert(0) += 1;
        }
    }
    counts
}

fn fillers(root: &Path, prefix: &str, from: usize, count: usize) -> Vec<Ev> {
    (from..from + count)
        .map(|i| {
            let path = write(root, &format!("{prefix}{i:03}.txt"), "n\n");
            created(&path)
        })
        .collect()
}

struct Proj {
    root: PathBuf,
    base: PathBuf,
    app: Arc<App>,
    p: ProjectHandle,
    hook: Arc<seam76::FsHook76>,
}

fn open_project(label: &str, trusted: bool, files: &[(&str, &str)]) -> Proj {
    let fx = fixture(label);
    for (rel, text) in files {
        write(&fx.root, rel, text);
    }
    let app = Arc::new(new_app(&fx.storage));
    let hook = seam76::install_fs_hook(&app);
    let p = app
        .open_project(
            &fx.root,
            if trusted { TrustDecision::Trusted } else { TrustDecision::Untrusted },
        )
        .expect("open project");
    super::w66::wait_watcher_installed(&app, p);
    let _ = drain(&app, 250);
    Proj { root: fx.root.clone(), base: fx.base.clone(), app, p, hook }
}

fn open_doc(o: &Proj, rel: &str, edit: Option<&str>) -> DocHandle {
    let path = o.root.join(rel);
    let doc = o.app.open_document(o.p, &path).expect("open doc");
    if let Some(text) = edit {
        o.app.document_edited(doc, text).unwrap();
    }
    doc
}

fn on(o: &Proj, path: &Path, action: impl FnOnce(&App) + Send + 'static) {
    assert!(o.hook.on_read(path, action), "hook already armed for {}", path.display());
}

fn window_detail(hook: &seam76::FsHook76) -> String {
    format!("fired={} skipped={}", hook.fired(), hook.skipped())
}

fn type_end(fake: &sapp::testing::ShadowFakeDocument, text: &str) {
    let at = u32::try_from(fake.text().encode_utf16().count()).unwrap();
    fake.insert_utf16(at, text).expect("editor keystroke");
}

/// A `DocumentSource` that types one character into the editor document
/// on every `snapshot()` call while armed: a keystroke landing at each
/// observable call site of the drain (the source keeps typing during it).
struct TypingSource {
    fake: sapp::testing::ShadowFakeDocument,
    remaining: AtomicUsize,
    typed: Arc<AtomicUsize>,
}

impl DocumentSource for TypingSource {
    fn id(&self) -> u64 {
        self.fake.id()
    }
    fn revision(&self) -> Revision {
        self.fake.revision()
    }
    fn snapshot(&self) -> TextSnapshot {
        if self
            .remaining
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |r| r.checked_sub(1))
            .is_ok()
        {
            type_end(&self.fake, "X");
            self.typed.fetch_add(1, Ordering::SeqCst);
        }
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

fn typing_pair(doc_id: u32, text: &str) -> (sapp::testing::ShadowFakeDocument, Arc<TypingSource>, SharedSink) {
    let fake = sapp::testing::ShadowFakeDocument::new(DocId::new(doc_id), text);
    let source = Arc::new(TypingSource {
        fake: fake.clone(),
        remaining: AtomicUsize::new(0),
        typed: Arc::new(AtomicUsize::new(0)),
    });
    let sink: SharedSink = Arc::new(Mutex::new(fake.clone()));
    (fake, source, sink)
}

fn save_code(app: &App, doc: DocHandle) -> Result<PathBuf, ErrorCode> {
    app.save_document(doc).map(|r| r.path).map_err(|e| e.code)
}

fn w78a_double_apply(failures: &mut Vec<String>) {
    let o = open_project("w78a-double-apply", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
    let (pa, pb) = (o.root.join("a.txt"), o.root.join("b.txt"));
    let _b = open_doc(&o, "b.txt", None);
    let (fake, source, sink) = shared_pair(7801, "OLD\n");
    let a = o.app.open_document_shared(o.p, &pa, &OpenOpts::default(), source, sink).expect("open shared");
    type_end(&fake, "X");
    std::fs::write(&pa, "EXT\n").unwrap();
    {
        let fake = fake.clone();
        on(&o, &pb, move |_| type_end(&fake, "Y"));
    }
    queue(&o.app, o.p, &[modified(&pa), modified(&pb)]);
    let out = o.app.poll_events(Duration::from_millis(20));
    let fs = raw_file_state(&o.app, a);
    let info = o.app.document(a).expect("info");
    let text = o.app.document_text(a).expect("text");
    let last_seen = seam::last_seen(&o.app, a);
    let save = save_code(&o.app, a);
    let echo = drain(&o.app, 500);
    check(
        failures,
        "w78a-a-keystroke-before-the-poll-and-a-keystroke-inside-the-window-are-each-applied-exactly-once",
        o.hook.fired() == 1
            && o.hook.skipped() == 0
            && text == "OLD\nXY"
            && fake.text() == "OLD\nXY"
            && fs.mirror_rev == 2
            && fs.saved_rev == 0
            && fs.disk_rev == 1
            && fs.base_rev == 0
            && fs.conflict
            && !fs.consented
            && info.conflict == ConflictView::ChangedOnDisk
            && views_in(&out, a) == vec![ConflictView::ChangedOnDisk]
            && views_in(&echo, a).is_empty()
            && last_seen == Some(fake.revision().as_u64())
            && save == Err(ErrorCode::Conflict)
            && disk_text(&pa) == "EXT\n",
        format!(
            "{} text={:?} editor={:?} file_state=(mirror={} saved={} disk={} base={} conflict={} consented={}) view={:?} last_seen={:?} source_rev={:?} save={:?} disk={:?} events={} | {} events={}",
            window_detail(&o.hook),
            text,
            fake.text(),
            fs.mirror_rev,
            fs.saved_rev,
            fs.disk_rev,
            fs.base_rev,
            fs.conflict,
            fs.consented,
            info.conflict,
            last_seen,
            fake.revision(),
            save,
            disk_text(&pa),
            short(&out, a),
            window_detail(&o.hook),
            short(&echo, a)
        ),
    );
    o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep mine");
    let saved = o.app.save_document(a).expect("consented save");
    let after = raw_file_state(&o.app, a);
    check(
        failures,
        "w78a-after-keepmine-the-consented-save-writes-every-keystroke-once",
        disk_text(&pa) == "OLD\nXY" && saved.overwrote_external && after.mirror_rev == 2 && after.saved_rev == 2 && !after.conflict,
        format!("disk={:?} overwrote={} file_state=({:?})", disk_text(&pa), saved.overwrote_external, after),
    );
}

fn w78a_typing_during_the_drain(failures: &mut Vec<String>) {
    let o = open_project("w78a-typing-during-drain", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
    let pa = o.root.join("a.txt");
    let _b = open_doc(&o, "b.txt", None);
    let (fake, source, sink) = typing_pair(7802, "OLD\n");
    let typed = source.typed.clone();
    let a = o.app.open_document_shared(o.p, &pa, &OpenOpts::default(), source.clone(), sink).expect("open shared");
    std::fs::write(&pa, "EXT\n").unwrap();
    source.remaining.store(12, Ordering::SeqCst);
    queue(&o.app, o.p, &[modified(&pa)]);
    let out = o.app.poll_events(Duration::from_millis(20));
    let fs = raw_file_state(&o.app, a);
    let info = o.app.document(a).expect("info");
    let expected = format!("OLD\n{}", "X".repeat(12));
    let text = fake.text();
    let save = save_code(&o.app, a);
    let echo = drain(&o.app, 500);
    let s = snap(&o.app, a);
    check(
        failures,
        "w78a-a-source-keeps-typing-at-every-drain-call-site-converges-without-a-resync-and-conflicts",
        o.hook.fired() == 0
            && typed.load(Ordering::SeqCst) == 12
            && fake.revision().as_u64() == 12
            && text == expected
            && fs.mirror_rev == 12
            && fs.saved_rev == 0
            && fs.conflict
            && !fs.consented
            && info.conflict == ConflictView::ChangedOnDisk
            && views_in(&out, a) == vec![ConflictView::ChangedOnDisk]
            && reloads_in(&out, a) + reloads_in(&echo, a) == 0
            && save == Err(ErrorCode::Conflict)
            && s.text == expected
            && s.view == ConflictView::ChangedOnDisk,
        format!(
            "typed={} source_rev={:?} text={:?} file_state=(mirror={} saved={} conflict={} consented={}) view={:?} save={:?} reloads={} events={} | {}",
            typed.load(Ordering::SeqCst),
            fake.revision(),
            text,
            fs.mirror_rev,
            fs.saved_rev,
            fs.conflict,
            fs.consented,
            info.conflict,
            save,
            reloads_in(&out, a) + reloads_in(&echo, a),
            short(&out, a),
            short(&echo, a)
        ),
    );
    o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep mine");
    let saved = o.app.save_document(a).expect("consented save");
    let after = raw_file_state(&o.app, a);
    check(
        failures,
        "w78a-the-consented-save-then-writes-exactly-the-typed-text",
        disk_text(&pa) == expected && after.mirror_rev == 12 && after.saved_rev == 12 && fake.is_dirty() == false,
        format!("disk_ok={} file_state=({:?}) editor_dirty={}", disk_text(&pa) == expected, after, fake.is_dirty()),
    );
}

fn w78a_unchanged_bytes_control(failures: &mut Vec<String>) {
    let o = open_project("w78a-unchanged-control", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
    let pa = o.root.join("a.txt");
    let _b = open_doc(&o, "b.txt", None);
    let (fake, source, sink) = shared_pair(7803, "OLD\n");
    let a = o.app.open_document_shared(o.p, &pa, &OpenOpts::default(), source, sink).expect("open shared");
    {
        let fake = fake.clone();
        on(&o, &pa, move |_| type_end(&fake, "X"));
    }
    queue(&o.app, o.p, &[modified(&pa)]);
    let out = o.app.poll_events(Duration::from_millis(20));
    let mid = raw_file_state(&o.app, a);
    let echo = drain(&o.app, 500);
    let drained = snap(&o.app, a);
    std::fs::write(&pa, "EXT\n").unwrap();
    let out2 = inject(&o.app, o.p, &[modified(&pa)]);
    let s = snap(&o.app, a);
    let save = save_code(&o.app, a);
    check(
        failures,
        "w78a-a-keystroke-inside-the-window-on-unchanged-bytes-skips-the-drain-and-the-next-write-still-conflicts",
        o.hook.fired() == 1
            && views_in(&out, a).is_empty()
            && reloads_in(&out, a) == 0
            && mid.mirror_rev <= 1
            && drained.text == "OLD\nX"
            && drained.dirty
            && drained.view == ConflictView::Clean
            && s.text == "OLD\nX"
            && s.view == ConflictView::ChangedOnDisk
            && views_in(&out2, a) == vec![ConflictView::ChangedOnDisk]
            && save == Err(ErrorCode::Conflict)
            && disk_text(&pa) == "EXT\n",
        format!(
            "{} events_after_poll={} mid_mirror={} after_next_poll text={:?} dirty={} view={:?} | after_write view={:?} save={:?} disk={:?} events={}",
            window_detail(&o.hook),
            short(&out, a),
            mid.mirror_rev,
            drained.text,
            drained.dirty,
            drained.view,
            s.view,
            save,
            disk_text(&pa),
            short(&out2, a)
        ),
    );
    let _ = echo;
}

fn w78a_drain_calls_no_revision(failures: &mut Vec<String>) {
    let o = open_project("w78a-no-revision-call", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
    let pa = o.root.join("a.txt");
    let _b = open_doc(&o, "b.txt", None);
    let (fake, source, sink) = hooked_pair(7804, "OLD\n");
    let a = o.app.open_document_shared(o.p, &pa, &OpenOpts::default(), source.clone(), sink).expect("open shared");
    type_end(&fake, "X");
    std::fs::write(&pa, "EXT\n").unwrap();
    source.arm.store(true, Ordering::SeqCst);
    source.skip.store(0, Ordering::SeqCst);
    let out = inject(&o.app, o.p, &[modified(&pa)]);
    source.arm.store(false, Ordering::SeqCst);
    let s = snap(&o.app, a);
    let save = save_code(&o.app, a);
    check(
        failures,
        "w78a-the-under-lock-drain-before-the-dirty-branch-calls-no-revision-on-the-editor-source",
        source.fired.load(Ordering::SeqCst) == 0
            && s.text == "OLD\nX"
            && s.fs.mirror_rev == 1
            && s.view == ConflictView::ChangedOnDisk
            && save == Err(ErrorCode::Conflict),
        format!(
            "revision_calls_fired={} text={:?} mirror={} view={:?} save={:?} events={}",
            source.fired.load(Ordering::SeqCst),
            s.text,
            s.fs.mirror_rev,
            s.view,
            save,
            short(&out, a)
        ),
    );
}

fn under_lock_drain(failures: &mut Vec<String>) {
    w78a_double_apply(failures);
    w78a_typing_during_the_drain(failures);
    w78a_unchanged_bytes_control(failures);
    w78a_drain_calls_no_revision(failures);
}

struct FcCase {
    name: &'static str,
    label: &'static str,
    files: Vec<(&'static str, &'static str)>,
    open: Vec<&'static str>,
    disk: Box<dyn Fn(&Path)>,
    events: Box<dyn Fn(&Path) -> Vec<Ev>>,
    expect: Vec<(&'static str, usize)>,
}

fn run_fc_case(failures: &mut Vec<String>, case: FcCase) {
    let o = open_project(case.label, false, &case.files);
    for rel in &case.open {
        let _ = open_doc(&o, rel, None);
    }
    (case.disk)(&o.root);
    let events = (case.events)(&o.root);
    let out = inject(&o.app, o.p, &events);
    let counts = announced_rel(&out, &o.root);
    let mut bad = Vec::new();
    for (path, want) in &case.expect {
        let got = counts.get(*path).copied().unwrap_or(0);
        if got != *want {
            bad.push(format!("{path}: announced {got}, expected {want}"));
        }
    }
    check(failures, case.name, bad.is_empty(), format!("file_changed={counts:?} bad={bad:?}"));
}

fn fc_case(
    name: &'static str,
    label: &'static str,
    files: &[(&'static str, &'static str)],
    open: &[&'static str],
    disk: impl Fn(&Path) + 'static,
    events: impl Fn(&Path) -> Vec<Ev> + 'static,
    expect: &[(&'static str, usize)],
) -> FcCase {
    FcCase {
        name,
        label,
        files: files.to_vec(),
        open: open.to_vec(),
        disk: Box::new(disk),
        events: Box::new(events),
        expect: expect.to_vec(),
    }
}

fn docless_renames(failures: &mut Vec<String>) {
    run_fc_case(
        failures,
        fc_case(
            "w78b-a-doc-less-file-rename-announces-its-destination-once",
            "w78b-file",
            &[("u.txt", "U\n"), ("d/v.txt", "V\n")],
            &["u.txt"],
            |root| std::fs::rename(root.join("d/v.txt"), root.join("d/z.txt")).unwrap(),
            |root| vec![renamed(&root.join("d/v.txt"), &root.join("d/z.txt"))],
            &[("d/z.txt", 1), ("d/v.txt", 0)],
        ),
    );
    run_fc_case(
        failures,
        fc_case(
            "w78b-a-doc-less-folder-rename-announces-its-destination-once",
            "w78b-folder",
            &[("u.txt", "U\n"), ("d/v.txt", "V\n"), ("d/w.txt", "W\n")],
            &["u.txt"],
            |root| std::fs::rename(root.join("d"), root.join("e")).unwrap(),
            |root| vec![renamed(&root.join("d"), &root.join("e"))],
            &[("e", 1), ("d", 0)],
        ),
    );
    run_fc_case(
        failures,
        fc_case(
            "w78b-a-rename-without-an-old-path-announces-its-path-once",
            "w78b-no-old",
            &[("u.txt", "U\n")],
            &["u.txt"],
            |_| {},
            |root| vec![renamed_without_old(&root.join("x.txt"))],
            &[("x.txt", 1)],
        ),
    );
    run_fc_case(
        failures,
        fc_case(
            "w78b-created-modified-and-removed-naming-no-document-announce-once-each-and-naming-a-document-announce-nothing",
            "w78b-kinds",
            &[("u.txt", "U\n"), ("k.txt", "K\n")],
            &["u.txt"],
            |_| {},
            |root| vec![created(&root.join("k.txt")), modified(&root.join("k.txt")), removed(&root.join("k.txt")), removed(&root.join("ndir")), modified(&root.join("u.txt"))],
            &[("k.txt", 3), ("ndir", 1), ("u.txt", 0)],
        ),
    );
    run_fc_case(
        failures,
        fc_case(
            "w78b-a-doc-less-swap-announces-both-destinations-once",
            "w78b-swap",
            &[("u.txt", "U\n"), ("k.txt", "K\n"), ("l.txt", "L\n")],
            &["u.txt"],
            |root| {
                std::fs::rename(root.join("k.txt"), root.join("t.txt")).unwrap();
                std::fs::rename(root.join("l.txt"), root.join("k.txt")).unwrap();
                std::fs::rename(root.join("t.txt"), root.join("l.txt")).unwrap();
            },
            |root| vec![renamed(&root.join("k.txt"), &root.join("l.txt")), renamed(&root.join("l.txt"), &root.join("k.txt"))],
            &[("l.txt", 1), ("k.txt", 1)],
        ),
    );
    run_fc_case(
        failures,
        fc_case(
            "w78b-a-doc-less-file-chain-announces-each-destination-once",
            "w78b-chain",
            &[("u.txt", "U\n"), ("k.txt", "K\n")],
            &["u.txt"],
            |root| {
                std::fs::rename(root.join("k.txt"), root.join("t.txt")).unwrap();
                std::fs::rename(root.join("t.txt"), root.join("l.txt")).unwrap();
            },
            |root| vec![renamed(&root.join("k.txt"), &root.join("t.txt")), renamed(&root.join("t.txt"), &root.join("l.txt"))],
            &[("t.txt", 1), ("l.txt", 1), ("k.txt", 0)],
        ),
    );
    run_fc_case(
        failures,
        fc_case(
            "w78b-a-doc-less-out-of-order-chain-announces-each-destination-once",
            "w78b-ooo",
            &[("u.txt", "U\n"), ("k.txt", "K\n")],
            &["u.txt"],
            |root| {
                std::fs::rename(root.join("k.txt"), root.join("t.txt")).unwrap();
                std::fs::rename(root.join("t.txt"), root.join("l.txt")).unwrap();
            },
            |root| vec![renamed(&root.join("t.txt"), &root.join("l.txt")), renamed(&root.join("k.txt"), &root.join("t.txt"))],
            &[("t.txt", 1), ("l.txt", 1), ("k.txt", 0)],
        ),
    );
    run_fc_case(
        failures,
        fc_case(
            "w78b-a-doc-less-folder-first-chain-announces-the-folder-and-the-final-file-once",
            "w78b-folder-first",
            &[("u.txt", "U\n"), ("d/v.txt", "V\n")],
            &["u.txt"],
            |root| {
                std::fs::rename(root.join("d"), root.join("e")).unwrap();
                std::fs::rename(root.join("e/v.txt"), root.join("e/y.txt")).unwrap();
            },
            |root| vec![renamed(&root.join("d"), &root.join("e")), renamed(&root.join("d/v.txt"), &root.join("e/y.txt"))],
            &[("e", 1), ("e/y.txt", 1), ("d", 0), ("d/v.txt", 0)],
        ),
    );
    run_fc_case(
        failures,
        fc_case(
            "w78b-a-rename-naming-an-open-document-announces-the-destination-once-and-never-the-source",
            "w78b-carry",
            &[("u.txt", "U\n")],
            &["u.txt"],
            |root| std::fs::rename(root.join("u.txt"), root.join("z.txt")).unwrap(),
            |root| vec![renamed(&root.join("u.txt"), &root.join("z.txt"))],
            &[("z.txt", 1), ("u.txt", 0)],
        ),
    );
    run_fc_case(
        failures,
        fc_case(
            "w78b-a-removal-and-a-rename-of-the-same-path-in-one-batch-carry-the-document-and-announce-the-destination-and-the-vacated-source-once",
            "w78b-deleted-source",
            &[("x.txt", "X\n"), ("b.txt", "B\n")],
            &["x.txt", "b.txt"],
            |root| {
                std::fs::remove_file(root.join("x.txt")).unwrap();
                std::fs::write(root.join("z.txt"), "X\n").unwrap();
            },
            |root| vec![removed(&root.join("x.txt")), renamed(&root.join("x.txt"), &root.join("z.txt"))],
            &[("z.txt", 1), ("x.txt", 1)],
        ),
    );
    {
        let o = open_project("w78b-deleted-source-detail", false, &[("x.txt", "X\n"), ("b.txt", "B\n")]);
        let x = open_doc(&o, "x.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        std::fs::remove_file(o.root.join("x.txt")).unwrap();
        let _first = drain(&o.app, 900);
        std::fs::write(o.root.join("z.txt"), "X\n").unwrap();
        let out = inject(&o.app, o.p, &[renamed(&o.root.join("x.txt"), &o.root.join("z.txt"))]);
        let s = snap(&o.app, x);
        let follow = o.app.follow_move(x, &o.root.join("z.txt")).map_err(|e| e.code);
        let s2 = snap(&o.app, x);
        check(
            failures,
            "w78b-the-destination-of-a-rename-leaving-a-deleted-document-is-a-listed-candidate-and-follows",
            s.path == o.root.join("x.txt")
                && s.view == ConflictView::DeletedOnDisk
                && last_candidates(&out, x) == vec!["z.txt".to_string()]
                && follow == Ok(())
                && s2.path == o.root.join("z.txt")
                && s2.view == ConflictView::Clean
                && s2.text == "X\n",
            format!(
                "before path={} view={:?} candidates={:?} events={} | follow={follow:?} after path={} view={:?} text={:?}",
                relp(&s.path, &o.root),
                s.view,
                last_candidates(&out, x),
                short(&out, x),
                relp(&s2.path, &o.root),
                s2.view,
                s2.text
            ),
        );
    }
    run_fc_case(
        failures,
        fc_case(
            "w78b-a-doc-less-rename-to-a-backup-shaped-name-announces-its-destination-once",
            "w78b-backup-docless",
            &[("u.txt", "U\n"), ("n.txt", "N\n")],
            &["u.txt"],
            |root| std::fs::rename(root.join("n.txt"), root.join("n.txt~")).unwrap(),
            |root| vec![renamed(&root.join("n.txt"), &root.join("n.txt~"))],
            &[("n.txt~", 1), ("n.txt", 0)],
        ),
    );
    {
        let o = open_project("w78b-hold", false, &[("f.txt", "V1\n"), ("u.txt", "U\n")]);
        let f = open_doc(&o, "f.txt", None);
        let _u = open_doc(&o, "u.txt", None);
        std::fs::rename(o.root.join("f.txt"), o.root.join("f.txt~")).unwrap();
        let out = inject(&o.app, o.p, &[renamed(&o.root.join("f.txt"), &o.root.join("f.txt~"))]);
        let s = snap(&o.app, f);
        info(
            "w78b-hold-of-a-rename-to-a-backup-destination-announcement-counts",
            format!(
                "path={} view={:?} file_changed={:?} events={}",
                relp(&s.path, &o.root),
                s.view,
                announced_rel(&out, &o.root),
                short(&out, f)
            ),
        );
    }
    {
        let o = open_project("w78b-one-batch", false, &[("u.txt", "U\n"), ("d/v.txt", "V\n"), ("d/w.txt", "W\n"), ("k.txt", "K\n"), ("l.txt", "L\n"), ("n.txt", "N\n")]);
        let _u = open_doc(&o, "u.txt", None);
        let (v, z, d, e, k, l, t, n, nb) = (o.root.join("d/v.txt"), o.root.join("d/z.txt"), o.root.join("d"), o.root.join("e"), o.root.join("k.txt"), o.root.join("l.txt"), o.root.join("t.txt"), o.root.join("n.txt"), o.root.join("n.txt~"));
        std::fs::rename(&v, &z).unwrap();
        std::fs::rename(&k, &t).unwrap();
        std::fs::rename(&l, &k).unwrap();
        std::fs::rename(&t, &l).unwrap();
        std::fs::rename(&n, &nb).unwrap();
        std::fs::rename(&d, &e).unwrap();
        let out = inject(&o.app, o.p, &[renamed(&v, &z), renamed(&k, &l), renamed(&l, &k), renamed(&n, &nb), renamed(&d, &e)]);
        let counts = announced_rel(&out, &o.root);
        check(
            failures,
            "w78b-one-batch-of-doc-less-renames-announces-each-destination-once",
            counts.get("d/z.txt") == Some(&1) && counts.get("l.txt") == Some(&1) && counts.get("k.txt") == Some(&1) && counts.get("n.txt~") == Some(&1) && counts.get("e") == Some(&1) && counts.values().sum::<usize>() == 5,
            format!("file_changed={counts:?}"),
        );
    }
    {
        let o = open_project("w78b-chunked", false, &[("u.txt", "U\n"), ("d/v.txt", "V\n"), ("d/w.txt", "W\n")]);
        let _u = open_doc(&o, "u.txt", None);
        let (v, z, d, e) = (o.root.join("d/v.txt"), o.root.join("d/z.txt"), o.root.join("d"), o.root.join("e"));
        std::fs::rename(&v, &z).unwrap();
        std::fs::rename(&d, &e).unwrap();
        let mut events = vec![renamed(&v, &z)];
        events.extend(fillers(&o.root, "w78b-chunked-", 0, 255));
        events.push(renamed(&d, &e));
        queue(&o.app, o.p, &events);
        assert_eq!(seam::pending_len(&o.app, o.p), 257);
        let first_chunk = o.app.poll_events(Duration::from_millis(20));
        assert_eq!(seam::pending_len(&o.app, o.p), 1, "one event waits for chunk 2");
        assert!(seam78::batch_in_progress(&o.app, o.p), "the batch is stored between the chunks");
        let (rest, polls) = poll_queued(&o.app, o.p);
        let all: Vec<AppEvent> = first_chunk.into_iter().chain(rest).collect();
        let counts = announced_rel(&all, &o.root);
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
        check(
            failures,
            "w78b-a-doc-less-rename-split-over-two-chunks-is-announced-once-and-the-second-chunks-rename-once",
            polls == 1 && counts.get("d/z.txt") == Some(&1) && counts.get("e") == Some(&1) && !seam78::batch_in_progress(&o.app, o.p),
            format!("polls={polls} z={} e={} in_progress={} events={}", counts.get("d/z.txt").copied().unwrap_or(0), counts.get("e").copied().unwrap_or(0), seam78::batch_in_progress(&o.app, o.p), all.iter().filter(|e| matches!(e, AppEvent::FileChanged { .. })).count()),
        );
    }
    {
        let o = open_project("w78b-real-watcher", false, &[("u.txt", "U\n"), ("d/v.txt", "V\n"), ("d/w.txt", "W\n"), ("k.txt", "K\n")]);
        let _u = open_doc(&o, "u.txt", None);
        let (d, e, v, z, k, l) = (o.root.join("d"), o.root.join("e"), o.root.join("d/v.txt"), o.root.join("d/z.txt"), o.root.join("k.txt"), o.root.join("l.txt"));
        std::fs::rename(&v, &z).unwrap();
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(&k, &l).unwrap();
        std::fs::rename(&l, &k).unwrap();
        let out = drain(&o.app, 2000);
        let final_path = e.join("z.txt");
        info(
            "w78b-real-watcher-doc-less-file-folder-and-rename-back-announcement-counts",
            format!(
                "z={} e={} l={} k={} exists={} events=[{}]",
                announced(&out, &z),
                announced(&out, &e),
                announced(&out, &l),
                announced(&out, &k),
                final_path.exists(),
                out.iter().map(|e| format!("{e:?}")).collect::<Vec<_>>().join(" | ")
            ),
        );
        check(
            failures,
            "w78b-the-real-watcher-announces-every-doc-less-rename-destination-at-least-once",
            final_path.exists() && announced(&out, &z) >= 1 && announced(&out, &e) >= 1 && announced(&out, &k) >= 1,
            format!("z={} e={} l={} k={}", announced(&out, &z), announced(&out, &e), announced(&out, &l), announced(&out, &k)),
        );
    }
}

fn rename_onto_open_document(failures: &mut Vec<String>, mode: &str) {
    let chunked = mode == "chunked";
    let real = mode == "real";
    let label = format!("w78c-onto-open-{mode}");
    let o = open_project(&label, false, &[("a.txt", "A\n"), ("c.txt", "C\n")]);
    let (pa, pc) = (o.root.join("a.txt"), o.root.join("c.txt"));
    let a = open_doc(&o, "a.txt", None);
    let mut b_slot = None;
    if !chunked {
        b_slot = Some(open_doc(&o, "c.txt", None));
    }
    std::fs::rename(&pa, &pc).unwrap();
    let out = if chunked {
        let mut events = fillers(&o.root, "w78c-f-", 0, 256);
        events.push(renamed(&pa, &pc));
        queue(&o.app, o.p, &events);
        let _ = o.app.poll_events(Duration::from_millis(20));
        assert_eq!(seam::pending_len(&o.app, o.p), 1, "the rename waits for chunk 2");
        let mid = snap(&o.app, a);
        assert_eq!(mid.path, pa, "fixture: chunk 1 did not carry the document");
        b_slot = Some(open_doc(&o, "c.txt", None));
        poll_queued(&o.app, o.p).0
    } else if real {
        drain(&o.app, 1500)
    } else {
        inject(&o.app, o.p, &[renamed(&pa, &pc)])
    };
    let b = b_slot.expect("the destination document");
    let echo = if real { Vec::new() } else { drain(&o.app, 600) };
    let (sa, sb) = (snap(&o.app, a), snap(&o.app, b));
    let twins = seam78::docs_at_path(&o.app, o.p, &pc);
    let tag = match mode {
        "chunked" => "opened-at-the-destination-between-the-chunks",
        "real" => "both-open-real-watcher",
        _ => "both-open",
    };
    check(
        failures,
        &format!("w78c-a-rename-onto-an-open-document-{tag}-leaves-one-document-per-path"),
        twins.len() == 1 && (sa.path == pc) != (sb.path == pc),
        format!(
            "a_path={} a_text={:?} a_view={:?} | b_path={} b_text={:?} b_view={:?} | docs_at_c={} (open_seq a={:?} b={:?}) events={} | {}",
            relp(&sa.path, &o.root),
            sa.text,
            sa.view,
            relp(&sb.path, &o.root),
            sb.text,
            sb.view,
            twins.len(),
            seam78::doc_open_seq(&o.app, a),
            seam78::doc_open_seq(&o.app, b),
            short(&out, a),
            short(&echo, a)
        ),
    );
    std::fs::write(&pc, "EXT\n").unwrap();
    let out2 = inject(&o.app, o.p, &[modified(&pc)]);
    let (sa2, sb2) = (snap(&o.app, a), snap(&o.app, b));
    let first = seam78::first_doc_at_path(&o.app, o.p, &pc);
    let both_fresh = sa2.path == pa && sb2.text == "EXT\n" && seam78::docs_at_path(&o.app, o.p, &pc).len() == 1;
    let stale = if sb2.text != "EXT\n" { b } else { a };
    let stale_text = if stale == a { sa2.text.clone() } else { sb2.text.clone() };
    check(
        failures,
        &format!("w78c-an-external-write-to-a-path-shared-after-a-rename-{tag}-is-observed-by-every-document-there"),
        both_fresh && sb2.view == ConflictView::Clean && sa2.view == ConflictView::DeletedOnDisk,
        format!(
            "a_text={:?} a_view={:?} | b_text={:?} b_view={:?} | first_doc_at_path={} events={}",
            sa2.text,
            sa2.view,
            sb2.text,
            sb2.view,
            if first == Some(a) { "a" } else if first == Some(b) { "b" } else { "none" },
            short(&out2, a)
        ),
    );
    let fresh = if stale == a { b } else { a };
    o.app.document_edited(fresh, "FRESH EDITS\n").expect("type into the observed twin");
    let fresh_save = o.app.save_document(fresh).expect("save the observed twin");
    let out3 = inject(&o.app, o.p, &[modified(&pc)]);
    let stale_after = snap(&o.app, stale);
    let stale_saw_it = stale_after.text == "FRESH EDITS\n";
    o.app.document_edited(stale, "STALE EDITS\n").expect("type into the unobserved twin");
    let stale_save = o.app.save_document(stale);
    check(
        failures,
        &format!("w78c-the-unobserved-twin-{tag}-reloads-the-other-twins-save-or-its-own-save-is-refused-or-flagged"),
        (stale_saw_it || stale_save.is_err()) && !(disk_text(&pc) == "STALE EDITS\n" && stale_save.as_ref().ok().is_some_and(|r| !r.overwrote_external)),
        format!(
            "fresh_save_bytes={} disk_after_fresh_save={:?} | stale_text_after_modified={:?} stale_view={:?} events={} | stale_save={:?} disk_after_stale_save={:?} fresh_edits_lost={}",
            fresh_save.bytes_written,
            "FRESH EDITS\n",
            stale_after.text,
            stale_after.view,
            short(&out3, stale),
            stale_save.as_ref().map(|r| (r.bytes_written, r.overwrote_external)).map_err(|e| e.code),
            disk_text(&pc),
            disk_text(&pc) != "FRESH EDITS\n"
        ),
    );
    std::fs::write(&pc, "EXT2\n").unwrap();
    let _ = inject(&o.app, o.p, &[modified(&pc)]);
    let stale_now = snap(&o.app, stale);
    let save = o.app.save_document(stale);
    let report = save.as_ref().ok();
    check(
        failures,
        &format!("w78c-a-save-from-the-unobserved-twin-{tag}-does-not-silently-overwrite-the-external-bytes"),
        (stale_now.text == "EXT2\n" && disk_text(&pc) == "EXT2\n") || save.is_err() || report.is_some_and(|r| r.overwrote_external),
        format!(
            "stale_text={:?} save={:?} overwrote_external={:?} disk={:?}",
            stale_now.text,
            save.as_ref().map(|r| relp(&r.path, &o.root)).map_err(|e| e.code),
            report.map(|r| r.overwrote_external),
            disk_text(&pc)
        ),
    );
}

fn between_chunks_fixture(prefix: &str) -> (Proj, DocHandle, DocHandle, PathBuf, PathBuf, PathBuf) {
    let o = open_project(&format!("w78d-between-chunks-{prefix}"), false, &[("d/f.txt", "F\n"), ("g.txt", "G\n")]);
    let doc = open_doc(&o, "d/f.txt", None);
    let g = open_doc(&o, "g.txt", None);
    let (d, e, x) = (o.root.join("d"), o.root.join("e"), o.root.join("x.txt"));
    let gone = o.base.join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    std::fs::rename(&d, &e).unwrap();
    std::fs::rename(e.join("f.txt"), &x).unwrap();
    std::fs::rename(o.root.join("g.txt"), gone.join("g.txt")).unwrap();
    let mut events = fillers(&o.root, prefix, 0, 254);
    events.push(removed(&o.root.join("g.txt")));
    events.push(renamed(&d, &e));
    events.push(renamed(&e.join("f.txt"), &x));
    queue(&o.app, o.p, &events);
    let before = seam::pending_len(&o.app, o.p);
    let _ = o.app.poll_events(Duration::from_millis(20));
    assert_eq!(before, 257);
    assert_eq!(seam::pending_len(&o.app, o.p), 1, "one event waits for chunk 2");
    assert!(seam78::batch_in_progress(&o.app, o.p));
    let mid = snap(&o.app, doc);
    assert_eq!((mid.path.clone(), mid.view), (e.join("f.txt"), ConflictView::Clean), "fixture: chunk 1 carried the document");
    let g_path = o.root.join("g.txt");
    (o, doc, g, e, x, g_path)
}

fn between_chunks(failures: &mut Vec<String>, action: &str) {
    let (o, doc, g, e, x, g_path) = between_chunks_fixture(action);
    let g_open = g;
    let mut call_detail = String::new();
    let g_closed = matches!(action, "close-g" | "close-project");
    match action {
        "close-g" => {
            o.app.close_document(o.p, g, DirtyPolicy::Discard).expect("close g between chunks");
            call_detail = "closed=g".to_string();
        }
        "follow" => {
            let f1 = o.app.follow_move(doc, &x).map_err(|e| e.code);
            let f2 = o.app.follow_move(g, &e.join("f.txt")).map_err(|e| e.code);
            call_detail = format!("follow_f={f1:?} follow_g={f2:?}");
            assert_eq!((f1, f2), (Err(ErrorCode::Conflict), Err(ErrorCode::Conflict)), "follow between chunks is refused while the removal is not yet applied");
        }
        "trust" => {
            let before = matches!(o.app.trust_state(&o.root), sapp::TrustState::Trusted { .. });
            o.app.trust(&o.root, false).expect("trust between chunks");
            o.app.revoke_trust(&o.root).expect("revoke between chunks");
            o.app.trust(&o.root, false).expect("trust again between chunks");
            let after = matches!(o.app.trust_state(&o.root), sapp::TrustState::Trusted { .. });
            call_detail = format!("trusted_before={before} trusted_after={after}");
            assert!(after);
        }
        "dismiss" => {
            let d = o.app.dismiss_move_candidates(g).map_err(|e| e.code);
            call_detail = format!("dismiss_g={d:?}");
        }
        _ => panic!("{action}"),
    }
    let (out, polls) = poll_queued(&o.app, o.p);
    let echo = drain(&o.app, 900);
    let s = snap(&o.app, doc);
    let name = match action {
        "close-g" => "w78d-a-close-landing-between-the-chunks-changes-nothing-chunk-2-still-carries-the-chain-document",
        "follow" => "w78d-follow-move-between-the-chunks-is-refused-for-documents-the-batch-has-not-applied-yet",
        "trust" => "w78d-a-trust-grant-and-revoke-between-the-chunks-change-nothing-the-batch-touches",
        "dismiss" => "w78d-dismiss-between-the-chunks-is-refused-while-the-removal-is-not-yet-applied",
        _ => unreachable!(),
    };
    let g_ok = if g_closed {
        o.app.document(g_open).is_err()
    } else {
        let sg = snap(&o.app, g_open);
        sg.view == ConflictView::DeletedOnDisk && !g_path.exists()
    };
    check(
        failures,
        name,
            call_detail.contains("dismiss_g=Err(Conflict)") == (action == "dismiss")
            && polls == 1
            && s.path == x
            && s.view == ConflictView::Clean
            && s.text == "F\n"
            && offers_in(&out, doc) + offers_in(&echo, doc) == 0
            && !views_in(&out, doc).contains(&ConflictView::DeletedOnDisk)
            && g_ok
            && !seam78::batch_in_progress(&o.app, o.p),
        format!(
            "{call_detail} | polls={polls} path={} view={:?} text={:?} g_view={:?} rescans={} events=[{}][{}]",
            relp(&s.path, &o.root),
            s.view,
            s.text,
            if g_closed { None } else { Some(snap(&o.app, g_open).view) },
            rescans_in(&out),
            short(&out, doc),
            short(&echo, doc)
        ),
    );
}

fn between_chunks_group(failures: &mut Vec<String>) {
    between_chunks(failures, "close-g");
    between_chunks(failures, "follow");
    between_chunks(failures, "trust");
    between_chunks(failures, "dismiss");
    rename_onto_open_document(failures, "chunked");
}

fn deleted_again(failures: &mut Vec<String>) {
    {
        let o = open_project("w78e-same-bytes-return", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let pa = o.root.join("a.txt");
        let a = open_doc(&o, "a.txt", Some("USER\n"));
        let _b = open_doc(&o, "b.txt", None);
        std::fs::remove_file(&pa).unwrap();
        let _first = drain(&o.app, 900);
        o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep mine");
        let kept = snap(&o.app, a);
        std::fs::write(&pa, "OLD\n").unwrap();
        let back = inject(&o.app, o.p, &[modified(&pa)]);
        let returned = snap(&o.app, a);
        std::fs::remove_file(&pa).unwrap();
        let again = inject(&o.app, o.p, &[removed(&pa)]);
        let second = snap(&o.app, a);
        let save = save_code(&o.app, a);
        let save_after_keep = {
            o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep mine again");
            save_code(&o.app, a)
        };
        check(
            failures,
            "w78e-a-genuine-second-deletion-after-the-file-came-back-with-the-same-bytes-raises-again",
            kept.view == ConflictView::Clean
                && kept.fs.deleted
                && kept.fs.consented
                && returned.fs.deleted == false
                && returned.view == ConflictView::Clean
                && returned.text == "USER\n"
                && views_in(&back, a) == vec![ConflictView::Clean]
                && second.view == ConflictView::DeletedOnDisk
                && second.fs.deleted
                && second.fs.conflict
                && !second.fs.consented
                && views_in(&again, a) == vec![ConflictView::DeletedOnDisk]
                && offers_in(&again, a) == 1
                && save == Err(ErrorCode::Conflict)
                && save_after_keep == Ok(pa.clone())
                && disk_text(&pa) == "USER\n",
            format!(
                "kept view={:?} deleted={} consented={} | returned view={:?} deleted={} text={:?} events={} | second view={:?} deleted={} conflict={} consented={} events={} | save={:?} save_after_keep={:?} disk={:?}",
                kept.view,
                kept.fs.deleted,
                kept.fs.consented,
                returned.view,
                returned.fs.deleted,
                returned.text,
                short(&back, a),
                second.view,
                second.fs.deleted,
                second.fs.conflict,
                second.fs.consented,
                short(&again, a),
                save,
                save_after_keep,
                disk_text(&pa)
            ),
        );
    }
    {
        let o = open_project("w78e-save-then-delete", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let pa = o.root.join("a.txt");
        let a = open_doc(&o, "a.txt", Some("USER\n"));
        let _b = open_doc(&o, "b.txt", None);
        std::fs::remove_file(&pa).unwrap();
        let _first = drain(&o.app, 900);
        o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep mine");
        let saved = o.app.save_document(a).expect("consented save");
        let after_save = snap(&o.app, a);
        let echo = drain(&o.app, 700);
        std::fs::remove_file(&pa).unwrap();
        let again = inject(&o.app, o.p, &[removed(&pa)]);
        let second = snap(&o.app, a);
        let save = save_code(&o.app, a);
        check(
            failures,
            "w78e-a-genuine-second-deletion-after-the-consented-save-recreated-the-file-raises-again",
            saved.path == pa
                && after_save.fs.deleted == false
                && after_save.fs.consented == false
                && after_save.view == ConflictView::Clean
                && second.view == ConflictView::DeletedOnDisk
                && second.fs.deleted
                && !second.fs.consented
                && !second.fs.conflict
                && views_in(&again, a) == vec![ConflictView::DeletedOnDisk]
                && views_in(&echo, a).is_empty()
                && save == Err(ErrorCode::Conflict),
            format!(
                "after_save view={:?} deleted={} consented={} | second view={:?} deleted={} conflict={} consented={} events={} | save={:?}",
                after_save.view,
                after_save.fs.deleted,
                after_save.fs.consented,
                second.view,
                second.fs.deleted,
                second.fs.conflict,
                second.fs.consented,
                short(&again, a),
                save
            ),
        );
    }
    {
        let o = open_project("w78e-other-bytes-return", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let pa = o.root.join("a.txt");
        let a = open_doc(&o, "a.txt", Some("USER\n"));
        let _b = open_doc(&o, "b.txt", None);
        std::fs::remove_file(&pa).unwrap();
        let _first = drain(&o.app, 900);
        o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep mine");
        let kept = snap(&o.app, a);
        std::fs::write(&pa, "EXT\n").unwrap();
        let back = inject(&o.app, o.p, &[modified(&pa)]);
        let returned = snap(&o.app, a);
        std::fs::remove_file(&pa).unwrap();
        let again = inject(&o.app, o.p, &[removed(&pa)]);
        let second = snap(&o.app, a);
        let save = save_code(&o.app, a);
        check(
            failures,
            "w78e-a-file-that-comes-back-with-other-bytes-revokes-a-recorded-keepmine-and-a-second-deletion-raises-again",
            kept.view == ConflictView::Clean
                && returned.view == ConflictView::ChangedOnDisk
                && returned.fs.deleted == false
                && !returned.fs.consented
                && returned.fs.conflict
                && views_in(&back, a) == vec![ConflictView::ChangedOnDisk]
                && second.view == ConflictView::DeletedOnDisk
                && second.fs.deleted
                && !second.fs.consented
                && save == Err(ErrorCode::Conflict),
            format!(
                "kept view={:?} | returned view={:?} deleted={} consented={} conflict={} events={} | second view={:?} deleted={} events={} | save={:?}",
                kept.view,
                returned.view,
                returned.fs.deleted,
                returned.fs.consented,
                returned.fs.conflict,
                short(&back, a),
                second.view,
                second.fs.deleted,
                short(&again, a),
                save
            ),
        );
    }
    {
        let o = open_project("w78e-clean-return", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let pa = o.root.join("a.txt");
        let a = open_doc(&o, "a.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        std::fs::remove_file(&pa).unwrap();
        let first = drain(&o.app, 900);
        let deleted = snap(&o.app, a);
        let save_before = save_code(&o.app, a);
        o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep mine");
        let kept = snap(&o.app, a);
        std::fs::write(&pa, "EXT\n").unwrap();
        let back = inject(&o.app, o.p, &[modified(&pa)]);
        let returned = snap(&o.app, a);
        let echo = drain(&o.app, 700);
        std::fs::remove_file(&pa).unwrap();
        let again = inject(&o.app, o.p, &[removed(&pa)]);
        let second = snap(&o.app, a);
        let save = save_code(&o.app, a);
        check(
            failures,
            "w78e-a-clean-document-that-reloaded-the-returned-file-needs-a-new-consent-for-the-second-deletion",
            deleted.view == ConflictView::DeletedOnDisk
                && save_before == Err(ErrorCode::Conflict)
                && kept.view == ConflictView::Clean
                && kept.fs.consented
                && returned.view == ConflictView::Clean
                && returned.text == "EXT\n"
                && returned.fs.deleted == false
                && reloads_in(&back, a) == 1
                && second.view == ConflictView::DeletedOnDisk
                && second.fs.deleted
                && !second.fs.consented
                && views_in(&again, a) == vec![ConflictView::DeletedOnDisk]
                && save == Err(ErrorCode::Conflict),
            format!(
                "deleted view={:?} save_before={:?} | kept view={:?} consented={} | returned view={:?} text={:?} deleted={} events={} | second view={:?} deleted={} consented={} events={} | save={:?} echo={}",
                deleted.view,
                save_before,
                kept.view,
                kept.fs.consented,
                returned.view,
                returned.text,
                returned.fs.deleted,
                short(&back, a),
                second.view,
                second.fs.deleted,
                second.fs.consented,
                short(&again, a),
                save,
                short(&echo, a)
            ),
        );
    }
    for answer in ["keepmine", "dismiss"] {
        let o = open_project(&format!("w78e-answered-{answer}"), false, &[("sub/a.txt", "OLD\n"), ("sub/copy.txt", "OLD\n"), ("b.txt", "B\n")]);
        let pa = o.root.join("sub/a.txt");
        let a = open_doc(&o, "sub/a.txt", if answer == "keepmine" { Some("USER\n") } else { None });
        let _b = open_doc(&o, "b.txt", None);
        std::fs::remove_file(&pa).unwrap();
        let first = drain(&o.app, 900);
        let offered = snap(&o.app, a);
        let prompt_after_first = seam78::move_prompt_state(&o.app, a);
        if answer == "keepmine" {
            o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep mine");
        } else {
            o.app.dismiss_move_candidates(a).expect("dismiss");
        }
        let answered = snap(&o.app, a);
        let prompt_answered = seam78::move_prompt_state(&o.app, a);
        let (sub, sub2) = (o.root.join("sub"), o.root.join("sub2"));
        std::fs::rename(&sub, &sub2).unwrap();
        let out = inject(&o.app, o.p, &[renamed(&sub, &sub2)]);
        let after = snap(&o.app, a);
        let prompt_after = seam78::move_prompt_state(&o.app, a);
        let reconcile = o.app.reconcile_moves().expect("reconcile");
        let echo = drain(&o.app, 600);
        let save = save_code(&o.app, a);
        check(
            failures,
            &format!("w78e-an-answered-removal-{answer}-is-not-offered-again-by-an-ancestor-folder-rename"),
            offered.view == ConflictView::DeletedOnDisk
                && last_candidates(&first, a) == vec!["copy.txt".to_string()]
                && offers_in(&first, a) == 1
                && rescans_in(&first) == 1
                && answered.view == if answer == "keepmine" { ConflictView::Clean } else { ConflictView::DeletedOnDisk }
                && after.path == sub2.join("a.txt")
                && after.view == answered.view
                && offers_in(&out, a) == 0
                && views_in(&out, a).iter().all(|v| *v == answered.view)
                && reconcile == 0
                && offers_in(&echo, a) == 0
                && (answer != "keepmine" || save == Ok(sub2.join("a.txt"))),
            format!(
                "first view={:?} candidates={:?} prompt={prompt_after_first:?} | answered view={:?} prompt={prompt_answered:?} | after_folder_rename path={} view={:?} prompt={:?} events={} | reconcile={} echo={} save={:?}",
                offered.view,
                last_candidates(&first, a),
                answered.view,
                relp(&after.path, &o.root),
                after.view,
                prompt_after,
                short(&out, a),
                reconcile,
                short(&echo, a),
                save.map(|p| relp(&p, &o.root))
            ),
        );
    }
}

fn false_positives(failures: &mut Vec<String>) {
    let follow_names: Vec<(&str, bool)> = vec![
        ("f.txt.bak2", true),
        ("f.txt.bak.txt", true),
        ("f.txt-old.txt", true),
        ("f.txt-copy.txt", true),
        ("f.txt.final.txt", true),
        ("f.txt_v2.txt", true),
        ("f.txt~2", true),
        ("f.txt-2024.txt", true),
        ("f.txt.jb_old", true),
        ("f.txt_jb_tmp", true),
        ("f.jb_old.txt", true),
        ("Important!f.txt", true),
        ("f.txt!x", true),
        ("jb_old/f.txt", true),
        (".jb_oldx/f.txt", true),
        ("x.jb_old/f.txt", true),
        ("JB_OLD/f.txt", true),
        ("___jb_old__/f.txt", true),
        ("___jb_old____/f.txt", true),
        ("jb_old___/f.txt", true),
        (".jb_old.bak/f.txt", true),
        ("backups/!g.txt~/f.txt", true),
        ("f.txt~", false),
        ("f.txt___jb_old___", false),
        ("f.txt___jb_tmp___", false),
        (".jb_old/f.txt", false),
        ("___jb_tmp___/f.txt", false),
        (".cache/backups/!root!proj!f.txt~", false),
        ("!f.txt.~3~", false),
    ];
    let mut wrong = Vec::new();
    for (index, (dest, should_follow)) in follow_names.iter().enumerate() {
        let o = open_project(&format!("w78f-name-{index}"), false, &[("f.txt", "V1\n"), ("b.txt", "B\n")]);
        let f = o.root.join("f.txt");
        let doc = open_doc(&o, "f.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        let moved = o.root.join(dest);
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::rename(&f, &moved).unwrap();
        let out = inject(&o.app, o.p, &[renamed(&f, &moved)]);
        let s = snap(&o.app, doc);
        let followed = s.path == moved && s.view == ConflictView::Clean && s.text == "V1\n";
        if followed != *should_follow {
            wrong.push(format!("{dest}: followed={followed} path={} view={:?}", relp(&s.path, &o.root), s.view));
        }
        if !*should_follow && followed {
            wrong.push(format!("{dest}: a backup shape followed"));
        }
        let _ = out;
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }
    check(
        failures,
        "w78f-realistic-user-names-follow-their-rename-and-editor-backup-shapes-are-held",
        wrong.is_empty(),
        format!("checked={} wrong={wrong:?}", follow_names.len()),
    );
    let mut candidate_bad = Vec::new();
    for (index, name) in ["moved.bak2", "moved-old.txt", "moved.final.txt", "jb_old/moved.txt", "!g.txt~"].iter().enumerate() {
        let name = *name;
        let o = open_project(&format!("w78f-candidate-{index}"), false, &[("f.txt", "V1\n"), ("b.txt", "B\n")]);
        let f = o.root.join("f.txt");
        let doc = open_doc(&o, "f.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        let candidate = write(&o.root, name, "V1\n");
        std::fs::remove_file(&f).unwrap();
        let out = drain(&o.app, 900);
        let candidates = last_candidates(&out, doc);
        let follow = o.app.follow_move(doc, &candidate).map_err(|e| e.code);
        let s = snap(&o.app, doc);
        let listed = candidates.contains(&candidate.file_name().unwrap().to_string_lossy().to_string());
        if !listed || follow != Ok(()) || s.path != candidate {
            candidate_bad.push(format!("{name}: candidates={candidates:?} follow={follow:?} path={}", relp(&s.path, &o.root)));
        }
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }
    check(
        failures,
        "w78f-realistic-copy-names-are-move-candidates-and-follow",
        candidate_bad.is_empty(),
        format!("bad={candidate_bad:?}"),
    );
}

fn shared_deletion(failures: &mut Vec<String>) {
    let o = open_project("w78e-shared-keepmine", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
    let pa = o.root.join("a.txt");
    let _b = open_doc(&o, "b.txt", None);
    let (fake, source, sink) = shared_pair(7890, "OLD\n");
    let a = o.app.open_document_shared(o.p, &pa, &OpenOpts::default(), source, sink).expect("open shared");
    type_end(&fake, "X");
    std::fs::remove_file(&pa).unwrap();
    let first = inject(&o.app, o.p, &[removed(&pa)]);
    let deleted = snap(&o.app, a);
    o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep mine");
    let kept = snap(&o.app, a);
    type_end(&fake, "Y");
    let again = inject(&o.app, o.p, &[removed(&pa), modified(&pa)]);
    let _ = o.app.reconcile_moves().expect("reconcile");
    let after = snap(&o.app, a);
    let saved = save_code(&o.app, a);
    let final_state = snap(&o.app, a);
    check(
        failures,
        "w78e-a-recorded-keepmine-on-a-deleted-shared-document-survives-more-keystrokes-a-duplicate-removal-a-modified-event-and-a-reconcile",
        deleted.view == ConflictView::DeletedOnDisk
            && deleted.text == "OLD\nX"
            && kept.view == ConflictView::Clean
            && after.view == ConflictView::Clean
            && after.text == "OLD\nXY"
            && after.fs.consented
            && after.fs.deleted
            && views_in(&again, a).iter().all(|v| *v == ConflictView::Clean)
            && offers_in(&again, a) == 0
            && saved == Ok(pa.clone())
            && disk_text(&pa) == "OLD\nXY"
            && final_state.view == ConflictView::Clean
            && !final_state.fs.deleted,
        format!(
            "deleted view={:?} text={:?} | kept view={:?} | after view={:?} text={:?} consented={} deleted={} events={} | save={:?} disk={:?} final view={:?}",
            deleted.view,
            deleted.text,
            kept.view,
            after.view,
            after.text,
            after.fs.consented,
            after.fs.deleted,
            short(&again, a),
            saved,
            disk_text(&pa),
            final_state.view
        ),
    );
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let o = only.as_deref().unwrap_or("w78");
    let all = o == "w78" || o == "w78all";
    if all || o.contains("w78a") {
        under_lock_drain(failures);
    }
    if all || o.contains("w78b") {
        docless_renames(failures);
    }
    if all || o.contains("w78c") {
        rename_onto_open_document(failures, "inject");
        rename_onto_open_document(failures, "real");
    }
    if all || o.contains("w78d") {
        between_chunks_group(failures);
    }
    if all || o.contains("w78e") {
        deleted_again(failures);
        shared_deletion(failures);
    }
    if all || o.contains("w78f") {
        false_positives(failures);
    }
}
