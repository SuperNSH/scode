#![allow(dead_code)]
//! W86 — final confirmation audit of scode-app after W85: chronological batches over a
//! kernel/debouncer model with a content-truth oracle (nested folder renames in arrival order,
//! same-path contest sets, swaps/rotations before later renames, ancestor continuation through
//! several carries; one chunk and every two- and three-chunk split through the real poll path),
//! the detached loser through everything the UI does next (Save As, close, SaveAll, reopen,
//! trust change / LSP restart, session), and the W71–W85 surface end to end with the real
//! watcher.
use super::*;
use scode_workspace::FsEventKind;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// helpers (the W82 / W84 shapes)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Snap {
    path: PathBuf,
    view: ConflictView,
    dirty: bool,
    text: String,
    prompt: String,
    deleted: bool,
    consented: bool,
    detached: Option<PathBuf>,
}

fn snap(app: &App, doc: DocHandle) -> Snap {
    let info = app.document(doc).expect("info");
    let fs = seam::file_state(app, doc).expect("file state");
    Snap {
        path: info.path.clone(),
        view: info.conflict,
        dirty: info.dirty,
        text: app.document_text(doc).unwrap_or_default(),
        prompt: seam::move_prompt(app, doc).unwrap_or_default(),
        deleted: fs.deleted,
        consented: fs.consented,
        detached: info.detached_origin.clone(),
    }
}

fn relp(p: &Path, root: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

fn show(s: &Snap, root: &Path) -> String {
    format!(
        "path={} view={:?} text={:?} dirty={} deleted={} consented={} prompt={:?}{}",
        relp(&s.path, root),
        s.view,
        s.text,
        s.dirty,
        s.deleted,
        s.consented,
        s.prompt,
        s.detached
            .as_ref()
            .map(|o| format!(" detached_from={}", relp(o, root)))
            .unwrap_or_default()
    )
}

fn detached_from(s: &Snap, origin: &Path) -> bool {
    s.detached.as_deref() == Some(origin)
        && s.path.as_os_str().is_empty()
        && !s.deleted
        && s.dirty
        && s.view == ConflictView::Clean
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

fn offers_in(out: &[AppEvent], doc: DocHandle) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::MoveCandidates { doc: d, .. } if *d == doc))
        .count()
}

fn closed_in(out: &[AppEvent], doc: DocHandle) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::DocumentClosed { doc: d, .. } if *d == doc))
        .count()
}

fn detached_in(out: &[AppEvent], doc: DocHandle) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::DocumentDetached { doc: d, .. } if *d == doc))
        .count()
}

fn conflicts_in(out: &[AppEvent], doc: DocHandle) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::Conflict { doc: d, .. } if *d == doc))
        .count()
}

fn rescans_in(out: &[AppEvent]) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::RescanNeeded { .. }))
        .count()
}

fn text_of(e: &AppEvent) -> String {
    let full = format!("{e:?}");
    full.chars().take(140).collect()
}

/// The events that are not the chunked runs' filler `FileChanged`s, as text.
fn texts_of(out: &[AppEvent]) -> String {
    out.iter()
        .filter(|e| {
            !matches!(e, AppEvent::FileChanged { path, .. }
                if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("w86-fill")))
        })
        .take(16)
        .map(text_of)
        .collect::<Vec<_>>()
        .join(" | ")
}

fn disk_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

struct Proj {
    root: PathBuf,
    base: PathBuf,
    app: Arc<App>,
    p: ProjectHandle,
}

fn open_project(label: &str, files: &[(&str, &str)]) -> Proj {
    let fx = fixture(label);
    for (rel, text) in files {
        write(&fx.root, rel, text);
    }
    let app = Arc::new(new_app(&fx.storage));
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open project");
    super::w66::wait_watcher_installed(&app, p);
    let _ = drain(&app, 250);
    Proj {
        root: fx.root.clone(),
        base: fx.base.clone(),
        app,
        p,
    }
}

fn open_doc(o: &Proj, rel: &str, edit: Option<&str>) -> DocHandle {
    let path = o.root.join(rel);
    let doc = o.app.open_document(o.p, &path).expect("open doc");
    if let Some(text) = edit {
        o.app.document_edited(doc, text).unwrap();
    }
    doc
}

fn close(o: &Proj) {
    let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
}

type Placement = (String, bool, ConflictView, String);

type Landing = BTreeMap<String, Placement>;

fn landing_of(o: &Proj, docs: &[(&str, DocHandle)]) -> Landing {
    docs.iter()
        .map(|(rel, doc)| {
            let s = snap(&o.app, *doc);
            (
                rel.to_string(),
                (relp(&s.path, &o.root), s.deleted, s.view, s.text),
            )
        })
        .collect()
}

fn landing_text(l: &Landing) -> String {
    l.iter()
        .map(|(rel, (path, deleted, view, text))| {
            format!(
                "{rel} => {path}{} {view:?} {text:?}",
                if *deleted { " [deleted]" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The W79 invariants on a set of documents: one live document per path, a clean document
/// shows the bytes at its path, a missing file is surfaced, every document still open.
fn violations(o: &Proj, docs: &[DocHandle]) -> Vec<String> {
    let mut bad = Vec::new();
    let shared = seam84::live_shared_paths(&o.app, o.p);
    if !shared.is_empty() {
        bad.push(format!(
            "shared={:?}",
            shared.iter().map(|p| relp(p, &o.root)).collect::<Vec<_>>()
        ));
    }
    for doc in docs {
        let s = snap(&o.app, *doc);
        if !seam79::doc_exists(&o.app, *doc) {
            bad.push(format!("document {} closed", doc.as_u64()));
        } else if s.detached.is_some() {
            bad.push(format!("document detached: {}", show(&s, &o.root)));
        } else if s.path.exists() {
            if !s.dirty && s.view == ConflictView::Clean && s.text != disk_text(&s.path) {
                bad.push(format!(
                    "clean document differs from its file: {}",
                    show(&s, &o.root)
                ));
            }
        } else if s.view != ConflictView::DeletedOnDisk {
            bad.push(format!("missing file not surfaced: {}", show(&s, &o.root)));
        }
    }
    bad
}

fn docs_report_of(o: &Proj, docs: &[DocHandle]) -> String {
    docs.iter()
        .map(|d| show(&snap(&o.app, *d), &o.root))
        .collect::<Vec<_>>()
        .join(" | ")
}

fn events_text(root: &Path, events: &[Ev]) -> String {
    events
        .iter()
        .map(|(kind, to, from)| {
            format!(
                "{kind:?}:{}<-{}",
                relp(to, root),
                from.as_ref().map(|p| relp(p, root)).unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn endpoints(event: &Ev) -> [PathBuf; 2] {
    [event.1.clone(), event.2.clone().unwrap_or_default()]
}

/// The contest groups of a batch (renames sharing an endpoint), as the batch computes them.
fn contest_groups(events: &[Ev]) -> Vec<Vec<usize>> {
    let mut groups: Vec<usize> = (0..events.len()).collect();
    for i in 0..events.len() {
        for j in i + 1..events.len() {
            if events[i].0 == FsEventKind::Renamed
                && events[j].0 == FsEventKind::Renamed
                && endpoints(&events[i])
                    .iter()
                    .any(|p| endpoints(&events[j]).contains(p))
            {
                let (gi, gj) = (groups[i], groups[j]);
                for g in groups.iter_mut() {
                    if *g == gj {
                        *g = gi;
                    }
                }
            }
        }
    }
    let mut out: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, g) in groups.iter().enumerate() {
        out.entry(*g).or_default().push(i);
    }
    out.into_values().filter(|m| m.len() > 1).collect()
}

/// A poll chunk boundary after `lead` events cuts a contest group in two.
fn cuts_a_group(groups: &[Vec<usize>], cuts: &[usize]) -> bool {
    groups.iter().any(|members| {
        let in_chunk = |i: usize| cuts.iter().filter(|c| **c <= i).count();
        let first = in_chunk(members[0]);
        members.iter().any(|i| in_chunk(*i) != first)
    })
}

// ---------------------------------------------------------------------------
// the kernel + debouncer model and the content-truth oracle
// ---------------------------------------------------------------------------

/// One thing on disk that keeps its identity through renames: a file's content or a folder.
#[derive(Clone, Debug)]
struct Inode {
    name: String,
    dir: bool,
    real: String,
    text: String,
    pending: Vec<(String, String, u64)>,
}

/// A project tree plus the queue rules of `notify-debouncer-full` 0.8.0-rc.3 (`push_rename_event`):
/// a rename of a path whose queue still holds a rename event replaces that event (one event per
/// inode, original path -> final path, first-move time); a folder rename carries the files inside
/// without events of their own, and their queued rename events keep the stale destination. Every
/// delivery the probe injects is compared with a real watcher's (`w86g`).
struct Disk {
    root: PathBuf,
    inodes: Vec<Inode>,
    clock: u64,
}

impl Disk {
    fn new(root: &Path, files: &[(&str, &str)], dirs: &[&str]) -> Self {
        for (rel, text) in files {
            write(root, rel, text);
        }
        for dir in dirs {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let mut disk = Self {
            root: root.to_path_buf(),
            inodes: Vec::new(),
            clock: 0,
        };
        disk.attach(files, dirs);
        disk
    }

    fn attach(&mut self, files: &[(&str, &str)], dirs: &[&str]) {
        let mut inodes: Vec<Inode> = files
            .iter()
            .map(|(rel, text)| Inode {
                name: rel.to_string(),
                dir: false,
                real: rel.to_string(),
                text: text.to_string(),
                pending: Vec::new(),
            })
            .collect();
        for dir in dirs {
            inodes.push(Inode {
                name: dir.to_string(),
                dir: true,
                real: dir.to_string(),
                text: String::new(),
                pending: Vec::new(),
            });
        }
        let mut ancestors: Vec<String> = Vec::new();
        for (rel, _) in files {
            let mut rest = *rel;
            while let Some((parent, _)) = rest.rsplit_once('/') {
                if !ancestors.iter().any(|a| a == parent) && !inodes.iter().any(|ino| ino.real == parent) {
                    ancestors.push(parent.to_string());
                }
                rest = parent;
            }
        }
        ancestors.sort_by_key(|a| a.matches('/').count());
        for dir in ancestors {
            inodes.push(Inode {
                name: dir.clone(),
                dir: true,
                real: dir,
                text: String::new(),
                pending: Vec::new(),
            });
        }
        self.inodes = inodes;
        self.clock = 0;
    }

    fn at(&self, real: &str) -> Option<usize> {
        self.inodes.iter().position(|ino| ino.real == real)
    }

    fn index(&self, name: &str) -> usize {
        self.inodes.iter().position(|ino| ino.name == name).expect("inode")
    }

    fn occupied(&self, path: &str) -> bool {
        self.inodes
            .iter()
            .any(|ino| ino.real == path || ino.real.starts_with(&format!("{path}/")))
    }

    fn where_is(&self, name: &str) -> String {
        self.inodes[self.index(name)].real.clone()
    }

    fn mv(&mut self, from: &str, to: &str) {
        let i = self.at(from).unwrap_or_else(|| panic!("mv: nothing at {from}"));
        assert!(!self.occupied(to), "mv onto {to}: occupied");
        self.clock += 1;
        let now = self.clock;
        std::fs::create_dir_all(self.root.join(to).parent().unwrap()).unwrap();
        std::fs::rename(self.root.join(from), self.root.join(to)).unwrap();
        if self.inodes[i].dir {
            for j in 0..self.inodes.len() {
                if j != i && self.inodes[j].real.starts_with(&format!("{from}/")) {
                    self.inodes[j].real = format!("{to}/{}", &self.inodes[j].real[from.len() + 1..]);
                }
            }
        }
        let ino = &mut self.inodes[i];
        ino.real = to.to_string();
        match ino.pending.last_mut() {
            Some(last) if last.1 == from => last.1 = to.to_string(),
            _ => ino.pending.push((from.to_string(), to.to_string(), now)),
        }
    }

    fn swap(&mut self, a: &str, b: &str, tmp: &str) {
        self.mv(a, tmp);
        self.mv(b, a);
        self.mv(tmp, b);
    }

    fn rotate(&mut self, a: &str, b: &str, c: &str, tmp: &str) {
        self.mv(a, tmp);
        self.mv(c, a);
        self.mv(b, c);
        self.mv(tmp, b);
    }

    /// The batch the debouncer emits for the window: every queued rename, by first-move time.
    fn events(&self) -> Vec<Ev> {
        let mut all: Vec<(u64, String, String)> = Vec::new();
        for ino in &self.inodes {
            for (from, to, at) in &ino.pending {
                all.push((*at, from.clone(), to.clone()));
            }
        }
        all.sort();
        all.iter()
            .map(|(_, from, to)| renamed(&self.root.join(from), &self.root.join(to)))
            .collect()
    }

    fn truth(&self) -> BTreeMap<String, String> {
        self.inodes
            .iter()
            .filter(|ino| !ino.dir)
            .map(|ino| (ino.name.clone(), ino.real.clone()))
            .collect()
    }
}

/// A batch as the watcher delivers it, with where the kernel put every file.
struct Batch {
    events: Vec<Ev>,
    truth: BTreeMap<String, String>,
}

impl Batch {
    fn of(disk: &Disk) -> Self {
        Batch {
            events: disk.events(),
            truth: disk.truth(),
        }
    }
}

struct Opened {
    rel: String,
    doc: DocHandle,
    text: String,
    dirty: bool,
}

fn open_all(o: &Proj, disk: &Disk, open: &[&str], dirty: &[&str]) -> Vec<Opened> {
    let mut docs = Vec::new();
    for rel in open {
        let index = disk.index(rel);
        let text = disk.inodes[index].text.clone();
        let is_dirty = dirty.contains(rel);
        let edit = is_dirty.then(|| format!("{text}USER\n"));
        let doc = open_doc(o, rel, edit.as_deref());
        docs.push(Opened {
            rel: rel.to_string(),
            doc,
            text: edit.unwrap_or(text),
            dirty: is_dirty,
        });
    }
    docs
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Between {
    shared: Vec<String>,
    deleted: Vec<String>,
    detached: Vec<String>,
    missing_unsurfaced: Vec<String>,
}

/// What the app shows while a batch is stored between two poll chunks.
fn between(o: &Proj, docs: &[Opened]) -> Between {
    let mut b = Between::default();
    b.shared = seam84::live_shared_paths(&o.app, o.p)
        .iter()
        .map(|p| relp(p, &o.root))
        .collect();
    for d in docs {
        let s = snap(&o.app, d.doc);
        if s.detached.is_some() {
            b.detached.push(d.rel.clone());
        } else if s.view == ConflictView::DeletedOnDisk {
            b.deleted.push(d.rel.clone());
        } else if !s.path.exists() && s.view == ConflictView::Clean {
            b.missing_unsurfaced.push(d.rel.clone());
        }
    }
    b
}

/// The batch stored over poll chunks through the real poll path: a boundary after each count
/// in `cuts` (ascending), every chunk padded to 256 events with filler `Created`s. Returns the
/// events and what the app showed after each call that left the batch stored.
fn run_chunks(o: &Proj, events: &[Ev], cuts: &[usize], docs: &[Opened], salt: usize) -> (Vec<AppEvent>, Vec<Between>) {
    let mut queued: Vec<Ev> = Vec::new();
    let mut at = 0usize;
    let mut n = 0usize;
    let mut bounds = cuts.to_vec();
    bounds.push(events.len());
    for (ci, cut) in bounds.iter().enumerate() {
        queued.extend(events[at..*cut].iter().cloned());
        at = *cut;
        while queued.len() < 256 * (ci + 1) {
            let path = write(&o.root, &format!("w86-fill-{salt}-{n:04}.txt"), "n\n");
            queued.push(created(&path));
            n += 1;
        }
    }
    queue(&o.app, o.p, &queued);
    let mut out = Vec::new();
    let mut seen = Vec::new();
    let mut polls = 0usize;
    while seam::pending_len(&o.app, o.p) > 0 {
        out.extend(o.app.poll_events(Duration::from_millis(20)));
        polls += 1;
        if seam::pending_len(&o.app, o.p) > 0 {
            seen.push(between(o, docs));
        }
    }
    assert_eq!(polls, bounds.len(), "one poll call per chunk");
    out.extend(drain(&o.app, 120));
    (out, seen)
}

struct Outcome {
    landing: Landing,
    bad: Vec<String>,
    truth_err: Vec<String>,
    offers: usize,
    conflicts: usize,
    detached: usize,
    rescans: usize,
    out: Vec<AppEvent>,
}

fn judge(o: &Proj, docs: &[Opened], batch: &Batch, out: Vec<AppEvent>) -> Outcome {
    let named: Vec<(&str, DocHandle)> = docs.iter().map(|d| (d.rel.as_str(), d.doc)).collect();
    let landing = landing_of(o, &named);
    let handles: Vec<DocHandle> = docs.iter().map(|d| d.doc).collect();
    let bad = violations(o, &handles);
    let mut truth_err = Vec::new();
    for d in docs {
        let s = snap(&o.app, d.doc);
        let want = batch.truth.get(&d.rel).cloned().unwrap_or_default();
        if s.path != o.root.join(&want)
            || s.deleted
            || s.view != ConflictView::Clean
            || s.text != d.text
            || s.dirty != d.dirty
            || s.detached.is_some()
        {
            truth_err.push(format!("{} not on {want}: {}", d.rel, show(&s, &o.root)));
        }
    }
    let offers: usize = handles.iter().map(|doc| offers_in(&out, *doc)).sum();
    let conflicts: usize = handles.iter().map(|doc| conflicts_in(&out, *doc)).sum();
    let detached: usize = handles.iter().map(|doc| detached_in(&out, *doc)).sum();
    Outcome {
        landing,
        bad,
        truth_err,
        offers,
        conflicts,
        detached,
        rescans: rescans_in(&out),
        out,
    }
}

fn run_one(o: &Proj, docs: &[Opened], batch: &Batch) -> Outcome {
    let out = inject(&o.app, o.p, &batch.events);
    judge(o, docs, batch, out)
}

fn run_cut(o: &Proj, docs: &[Opened], batch: &Batch, cuts: &[usize], salt: usize) -> (Outcome, Vec<Between>) {
    let (out, seen) = run_chunks(o, &batch.events, cuts, docs, salt);
    (judge(o, docs, batch, out), seen)
}

fn one_cuts(n: usize) -> Vec<Vec<usize>> {
    (1..n).map(|c| vec![c]).collect()
}

fn two_cuts(n: usize, sample: usize) -> Vec<Vec<usize>> {
    let mut all: Vec<Vec<usize>> = Vec::new();
    for i in 1..n {
        for j in i + 1..n {
            all.push(vec![i, j]);
        }
    }
    if all.len() > sample {
        let step = all.len() / sample;
        all = all.into_iter().step_by(step.max(1)).take(sample).collect();
    }
    all
}

fn summary(o: &Proj, batch: &Batch, run: &Outcome) -> String {
    format!(
        "events=[{}] landing={} truth_err={:?} bad={:?} offers={} conflicts={} detached={} rescans={} events_out=[{}]",
        events_text(&o.root, &batch.events),
        landing_text(&run.landing),
        run.truth_err,
        run.bad,
        run.offers,
        run.conflicts,
        run.detached,
        run.rescans,
        texts_of(&run.out)
    )
}

// ---------------------------------------------------------------------------
// (a) chronology: every shape in one chunk and over every chunking
// ---------------------------------------------------------------------------

struct Scenario {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    dirs: &'static [&'static str],
    open: &'static [&'static str],
    dirty: &'static [&'static str],
    ops: fn(&mut Disk),
}

fn all_open(files: &'static [(&'static str, &'static str)]) -> Vec<&'static str> {
    files.iter().map(|(rel, _)| *rel).collect()
}

fn run_scenario(failures: &mut Vec<String>, sc: &Scenario) {
    let probe = open_project(&format!("{}-events", sc.name), sc.files);
    let mut disk = Disk::attach_new(&probe.root, sc.files, sc.dirs);
    (sc.ops)(&mut disk);
    let groups = contest_groups(&disk.events());
    let n = disk.events().len();
    close(&probe);

    let o = open_project(&format!("{}-one", sc.name), sc.files);
    seam82::take_watcher(&o.app, o.p);
    let docs = open_all(&o, &Disk::attach_new(&o.root, sc.files, sc.dirs), sc.open, sc.dirty);
    let _ = drain(&o.app, 200);
    let mut disk = Disk::attach_new(&o.root, sc.files, sc.dirs);
    (sc.ops)(&mut disk);
    let batch = Batch::of(&disk);
    let one = run_one(&o, &docs, &batch);
    let one_landing = one.landing.clone();
    let one_detail = summary(&o, &batch, &one);
    check(
        failures,
        &format!("w86a-{}-lands-each-document-where-the-kernel-put-its-file-in-one-chunk", sc.name),
        one.truth_err.is_empty() && one.bad.is_empty() && one.offers == 0 && one.conflicts == 0 && one.detached == 0 && one.rescans == 0,
        one_detail.clone(),
    );
    close(&o);

    let mut cuts_all: Vec<(String, Vec<usize>)> = one_cuts(n).into_iter().map(|c| (format!("after-{}", c[0]), c)).collect();
    cuts_all.extend(two_cuts(n, 6).into_iter().map(|c| (format!("after-{}-{}", c[0], c[1]), c)));
    let mut cut_err = Vec::new();
    let mut cut_bad = Vec::new();
    let mut cut_signals = Vec::new();
    let mut between_bad = Vec::new();
    let mut differing = Vec::new();
    let mut cut_detail = Vec::new();
    let mut cut_groups = 0usize;
    for (tag, cuts) in &cuts_all {
        let o = open_project(&format!("{}-cut-{}", sc.name, tag), sc.files);
        seam82::take_watcher(&o.app, o.p);
        let docs = open_all(&o, &Disk::attach_new(&o.root, sc.files, sc.dirs), sc.open, sc.dirty);
        let _ = drain(&o.app, 200);
        let mut disk = Disk::attach_new(&o.root, sc.files, sc.dirs);
        (sc.ops)(&mut disk);
        let batch = Batch::of(&disk);
        let cuts_usize: Vec<usize> = cuts.clone();
        let (run, seen) = run_cut(&o, &docs, &batch, &cuts_usize, tag.len());
        let in_group = cuts_a_group(&groups, cuts);
        cut_groups += usize::from(in_group);
        if !run.truth_err.is_empty() {
            cut_err.push(format!("{tag}{}: {:?}", if in_group { " (cuts a contest group)" } else { "" }, run.truth_err));
        }
        if !run.bad.is_empty() {
            cut_bad.push(format!("{tag}: {:?}", run.bad));
        }
        if run.offers > 0 || run.conflicts > 0 || run.detached > 0 {
            cut_signals.push(format!("{tag}: offers={} conflicts={} detached={}", run.offers, run.conflicts, run.detached));
        }
        for (i, b) in seen.iter().enumerate() {
            if !b.shared.is_empty() || !b.detached.is_empty() {
                between_bad.push(format!("{tag} after chunk {}: shared={:?} detached={:?}", i + 1, b.shared, b.detached));
            }
            if !b.deleted.is_empty() {
                cut_detail.push(format!("{tag} after chunk {}: DeletedOnDisk={:?}", i + 1, b.deleted));
            }
        }
        if run.landing != one_landing {
            differing.push(format!("{tag}: {}", landing_text(&run.landing)));
        }
        cut_detail.push(format!("{tag}: {}", landing_text(&run.landing)));
        close(&o);
    }
    info(
        &format!("w86a-{}-landings", sc.name),
        format!(
            "events={n} contest_groups={groups:?} cuts={} cuts_inside_a_group={cut_groups} | one chunk: {one_detail} | chunked: {}",
            cuts_all.len(),
            cut_detail.join(" || ")
        ),
    );
    check(
        failures,
        &format!("w86a-{}-lands-the-same-over-every-two-and-three-chunk-split", sc.name),
        cut_err.is_empty() && differing.is_empty(),
        format!("events={n} contest_groups={groups:?} cuts={} cuts_inside_a_group={cut_groups} truth_err={cut_err:?} differing={differing:?} | one chunk: {one_detail}", cuts_all.len()),
    );
    check(
        failures,
        &format!("w86a-{}-keeps-the-invariants-and-offers-nothing-in-every-chunking", sc.name),
        cut_bad.is_empty() && cut_signals.is_empty() && between_bad.is_empty(),
        format!("events={n} cuts={} bad={cut_bad:?} signals={cut_signals:?} between_chunks={between_bad:?}", cuts_all.len()),
    );
}

impl Disk {
    fn attach_new(root: &Path, files: &[(&str, &str)], dirs: &[&str]) -> Self {
        let mut disk = Self {
            root: root.to_path_buf(),
            inodes: Vec::new(),
            clock: 0,
        };
        disk.attach(files, dirs);
        disk
    }
}

const NESTED3: [(&str, &str); 4] = [
    ("a/b/c/f.txt", "F\n"),
    ("a/b/g.txt", "G\n"),
    ("a/h.txt", "H\n"),
    ("a/m.txt", "M\n"),
];

fn ops_nested3_arrival(root: &mut Disk) {
    root.mv("a/b/c", "d");
    root.mv("a/b", "e");
    root.mv("a", "f");
}

fn ops_nested3_other_history(root: &mut Disk) {
    root.mv("a", "f");
    root.mv("f/b", "e");
    root.mv("e/c", "d");
}

const TWO_INNER: [(&str, &str); 3] = [("sub/i1/a.txt", "A\n"), ("sub/i2/b.txt", "B\n"), ("sub/c.txt", "C\n")];

fn ops_two_inner_out(root: &mut Disk) {
    root.mv("sub/i1", "x");
    root.mv("sub/i2", "y");
    root.mv("sub", "sub2");
}

const INNER_OUT: [(&str, &str); 2] = [("sub/inner/f.txt", "F\n"), ("sub/g.txt", "G\n")];

fn ops_inner_out_then_outer(root: &mut Disk) {
    root.mv("sub/inner", "x");
    root.mv("sub", "sub2");
}

fn ops_inner_out_outer_then_the_inner_moved_on(root: &mut Disk) {
    root.mv("sub/inner", "x");
    root.mv("sub", "sub2");
    root.mv("x", "z");
}

fn ops_outer_then_inner_out_of_the_new_name(root: &mut Disk) {
    root.mv("sub", "sub2");
    root.mv("sub2/inner", "x");
}

const CARRIES: [(&str, &str); 3] = [("f.txt", "F\n"), ("sub/g.txt", "G\n"), ("other/k.txt", "K\n")];

fn ops_three_carries(root: &mut Disk) {
    root.mv("f.txt", "sub/h.txt");
    root.mv("sub", "other/inner");
    root.mv("other", "sub2");
}

fn ops_carry_then_the_file_renamed_in_its_new_folder(root: &mut Disk) {
    root.mv("f.txt", "sub/h.txt");
    root.mv("sub", "lib");
    root.mv("lib/h.txt", "x");
}

const INTO_THEN_SWAP: [(&str, &str); 3] = [("f.txt", "F\n"), ("sub/g.txt", "G\n"), ("other/k.txt", "K\n")];

fn ops_file_into_a_folder_then_the_folder_swapped(root: &mut Disk) {
    root.mv("f.txt", "sub/h.txt");
    root.swap("sub", "other", "T");
}

const AB: [(&str, &str); 2] = [("a.txt", "A\n"), ("b.txt", "B\n")];

fn ops_swap_then_a_file_moved_out(root: &mut Disk) {
    root.swap("a.txt", "b.txt", "t.txt");
    root.mv("b.txt", "c");
}

const ROT: [(&str, &str); 3] = [("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")];

fn ops_rotation(root: &mut Disk) {
    root.rotate("a.txt", "b.txt", "c.txt", "t.txt");
}

fn ops_rotation_then_a_file_moved_out(root: &mut Disk) {
    root.rotate("a.txt", "b.txt", "c.txt", "t.txt");
    root.mv("b.txt", "d");
}

const FLOW: [(&str, &str); 3] = [("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")];

fn ops_chain_flow_into_a_free_end(root: &mut Disk) {
    root.mv("c.txt", "d.txt");
    root.mv("b.txt", "c.txt");
    root.mv("a.txt", "b.txt");
}

const FOLDER_SWAP: [(&str, &str); 4] = [
    ("sub/f.txt", "F1\n"),
    ("sub/g.txt", "G1\n"),
    ("other/f.txt", "F2\n"),
    ("other/g.txt", "G2\n"),
];

fn ops_folder_swap_then_a_file_moved_out(root: &mut Disk) {
    root.swap("sub", "other", "T");
    root.mv("other/g.txt", "h.txt");
}

fn ops_folder_swap_with_an_inner_file_swap(root: &mut Disk) {
    root.swap("sub/f.txt", "sub/g.txt", "sub/t.txt");
    root.swap("sub", "other", "T");
}

fn ops_folder_swap_with_an_inner_file_swap_then_a_file_out(root: &mut Disk) {
    root.swap("sub/f.txt", "sub/g.txt", "sub/t.txt");
    root.swap("sub", "other", "T");
    root.mv("other/g.txt", "h.txt");
}

const FOLDER_ROT: [(&str, &str); 3] = [
    ("sub/f.txt", "F\n"),
    ("other/g.txt", "G\n"),
    ("third/h.txt", "H\n"),
];

fn ops_folder_rotation(root: &mut Disk) {
    root.rotate("sub", "other", "third", "T");
}

const MIXED: [(&str, &str); 5] = [
    ("a.txt", "A\n"),
    ("b.txt", "B\n"),
    ("sub/f.txt", "F\n"),
    ("sub/g.txt", "G\n"),
    ("other/k.txt", "K\n"),
];

fn ops_two_swaps_and_a_nested_folder_rename(root: &mut Disk) {
    root.swap("a.txt", "b.txt", "t.txt");
    root.mv("sub", "sub2");
    root.swap("sub2/f.txt", "sub2/g.txt", "sub2/t.txt");
}

fn ops_swap_folder_then_file_out_and_a_file_in(root: &mut Disk) {
    root.swap("sub", "other", "T");
    root.mv("other/g.txt", "h.txt");
    root.mv("a.txt", "sub/f3.txt");
}

const NESTED3_OPEN: [&str; 4] = ["a/b/c/f.txt", "a/b/g.txt", "a/h.txt", "a/m.txt"];
const TWO_INNER_OPEN: [&str; 3] = ["sub/i1/a.txt", "sub/i2/b.txt", "sub/c.txt"];
const INNER_OUT_OPEN: [&str; 2] = ["sub/inner/f.txt", "sub/g.txt"];
const CARRIES_OPEN: [&str; 3] = ["f.txt", "sub/g.txt", "other/k.txt"];
const INTO_THEN_SWAP_OPEN: [&str; 3] = ["f.txt", "sub/g.txt", "other/k.txt"];
const AB_OPEN: [&str; 2] = ["a.txt", "b.txt"];
const ROT_OPEN: [&str; 3] = ["a.txt", "b.txt", "c.txt"];
const FLOW_OPEN: [&str; 3] = ["a.txt", "b.txt", "c.txt"];
const FOLDER_SWAP_OPEN: [&str; 4] = ["sub/f.txt", "sub/g.txt", "other/f.txt", "other/g.txt"];
const FOLDER_ROT_OPEN: [&str; 3] = ["sub/f.txt", "other/g.txt", "third/h.txt"];
const MIXED_OPEN: [&str; 5] = ["a.txt", "b.txt", "sub/f.txt", "sub/g.txt", "other/k.txt"];

fn chronology(failures: &mut Vec<String>) {
    let scenarios = [
        Scenario {
            name: "nested-three-levels-in-arrival-order",
            files: &NESTED3,
            dirs: &[],
            open: &NESTED3_OPEN,
            dirty: &["a/b/c/f.txt"],
            ops: ops_nested3_arrival,
        },
        Scenario {
            name: "nested-three-levels-as-another-history",
            files: &NESTED3,
            dirs: &[],
            open: &NESTED3_OPEN,
            dirty: &[],
            ops: ops_nested3_other_history,
        },
        Scenario {
            name: "two-inner-folders-out-then-the-outer-folder-renamed",
            files: &TWO_INNER,
            dirs: &[],
            open: &TWO_INNER_OPEN,
            dirty: &["sub/i2/b.txt"],
            ops: ops_two_inner_out,
        },
        Scenario {
            name: "inner-folder-out-then-the-outer-folder-renamed",
            files: &INNER_OUT,
            dirs: &[],
            open: &INNER_OUT_OPEN,
            dirty: &[],
            ops: ops_inner_out_then_outer,
        },
        Scenario {
            name: "inner-folder-out-outer-folder-renamed-then-the-inner-folder-moved-on",
            files: &INNER_OUT,
            dirs: &[],
            open: &INNER_OUT_OPEN,
            dirty: &[],
            ops: ops_inner_out_outer_then_the_inner_moved_on,
        },
        Scenario {
            name: "outer-folder-renamed-then-its-inner-folder-moved-out",
            files: &INNER_OUT,
            dirs: &[],
            open: &INNER_OUT_OPEN,
            dirty: &[],
            ops: ops_outer_then_inner_out_of_the_new_name,
        },
        Scenario {
            name: "a-file-carried-three-times-into-a-folder-then-the-folder-renamed-twice",
            files: &CARRIES,
            dirs: &[],
            open: &CARRIES_OPEN,
            dirty: &["f.txt"],
            ops: ops_three_carries,
        },
        Scenario {
            name: "a-file-carried-into-a-folder-then-the-folder-renamed-then-the-file-itself",
            files: &CARRIES,
            dirs: &[],
            open: &CARRIES_OPEN,
            dirty: &[],
            ops: ops_carry_then_the_file_renamed_in_its_new_folder,
        },
        Scenario {
            name: "a-file-moved-into-a-folder-then-the-folder-swapped",
            files: &INTO_THEN_SWAP,
            dirs: &[],
            open: &INTO_THEN_SWAP_OPEN,
            dirty: &[],
            ops: ops_file_into_a_folder_then_the_folder_swapped,
        },
        Scenario {
            name: "a-file-swap-then-a-file-moved-out-of-it",
            files: &AB,
            dirs: &[],
            open: &AB_OPEN,
            dirty: &["a.txt"],
            ops: ops_swap_then_a_file_moved_out,
        },
        Scenario {
            name: "a-three-way-rotation-of-files",
            files: &ROT,
            dirs: &[],
            open: &ROT_OPEN,
            dirty: &["c.txt"],
            ops: ops_rotation,
        },
        Scenario {
            name: "a-three-way-rotation-then-a-file-moved-out-of-it",
            files: &ROT,
            dirs: &[],
            open: &ROT_OPEN,
            dirty: &[],
            ops: ops_rotation_then_a_file_moved_out,
        },
        Scenario {
            name: "a-chain-of-three-documents-flowing-into-a-free-end",
            files: &FLOW,
            dirs: &[],
            open: &FLOW_OPEN,
            dirty: &[],
            ops: ops_chain_flow_into_a_free_end,
        },
        Scenario {
            name: "a-folder-swap-then-a-file-moved-out-of-it",
            files: &FOLDER_SWAP,
            dirs: &[],
            open: &FOLDER_SWAP_OPEN,
            dirty: &["sub/g.txt"],
            ops: ops_folder_swap_then_a_file_moved_out,
        },
        Scenario {
            name: "a-folder-swap-with-an-inner-file-swap",
            files: &FOLDER_SWAP,
            dirs: &[],
            open: &FOLDER_SWAP_OPEN,
            dirty: &[],
            ops: ops_folder_swap_with_an_inner_file_swap,
        },
        Scenario {
            name: "a-folder-swap-with-an-inner-file-swap-then-a-file-moved-out",
            files: &FOLDER_SWAP,
            dirs: &[],
            open: &FOLDER_SWAP_OPEN,
            dirty: &[],
            ops: ops_folder_swap_with_an_inner_file_swap_then_a_file_out,
        },
        Scenario {
            name: "a-three-way-folder-rotation",
            files: &FOLDER_ROT,
            dirs: &[],
            open: &FOLDER_ROT_OPEN,
            dirty: &[],
            ops: ops_folder_rotation,
        },
        Scenario {
            name: "two-file-swaps-around-a-nested-folder-rename",
            files: &MIXED,
            dirs: &[],
            open: &MIXED_OPEN,
            dirty: &["sub/f.txt"],
            ops: ops_two_swaps_and_a_nested_folder_rename,
        },
        Scenario {
            name: "a-folder-swap-then-a-file-out-of-it-and-a-file-into-the-other",
            files: &MIXED,
            dirs: &[],
            open: &MIXED_OPEN,
            dirty: &[],
            ops: ops_swap_folder_then_file_out_and_a_file_in,
        },
    ];
    for sc in &scenarios {
        let before = failures.len();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_scenario(failures, sc)));
        if result.is_err() && failures.len() == before {
            check(failures, &format!("w86a-{}-probe-panicked", sc.name), false, "the probe panicked in this scenario (see the log)".to_string());
        }
    }
}

// ---------------------------------------------------------------------------
// (b) a seeded search over the same model: random non-destructive kernel histories
// ---------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const INIT_FILES: [(&str, &str); 8] = [
    ("a.txt", "A\n"),
    ("b.txt", "B\n"),
    ("c.txt", "C\n"),
    ("d.txt", "D\n"),
    ("sub/f.txt", "F\n"),
    ("sub/g.txt", "G\n"),
    ("sub/inner/h.txt", "H\n"),
    ("other/k.txt", "K\n"),
];
const INIT_DIRS: [&str; 3] = ["sub", "sub/inner", "other"];
const ALL_INIT: [&str; 8] = [
    "a.txt",
    "b.txt",
    "c.txt",
    "d.txt",
    "sub/f.txt",
    "sub/g.txt",
    "sub/inner/h.txt",
    "other/k.txt",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KOp {
    MoveFile(usize, usize),
    MoveDir(usize, usize),
    SwapFiles(usize, usize),
    SwapDirs(usize, usize),
    RotateFiles(usize, usize, usize),
}

impl KOp {
    fn text(self) -> String {
        match self {
            KOp::MoveFile(i, t) => format!("mv {} -> {t}", INIT_FILES[i].0),
            KOp::MoveDir(i, t) => format!("mv {} -> {t}", INIT_DIRS[i]),
            KOp::SwapFiles(i, j) => format!("swap {} {}", INIT_FILES[i].0, INIT_FILES[j].0),
            KOp::SwapDirs(i, j) => format!("swap {} {}", INIT_DIRS[i], INIT_DIRS[j]),
            KOp::RotateFiles(i, j, k) => format!("rot {} {} {}", INIT_FILES[i].0, INIT_FILES[j].0, INIT_FILES[k].0),
        }
    }
}

/// A free file path: a top-level name, or a new name inside a folder that exists.
fn free_file(disk: &Disk, rng: &mut Rng) -> Option<String> {
    let mut candidates: Vec<String> = ["x.txt", "y.txt", "z.txt", "w.txt"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let dirs: Vec<String> = disk
        .inodes
        .iter()
        .filter(|ino| ino.dir && ino.real.matches('/').count() <= 1)
        .map(|ino| ino.real.clone())
        .collect();
    for dir in &dirs {
        for name in ["n.txt", "m.txt"] {
            candidates.push(format!("{dir}/{name}"));
        }
    }
    let free: Vec<String> = candidates.into_iter().filter(|c| !disk.occupied(c)).collect();
    (!free.is_empty()).then(|| free[rng.below(free.len())].clone())
}

fn free_dir(disk: &Disk, rng: &mut Rng) -> Option<String> {
    let mut candidates: Vec<String> = ["n1", "n2", "n3"].iter().map(|s| s.to_string()).collect();
    let dirs: Vec<String> = disk
        .inodes
        .iter()
        .filter(|ino| ino.dir && !ino.real.contains('/'))
        .map(|ino| ino.real.clone())
        .collect();
    for dir in &dirs {
        for name in ["in1", "in2"] {
            candidates.push(format!("{dir}/{name}"));
        }
    }
    let free: Vec<String> = candidates.into_iter().filter(|c| !disk.occupied(c)).collect();
    (!free.is_empty()).then(|| free[rng.below(free.len())].clone())
}

fn apply_kop(disk: &mut Disk, op: KOp) -> bool {
    let nth = |disk: &Disk, i: usize, dir: bool| -> Option<String> {
        disk.inodes
            .iter()
            .filter(|ino| ino.dir == dir)
            .nth(i)
            .map(|ino| disk.where_is(&ino.name))
    };
    let inside = |inner: &str, outer: &str| inner != outer && inner.starts_with(&format!("{outer}/"));
    match op {
        KOp::MoveFile(i, t) => nth(disk, i, false)
            .zip(free_file(disk, &mut Rng(t as u64)))
            .is_some_and(|(from, to)| {
                disk.mv(&from, &to);
                true
            }),
        KOp::MoveDir(i, t) => nth(disk, i, true)
            .zip(free_dir(disk, &mut Rng(t as u64 + 7)))
            .is_some_and(|(from, to)| {
                if inside(&to, &from) {
                    return false;
                }
                disk.mv(&from, &to);
                true
            }),
        KOp::SwapFiles(i, j) => (i != j)
            .then(|| (nth(disk, i, false), nth(disk, j, false)))
            .filter(|(a, b)| a.is_some() && b.is_some() && a != b && !disk.occupied("t.txt"))
            .is_some_and(|(a, b)| {
                disk.swap(a.as_deref().unwrap(), b.as_deref().unwrap(), "t.txt");
                true
            }),
        KOp::SwapDirs(i, j) => (i != j)
            .then(|| (nth(disk, i, true), nth(disk, j, true)))
            .filter(|(a, b)| {
                a.is_some() && b.is_some() && !disk.occupied("T")
                    && !inside(a.as_deref().unwrap(), b.as_deref().unwrap())
                    && !inside(b.as_deref().unwrap(), a.as_deref().unwrap())
            })
            .is_some_and(|(a, b)| {
                disk.swap(a.as_deref().unwrap(), b.as_deref().unwrap(), "T");
                true
            }),
        KOp::RotateFiles(i, j, k) => (i != j && j != k && i != k)
            .then(|| (nth(disk, i, false), nth(disk, j, false), nth(disk, k, false)))
            .filter(|(a, b, c)| a.is_some() && b.is_some() && c.is_some() && !disk.occupied("t.txt"))
            .is_some_and(|(a, b, c)| {
                disk.rotate(a.as_deref().unwrap(), b.as_deref().unwrap(), c.as_deref().unwrap(), "t.txt");
                true
            }),
    }
}

fn random_ops(disk: &mut Disk, rng: &mut Rng) -> Vec<KOp> {
    let count = 1 + rng.below(3) + usize::from(rng.below(6) == 0);
    let mut ops = Vec::new();
    for _ in 0..count {
        for _ in 0..8 {
            let op = match rng.below(10) {
                0..=3 => KOp::MoveFile(rng.below(8), rng.below(64)),
                4 => KOp::MoveDir(rng.below(3), rng.below(64)),
                5..=6 => KOp::SwapFiles(rng.below(8), rng.below(8)),
                7 => KOp::SwapDirs(rng.below(3), rng.below(3)),
                _ => KOp::RotateFiles(rng.below(8), rng.below(8), rng.below(8)),
            };
            if apply_kop(disk, op) {
                ops.push(op);
                break;
            }
        }
    }
    ops
}

fn restore(root: &Path) {
    for entry in std::fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
    for (rel, text) in INIT_FILES {
        write(root, rel, text);
    }
}

fn search(failures: &mut Vec<String>) {
    let cases = std::env::var("W86_CASES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(96);
    let mut rng = Rng(0x86_2026_1220);
    let o = open_project("w86b-search", &INIT_FILES);
    seam82::take_watcher(&o.app, o.p);
    let started = Instant::now();
    let mut runs = 0usize;
    let mut one_err = Vec::new();
    let mut cut_err = Vec::new();
    let mut bad = Vec::new();
    let mut between_bad = Vec::new();
    let mut differing = Vec::new();
    let mut contest_cases = 0usize;
    let mut folder_cases = 0usize;
    let mut cut_groups = 0usize;
    let mut max_events = 0usize;
    for case_index in 0..cases {
        restore(&o.root);
        let _ = o.app.poll_events(Duration::ZERO);
        let open_mask = (rng.next() as u8 | 1) & 0xFF;
        let dirty_mask = (rng.next() as u8) & open_mask & !(open_mask.rotate_left(1) & open_mask);
        let scratch_base = o.base.join(format!("scratch-{case_index}"));
        let _ = std::fs::remove_dir_all(&scratch_base);
        let scratch_root = scratch_base.join("proj");
        let mut disk = Disk::new(&scratch_root, &INIT_FILES, &INIT_DIRS);
        let ops = random_ops(&mut disk, &mut rng);
        folder_cases += usize::from(ops.iter().any(|op| matches!(op, KOp::MoveDir(..) | KOp::SwapDirs(..))));
        let batch = Batch::of(&disk);
        let groups = contest_groups(&batch.events);
        contest_cases += usize::from(!groups.is_empty());
        max_events = max_events.max(batch.events.len());
        let open: Vec<String> = ALL_INIT
            .iter()
            .enumerate()
            .filter(|(i, _)| open_mask >> i & 1 == 1)
            .map(|(_, rel)| rel.to_string())
            .collect();
        let dirty: Vec<String> = ALL_INIT
            .iter()
            .enumerate()
            .filter(|(i, _)| dirty_mask >> i & 1 == 1)
            .map(|(_, rel)| rel.to_string())
            .collect();
        let open_refs: Vec<&str> = open.iter().map(String::as_str).collect();
        let dirty_refs: Vec<&str> = dirty.iter().map(String::as_str).collect();
        let mut text = format!(
            "case {case_index} open={open_mask:08b} dirty={dirty_mask:08b} ops={:?} events=[{}]",
            ops.iter().map(|op| op.text()).collect::<Vec<_>>(),
            events_text(&o.root, &batch.events)
        );
        let mut cuts_all: Vec<(String, Vec<usize>)> = one_cuts(batch.events.len())
            .into_iter()
            .map(|c| (format!("after-{}", c[0]), c))
            .collect();
        if batch.events.len() <= 5 {
            cuts_all.extend(two_cuts(batch.events.len(), 6).into_iter().map(|c| (format!("after-{}-{}", c[0], c[1]), c)));
        }
        let mut one_landing = None;
        let case_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for (run_index, mode) in std::iter::once(None).chain(cuts_all.iter().map(Some)).collect::<Vec<_>>().into_iter().enumerate() {
            restore(&o.root);
            let _ = o.app.poll_events(Duration::ZERO);
            let disk_view = Disk::attach_new(&o.root, &INIT_FILES, &INIT_DIRS);
            let docs = open_all(&o, &disk_view, &open_refs, &dirty_refs);
            let _ = drain(&o.app, 60);
            let mut replay = Disk::attach_new(&o.root, &INIT_FILES, &INIT_DIRS);
            for op in &ops {
                assert!(apply_kop(&mut replay, *op), "replay of {op:?}");
            }
            let batch = Batch::of(&replay);
            text = format!(
                "case {case_index} open={open_mask:08b} dirty={dirty_mask:08b} ops={:?} events=[{}]",
                ops.iter().map(|op| op.text()).collect::<Vec<_>>(),
                events_text(&o.root, &batch.events)
            );
            let (run, seen) = match &mode {
                None => (run_one(&o, &docs, &batch), Vec::new()),
                Some((tag, cuts)) => run_cut(&o, &docs, &batch, cuts, tag.len()),
            };
            runs += 1;
            let tag = mode.map(|(t, _)| t.clone()).unwrap_or_else(|| "one".to_string());
            let mut b = run.bad.clone();
            if run.offers > 0 || run.conflicts > 0 || run.detached > 0 {
                b.push(format!("offers={} conflicts={} detached={}", run.offers, run.conflicts, run.detached));
            }
            for (i, s) in seen.iter().enumerate() {
                if !s.shared.is_empty() || !s.detached.is_empty() {
                    between_bad.push(format!("{text} | {tag} after chunk {}: shared={:?} detached={:?}", i + 1, s.shared, s.detached));
                }
            }
            if run_index == 0 {
                one_landing = Some(run.landing.clone());
                if !run.truth_err.is_empty() {
                    one_err.push(format!("{text} | {:?}", run.truth_err));
                }
            } else {
                if !run.truth_err.is_empty() {
                    cut_err.push(format!("{text} | {tag}: {:?}", run.truth_err));
                }
                if run.landing != *one_landing.as_ref().unwrap() {
                    differing.push(format!("{text} | {tag}: {} vs one chunk: {}", landing_text(&run.landing), landing_text(one_landing.as_ref().unwrap())));
                }
            }
            if !b.is_empty() {
                bad.push(format!("{text} | {tag}: {b:?}"));
            }
            for d in &docs {
                let _ = o.app.close_document(o.p, d.doc, DirtyPolicy::Discard);
            }
        }
        }));
        if case_result.is_err() {
            bad.push(format!("{text} | the probe panicked in this case"));
        }
        cut_groups += cuts_all.iter().filter(|(_, c)| cuts_a_group(&groups, c)).count();
    }
    close(&o);
    info(
        "w86b-search-coverage",
        format!(
            "cases={cases} runs={runs} folder_cases={folder_cases} contest_cases={contest_cases} max_events={max_events} cuts_inside_a_group={cut_groups} took={} s",
            started.elapsed().as_secs()
        ),
    );
    check(
        failures,
        "w86b-random-kernel-histories-land-each-document-where-the-kernel-put-its-file-in-one-chunk",
        one_err.is_empty(),
        format!("cases={cases} wrong={} first={:?}", one_err.len(), one_err.iter().take(3).collect::<Vec<_>>()),
    );
    check(
        failures,
        "w86b-random-kernel-histories-land-the-same-over-every-chunk-split",
        cut_err.is_empty() && differing.is_empty(),
        format!(
            "cases={cases} cuts_inside_a_group={cut_groups} wrong={} differing={} first_wrong={:?} first_differing={:?}",
            cut_err.len(),
            differing.len(),
            cut_err.iter().take(3).collect::<Vec<_>>(),
            differing.iter().take(2).collect::<Vec<_>>()
        ),
    );
    check(
        failures,
        "w86b-the-invariants-hold-and-nothing-is-offered-or-detached-or-shared-between-chunks",
        bad.is_empty() && between_bad.is_empty(),
        format!(
            "cases={cases} runs={runs} breaks={} between_chunks={} first={:?} first_between={:?}",
            bad.len(),
            between_bad.len(),
            bad.iter().take(3).collect::<Vec<_>>(),
            between_bad.iter().take(3).collect::<Vec<_>>()
        ),
    );
}

// ---------------------------------------------------------------------------
// (c) the detached loser: Save As, close, SaveAll, reopen, session, features
// ---------------------------------------------------------------------------

const LOSER_FILES: [(&str, &str); 3] = [("p.txt", "X\n"), ("o.txt", "Y\n"), ("k.txt", "W\n")];

struct Loser {
    x: DocHandle,
    y: DocHandle,
    w: DocHandle,
    p: PathBuf,
    o: PathBuf,
    k: PathBuf,
}

/// x (live at p); y carried onto p; w carried onto o (y's origin), so y cannot return: the
/// release detaches y: pathless, dirty, `detached_origin` = p, `DocumentDetached` once.
fn loser_in_place(o: &Proj) -> Loser {
    let (p, oo, k) = (o.root.join("p.txt"), o.root.join("o.txt"), o.root.join("k.txt"));
    let x = open_doc(o, "p.txt", None);
    let y = open_doc(o, "o.txt", None);
    let w = open_doc(o, "k.txt", None);
    let _ = drain(&o.app, 200);
    let release = seam82poll::carry_onto_and_end(
        &o.app,
        o.p,
        &[(y, oo.clone(), p.clone()), (w, k.clone(), oo.clone())],
    );
    let sy = snap(&o.app, y);
    assert!(
        detached_from(&sy, &p) && sy.text == "Y\n",
        "fixture: the loser is detached: {}",
        show(&sy, &o.root)
    );
    assert_eq!(detached_in(&release, y), 1, "fixture: detached once: {release:?}");
    assert_eq!(seam82::live_docs_at(&o.app, o.p, &p), 1, "fixture: one live document at p");
    Loser { x, y, w, p, o: oo, k }
}

fn err_text<T>(r: ScodeResult<T>) -> String {
    match r {
        Ok(_) => "Ok".to_string(),
        Err(e) => format!("{:?} {}", e.code, e.message),
    }
}

fn keeper_intact(o: &Proj, l: &Loser) -> bool {
    let sx = snap(&o.app, l.x);
    sx.path == l.p && !sx.deleted && sx.view == ConflictView::Clean && sx.text == "X\n" && disk_text(&l.p) == "X\n"
}

fn loser_battery(failures: &mut Vec<String>) {
    // Save As gives it a path; the keeper is untouched; the watcher's echo of the new file is silent.
    {
        let o = open_project("w86c-save-as-new", &LOSER_FILES);
        let l = loser_in_place(&o);
        let n = o.root.join("new.txt");
        let saved = o
            .app
            .save_as(o.p, l.y, &n, false)
            .map(|r| relp(&r.path, &o.root))
            .map_err(|e| (e.code, e.message.clone()));
        let echo = drain(&o.app, 900);
        let sy = snap(&o.app, l.y);
        let then = err_text(o.app.save_document(l.y).map(|_| ()));
        let listed = o.app.documents(o.p).into_iter().any(|d| d.handle == l.y && d.path == n);
        check(
            failures,
            "w86c-save-as-gives-a-detached-document-its-new-path-clears-the-detach-and-leaves-the-keeper-alone",
            saved.as_ref().is_ok_and(|p| p == "new.txt")
                && sy.path == n
                && sy.detached.is_none()
                && !sy.dirty
                && !sy.deleted
                && sy.view == ConflictView::Clean
                && sy.text == "Y\n"
                && sy.prompt == "none"
                && disk_text(&n) == "Y\n"
                && keeper_intact(&o, &l)
                && detached_in(&echo, l.y) == 0
                && conflicts_in(&echo, l.y) == 0
                && seam84::live_shared_paths(&o.app, o.p).is_empty()
                && listed
                && then == "Ok",
            format!(
                "saved={saved:?} y={} keeper={} then_save={then} echo=[{}]",
                show(&sy, &o.root),
                show(&snap(&o.app, l.x), &o.root),
                texts_of(&echo)
            ),
        );
        close(&o);
    }

    // Refusals that change nothing: an existing file without overwrite, the former path while the
    // keeper holds it, a path outside the root.
    {
        let o = open_project("w86c-save-as-refused", &LOSER_FILES);
        let l = loser_in_place(&o);
        let e = write(&o.root, "e.txt", "E\n");
        let outside = o.base.join("outside.txt");
        let before = show(&snap(&o.app, l.y), &o.root);
        let existing = err_text(o.app.save_as(o.p, l.y, &e, false).map(|_| ()));
        let origin = err_text(o.app.save_as(o.p, l.y, &l.p, true).map(|_| ()));
        let origin_no_overwrite = err_text(o.app.save_as(o.p, l.y, &l.p, false).map(|_| ()));
        let out = err_text(o.app.save_as(o.p, l.y, &outside, true).map(|_| ()));
        let after = show(&snap(&o.app, l.y), &o.root);
        check(
            failures,
            "w86c-save-as-of-a-detached-document-onto-an-existing-file-its-held-former-path-or-outside-refuses-and-changes-nothing",
            existing.starts_with("Conflict")
                && origin.starts_with("Conflict")
                && origin_no_overwrite.starts_with("Conflict")
                && out.starts_with("Permission")
                && after == before
                && keeper_intact(&o, &l)
                && disk_text(&e) == "E\n"
                && !outside.exists(),
            format!("existing={existing} | origin(overwrite)={origin} | origin(no overwrite)={origin_no_overwrite} | outside={out} | y={after}"),
        );
        close(&o);
    }

    // With overwrite the Save As replaces an unopened file; once the keeper is gone the document
    // can take its former path back.
    {
        let o = open_project("w86c-save-as-existing", &LOSER_FILES);
        let l = loser_in_place(&o);
        let e = o.root.join("e.txt");
        let _ = write(&o.root, "e.txt", "E\n");
        let replaced = err_text(o.app.save_as(o.p, l.y, &e, true).map(|_| ()));
        let sy = snap(&o.app, l.y);
        let closed = err_text(o.app.close_document(o.p, l.x, DirtyPolicy::Discard));
        let back = err_text(o.app.save_as(o.p, l.y, &l.p, true).map(|_| ()));
        let sy2 = snap(&o.app, l.y);
        let reopened = o.app.open_document(o.p, &l.p).map(|d| d.as_u64()).map_err(|e| e.code);
        check(
            failures,
            "w86c-save-as-with-overwrite-repaths-a-detached-document-and-it-can-return-to-its-former-path-once-the-keeper-is-gone",
            replaced == "Ok"
                && sy.path == e
                && sy.detached.is_none()
                && !sy.dirty
                && disk_text(&e) == "Y\n"
                && closed == "Ok"
                && back == "Ok"
                && sy2.path == l.p
                && sy2.detached.is_none()
                && !sy2.dirty
                && sy2.view == ConflictView::Clean
                && sy2.text == "Y\n"
                && disk_text(&l.p) == "Y\n"
                && reopened == Ok(l.y.as_u64())
                && seam84::live_docs(&o.app, o.p, &l.p) == vec![l.y],
            format!(
                "replaced={replaced} y={} keeper_closed={closed} back={back} y2={} reopened={reopened:?}",
                show(&sy, &o.root),
                show(&sy2, &o.root)
            ),
        );
        close(&o);
    }

    // Close: Prompt and SaveAll refuse (the document stays, detached, with its text), Discard
    // closes it and reports its former path.
    {
        let o = open_project("w86c-close", &LOSER_FILES);
        let l = loser_in_place(&o);
        let before = show(&snap(&o.app, l.y), &o.root);
        let prompt = err_text(o.app.close_document(o.p, l.y, DirtyPolicy::Prompt).map(|_| ()));
        let save_all = err_text(o.app.close_document(o.p, l.y, DirtyPolicy::SaveAll).map(|_| ()));
        let after = show(&snap(&o.app, l.y), &o.root);
        let discard = err_text(o.app.close_document(o.p, l.y, DirtyPolicy::Discard).map(|_| ()));
        let out = drain(&o.app, 200);
        let gone = o.app.document(l.y).is_err();
        check(
            failures,
            "w86c-close-of-a-detached-document-refuses-under-prompt-and-saveall-with-the-former-path-named-and-closes-under-discard",
            prompt.starts_with("Conflict")
                && save_all.starts_with("Conflict")
                && after == before
                && discard == "Ok"
                && gone
                && keeper_intact(&o, &l),
            format!("prompt={prompt} | save_all={save_all} | discard={discard} events=[{}]", texts_of(&out)),
        );
        close(&o);
    }

    // SaveAll saves the others and reports the detached document under its former path.
    {
        let o = open_project("w86c-save-all", &LOSER_FILES);
        let l = loser_in_place(&o);
        o.app.document_edited(l.x, "X\nEDIT\n").expect("type in the keeper");
        let report = o.app.save_all(o.p).map_err(|e| e.code);
        let failed = report.as_ref().map(|r| r.failed.iter().map(|(p, m)| (relp(p, &o.root), m.clone())).collect::<Vec<_>>());
        let saved = report.as_ref().map(|r| r.saved.iter().map(|s| relp(&s.path, &o.root)).collect::<Vec<_>>());
        let prompt = o.app.close_project(o.p, DirtyPolicy::Prompt).map(|r| (r.closed, r.dirty_blocked.iter().map(|p| relp(p, &o.root)).collect::<Vec<_>>())).map_err(|e| e.code);
        let save_all_close = err_text(o.app.close_project(o.p, DirtyPolicy::SaveAll).map(|_| ()));
        let still_open = o.app.document(l.y).is_ok() && o.app.document(l.x).is_ok();
        check(
            failures,
            "w86c-save-all-saves-the-others-and-reports-a-detached-document-under-its-former-path-and-a-project-close-blocks-on-it",
            saved.as_ref().is_ok_and(|s| s == &["p.txt".to_string()])
                && failed.as_ref().is_ok_and(|f| f.len() == 1 && f[0].0 == "p.txt")
                && prompt.as_ref().is_ok_and(|(closed, blocked)| !closed && blocked == &["p.txt".to_string()])
                && save_all_close.starts_with("Conflict")
                && still_open
                && detached_from(&snap(&o.app, l.y), &l.p)
                && disk_text(&l.p) == "X\nEDIT\n",
            format!("saved={saved:?} failed={:?} close_prompt={prompt:?} close_save_all={save_all_close}", failed.as_ref().map(|f| f.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>())),
        );
        close(&o);
    }

    // Features on a detached document: those that need a file refuse, the buffer still edits.
    {
        let o = open_project("w86c-features", &LOSER_FILES);
        let l = loser_in_place(&o);
        let before = show(&snap(&o.app, l.y), &o.root);
        let reload = err_text(o.app.reload_document(l.y).map(|_| ()));
        let revert = err_text(o.app.revert_document(l.y).map(|_| ()));
        let reopen = err_text(o.app.reopen_with_encoding(o.p, l.y, Encoding::Utf8).map(|_| ()));
        let restore = err_text(o.app.restore_backup(o.p, l.y).map(|_| ()));
        let discard_b = err_text(o.app.discard_backup(o.p, l.y).map(|_| ()));
        let disk = err_text(o.app.disk_text(o.p, l.y).map(|_| ()));
        let edited = err_text(o.app.document_edited(l.y, "Y\nMORE\n").map(|_| ()));
        let after = snap(&o.app, l.y);
        check(
            failures,
            "w86c-features-that-need-a-file-refuse-a-detached-document-and-its-buffer-still-edits",
            reload.starts_with("NotFound")
                && revert.starts_with("NotFound")
                && !reopen.starts_with("Ok")
                && !restore.starts_with("Ok")
                && !discard_b.starts_with("Ok")
                && !disk.starts_with("Ok")
                && edited == "Ok"
                && after.text == "Y\nMORE\n"
                && detached_from(&after, &l.p)
                && keeper_intact(&o, &l),
            format!(
                "reload={reload} | revert={revert} | reopen_with_encoding={reopen} | restore_backup={restore} | discard_backup={discard_b} | disk_text={disk} | edited={edited} | before={before} | after={}",
                show(&after, &o.root)
            ),
        );
        close(&o);
    }

    // A detached document backed by the editor's rope (shared): reported dirty, still edited
    // through the editor's source, Save As re-files it.
    {
        let o = open_project("w86c-shared", &LOSER_FILES);
        let (px, po, pk) = (o.root.join("p.txt"), o.root.join("o.txt"), o.root.join("k.txt"));
        let (fx, sx, kx) = shared_pair(71, "X\n");
        let (fy, sy, ky) = shared_pair(72, "Y\n");
        let (fw, sw, kw) = shared_pair(73, "W\n");
        let x = o.app.open_document_shared(o.p, &px, &OpenOpts::default(), sx, kx).expect("shared x");
        let y = o.app.open_document_shared(o.p, &po, &OpenOpts::default(), sy, ky).expect("shared y");
        let w = o.app.open_document_shared(o.p, &pk, &OpenOpts::default(), sw, kw).expect("shared w");
        let release = seam82poll::carry_onto_and_end(&o.app, o.p, &[(y, po.clone(), px.clone()), (w, pk.clone(), po.clone())]);
        let before = snap(&o.app, y);
        let typed = err_text(fy.insert_utf16(2, "TYPED\n").map(|_| ()));
        let _ = o.app.poll_events(Duration::ZERO);
        let mid = snap(&o.app, y);
        let n = o.root.join("shared.txt");
        let saved = err_text(o.app.save_as(o.p, y, &n, false).map(|_| ()));
        let after = snap(&o.app, y);
        check(
            failures,
            "w86c-a-shared-detached-document-reports-dirty-keeps-the-editors-edits-and-is-refiled-by-save-as",
            detached_from(&before, &px)
                && before.dirty
                && typed == "Ok"
                && mid.text == "Y\nTYPED\n"
                && mid.dirty
                && detached_from(&mid, &px)
                && saved == "Ok"
                && after.path == n
                && after.detached.is_none()
                && !after.dirty
                && after.text == "Y\nTYPED\n"
                && disk_text(&n) == "Y\nTYPED\n"
                && detached_in(&release, y) == 1
                && seam84::live_docs(&o.app, o.p, &px) == vec![x],
            format!(
                "typed={typed} before={} mid={} saved={saved} after={} release=[{}]",
                show(&before, &o.root),
                show(&mid, &o.root),
                show(&after, &o.root),
                texts_of(&release)
            ),
        );
        close(&o);
    }
}

// ---------------------------------------------------------------------------
// (d) a trust change / an LSP restart and the detached document
// ---------------------------------------------------------------------------


fn record_lines(record: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(record)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| match line.split_once('\t') {
            Some((method, uri)) => Some((method.to_string(), uri.to_string())),
            None => Some((line.to_string(), String::new())),
        })
        .collect()
}


const LSP_FILES: [(&str, &str); 3] = [("main.rs", "fn main() {}\n"), ("lib.rs", "fn lib() {}\n"), ("util.rs", "fn util() {}\n")];

fn lsp_project(label: &str, trusted: bool) -> (Proj, PathBuf) {
    let fx = fixture(label);
    for (rel, text) in LSP_FILES {
        write(&fx.root, rel, text);
    }
    let script = std::env::var("W86_FAKE_SERVER").expect("W86_FAKE_SERVER");
    let record = fx.base.join("record.txt");
    let mut recipe = scode_lsp::router::Recipe::new("fake-w86-record", "/usr/bin/python3", &["rust"]);
    recipe.args = vec![script.into()];
    recipe.env.insert("FAKE_RECORD".into(), record.to_string_lossy().into_owned().into());
    let mut recipes = scode_lsp::router::Recipes::empty();
    recipes.upsert(recipe);
    let mut config = AppConfig::with_storage_root(fx.storage.clone());
    config.recipes = Some(recipes);
    let app = Arc::new(App::new(config).expect("app"));
    let decision = if trusted { TrustDecision::Trusted } else { TrustDecision::Untrusted };
    let p = app.open_project(&fx.root, decision).expect("open project");
    super::w66::wait_watcher_installed(&app, p);
    (
        Proj {
            root: fx.root.clone(),
            base: fx.base.clone(),
            app,
            p,
        },
        record,
    )
}

/// The three `.rs` documents; `lib.rs` detached (carried onto `main.rs`, its origin taken by
/// `util.rs`).
fn lsp_detach(o: &Proj) -> (DocHandle, DocHandle, DocHandle) {
    let (m, l, u) = (
        o.root.join("main.rs"),
        o.root.join("lib.rs"),
        o.root.join("util.rs"),
    );
    let x = open_doc(o, "main.rs", None);
    let y = open_doc(o, "lib.rs", None);
    let w = open_doc(o, "util.rs", None);
    let release = seam82poll::carry_onto_and_end(&o.app, o.p, &[(y, l.clone(), m.clone()), (w, u.clone(), l.clone())]);
    assert_eq!(detached_in(&release, y), 1, "fixture: detached once: {release:?}");
    (x, y, w)
}

fn short_uri(uri: &str, o: &Proj) -> String {
    uri.strip_prefix(&format!("file://{}", o.root.display()))
        .unwrap_or(uri)
        .to_string()
}


/// Waits until the server's record satisfies `pred` (20 s), then lets the server settle.
fn wait_server(record: &Path, app: &App, pred: impl Fn(&[(String, String)]) -> bool) -> Vec<(String, String)> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let _ = app.poll_events(Duration::from_millis(20));
        if pred(&record_lines(record)) {
            break;
        }
        assert!(Instant::now() < deadline, "server never got there: {:?}", record_lines(record));
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(900));
    let _ = app.poll_events(Duration::from_millis(20));
    record_lines(record)
}

/// The `didOpen` URIs after `mark` that name no document of the project (a detached document has
/// no path: its URI is `file://`).
fn stray_opens(lines: &[(String, String)], mark: usize, o: &Proj) -> Vec<String> {
    let root_uri = format!("file://{}", o.root.display());
    lines[mark..]
        .iter()
        .filter(|(m, _)| m == "textDocument/didOpen")
        .map(|(_, u)| u.clone())
        .filter(|u| !(u.starts_with(&format!("{root_uri}/")) && u.ends_with(".rs")))
        .collect()
}

fn lsp_detached(failures: &mut Vec<String>) {
    // restart_lsp opens the project's documents in the fresh server.
    {
        let (o, record) = lsp_project("w86d-lsp-restart", true);
        let (x, y, w) = lsp_detach(&o);
        let _ = (x, w);
        let lines = wait_server(&record, &o.app, |ls| {
            ls.iter().filter(|(m, _)| m == "initialize").count() >= 1
                && ls.iter().filter(|(m, u)| m == "textDocument/didOpen" && u.ends_with(".rs")).count() >= 2
        });
        let mark = lines.len().max(record_lines(&record).len());
        let restarted = err_text(o.app.restart_lsp(o.p).map(|_| ()));
        let lines = wait_server(&record, &o.app, |ls| ls.len() > mark && ls[mark..].iter().filter(|(m, _)| m == "initialize").count() >= 1);
        let opened = lines[mark..].iter().filter(|(m, _)| m == "textDocument/didOpen").map(|(_, u)| short_uri(u, &o)).collect::<Vec<_>>();
        let stray = stray_opens(&lines, mark, &o);
        check(
            failures,
            "w86d-an-lsp-restart-opens-the-projects-documents-in-the-fresh-server-and-never-the-detached-document",
            restarted == "Ok" && stray.is_empty(),
            format!(
                "restart={restarted} didOpen after restart={opened:?} stray={stray:?} detached={}",
                show(&snap(&o.app, y), &o.root)
            ),
        );
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }

    // Granting trust attaches a client and opens the documents.
    {
        let (o, record) = lsp_project("w86d-lsp-trust", false);
        let (x, y, w) = lsp_detach(&o);
        let _ = (x, w);
        let before = record_lines(&record);
        let trusted = err_text(o.app.trust(&o.root, false).map(|_| ()));
        let lines = wait_server(&record, &o.app, |ls| {
            ls.iter().filter(|(m, _)| m == "initialize").count() >= 1
                && ls.iter().filter(|(m, u)| m == "textDocument/didOpen" && u.ends_with(".rs")).count() >= 2
        });
        let opened = lines.iter().filter(|(m, _)| m == "textDocument/didOpen").map(|(_, u)| short_uri(u, &o)).collect::<Vec<_>>();
        let stray = stray_opens(&lines, 0, &o);
        check(
            failures,
            "w86d-a-trust-change-opens-the-projects-documents-in-the-new-server-and-never-the-detached-document",
            trusted == "Ok" && before.is_empty() && stray.is_empty(),
            format!(
                "trust={trusted} server_before_trust={before:?} didOpen after trust={opened:?} stray={stray:?} detached={}",
                show(&snap(&o.app, y), &o.root)
            ),
        );
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }
}

// ---------------------------------------------------------------------------
// (e) end to end with the real watcher: deliveries against the model, landings, editor saves
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Editor {
    Vim,
    Emacs,
    VsCode,
    JetBrains,
}

fn editor_shape(f: &Path, text: &str, editor: Editor) {
    let dir = f.parent().unwrap();
    let name = f.file_name().unwrap().to_string_lossy().into_owned();
    match editor {
        Editor::Vim => {
            std::fs::write(dir.join("4913"), "").unwrap();
            let _ = std::fs::remove_file(dir.join("4913"));
            std::fs::rename(f, dir.join(format!("{name}~"))).unwrap();
            std::fs::write(f, text).unwrap();
        }
        Editor::Emacs => {
            std::fs::rename(f, dir.join(format!("{name}~"))).unwrap();
            std::fs::write(dir.join(format!("#{name}#")), "partial").unwrap();
            std::fs::write(f, text).unwrap();
            let _ = std::fs::remove_file(dir.join(format!("#{name}#")));
        }
        Editor::VsCode => {
            std::fs::write(dir.join(format!("{name}.tmp")), text).unwrap();
            std::fs::rename(dir.join(format!("{name}.tmp")), f).unwrap();
        }
        Editor::JetBrains => {
            std::fs::rename(f, dir.join(format!("{name}___jb_old___"))).unwrap();
            std::fs::write(dir.join(format!("{name}___jb_tmp___")), text).unwrap();
            std::fs::rename(dir.join(format!("{name}___jb_tmp___")), f).unwrap();
        }
    }
}

fn real_delivery(label: &str, files: &[(&str, &str)], dirs: &[&str], ops: fn(&mut Disk)) -> (Vec<String>, Vec<String>) {
    let fx = fixture(&format!("w86e-delivery-{label}"));
    let mut disk = Disk::new(&fx.root, files, dirs);
    let mut w = watch_seam::Watcher::new(&fx.root, &[]).expect("watcher");
    std::thread::sleep(Duration::from_millis(400));
    let _ = w.poll();
    ops(&mut disk);
    let line = |e: &watch_seam::FsEvent, root: &Path| {
        format!(
            "{:?}:{}{}",
            e.kind,
            relp(&e.path, root),
            e.old_path
                .as_ref()
                .map(|p| format!(" <- {}", relp(p, root)))
                .unwrap_or_default()
        )
    };
    let deadline = Instant::now() + Duration::from_millis(1800);
    let mut batches = Vec::new();
    while Instant::now() < deadline {
        if let Ok(Some(watch_seam::WatchEvent::Batch(events))) = w.poll() {
            batches.push(format!(
                "[{}]",
                events.iter().map(|e| line(e, &fx.root)).collect::<Vec<_>>().join(", ")
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_dir_all(&fx.base);
    let model: Vec<String> = disk
        .events()
        .iter()
        .map(|(kind, to, from)| {
            format!(
                "{kind:?}:{} <- {}",
                relp(to, &fx.root),
                relp(from.as_ref().unwrap(), &fx.root)
            )
        })
        .collect();
    let flat: Vec<String> = batches
        .iter()
        .flat_map(|b| b[1..b.len() - 1].split(", ").map(str::to_string).collect::<Vec<_>>())
        .collect();
    (flat, model)
}

struct Real {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    dirs: &'static [&'static str],
    ops: fn(&mut Disk),
}

/// The file the seam's poll loop and installer append every watcher batch they take to
/// (`W86_WATCH_LOG`, set once before any project of this process exists).
fn watch_log_path() -> PathBuf {
    static PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let path = tmp_base().join(format!("w86-watch-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);
        unsafe { std::env::set_var("W86_WATCH_LOG", &path) };
        path
    })
    .clone()
}

fn real_watcher(failures: &mut Vec<String>) {
    let reals = [
        Real { name: "inner-folder-out-then-the-outer-folder-renamed", files: &INNER_OUT, dirs: &[], ops: ops_inner_out_then_outer },
        Real { name: "inner-folder-out-outer-renamed-then-the-inner-moved-on", files: &INNER_OUT, dirs: &[], ops: ops_inner_out_outer_then_the_inner_moved_on },
        Real { name: "a-file-carried-three-times", files: &CARRIES, dirs: &[], ops: ops_three_carries },
        Real { name: "a-file-carried-into-a-folder-then-the-folder-renamed-then-the-file-itself", files: &CARRIES, dirs: &[], ops: ops_carry_then_the_file_renamed_in_its_new_folder },
        Real { name: "a-file-swap-then-a-file-moved-out-of-it", files: &AB, dirs: &[], ops: ops_swap_then_a_file_moved_out },
        Real { name: "a-three-way-rotation-then-a-file-moved-out-of-it", files: &ROT, dirs: &[], ops: ops_rotation_then_a_file_moved_out },
        Real { name: "a-folder-swap-then-a-file-moved-out-of-it", files: &FOLDER_SWAP, dirs: &[], ops: ops_folder_swap_then_a_file_moved_out },
        Real { name: "a-folder-swap-with-an-inner-file-swap", files: &FOLDER_SWAP, dirs: &[], ops: ops_folder_swap_with_an_inner_file_swap },
        Real { name: "a-folder-swap-with-an-inner-file-swap-then-a-file-moved-out", files: &FOLDER_SWAP, dirs: &[], ops: ops_folder_swap_with_an_inner_file_swap_then_a_file_out },
        Real { name: "a-chain-flowing-into-a-free-end", files: &FLOW, dirs: &[], ops: ops_chain_flow_into_a_free_end },
        Real { name: "nested-three-levels-in-arrival-order", files: &NESTED3, dirs: &[], ops: ops_nested3_arrival },
    ];
    for r in &reals {
        let (delivered, model) = real_delivery(r.name, r.files, r.dirs, r.ops);
        let o = open_project(&format!("w86e-real-{}", r.name), r.files);
        let watch_log = watch_log_path();
        let before = std::fs::metadata(&watch_log).map(|m| m.len()).unwrap_or(0);
        let mut disk = Disk::attach_new(&o.root, r.files, r.dirs);
        let docs = open_all(&o, &disk, &all_open(r.files), &[]);
        let _ = drain(&o.app, 300);
        (r.ops)(&mut disk);
        let batch = Batch::of(&disk);
        let out = drain(&o.app, 2000);
        let app_batches: Vec<String> = std::fs::read(&watch_log)
            .unwrap_or_default()
            [before as usize..]
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(|l| String::from_utf8_lossy(l).replace(&format!("{}/", o.root.display()), ""))
            .collect();
        let run = judge(&o, &docs, &batch, out);
        let app_flat: Vec<String> = app_batches
            .iter()
            .flat_map(|b| b[1..b.len() - 1].split(", ").map(str::to_string).collect::<Vec<_>>())
            .filter(|l| l.starts_with("Renamed"))
            .collect();
        let same_as_model = app_flat == model;
        info(
            &format!("w86e-real-watcher-batches-{}", r.name),
            format!("side_watcher={delivered:?} app_watcher={app_batches:?}",),
        );
        check(
            failures,
            &format!("w86e-a-real-watcher-delivers-the-models-batch-and-each-document-lands-where-the-kernel-put-its-file-{}", r.name),
            run.truth_err.is_empty() && run.bad.is_empty() && run.offers == 0 && run.conflicts == 0 && run.detached == 0,
            format!(
                "app_watcher={app_batches:?} model={model:?} model_matches_app={same_as_model} {}",
                summary(&o, &batch, &run)
            ),
        );
        close(&o);
    }
}

struct SaveCase {
    label: &'static str,
    files: &'static [(&'static str, &'static str)],
    ops: fn(&mut Disk),
    opened: &'static str,
    other: &'static str,
}

const SAVE_CASES: [SaveCase; 2] = [
    SaveCase { label: "nested-folder-rename", files: &INNER_OUT, ops: ops_inner_out_then_outer, opened: "sub/inner/f.txt", other: "sub/g.txt" },
    SaveCase { label: "swap-then-file-out", files: &AB, ops: ops_swap_then_a_file_moved_out, opened: "a.txt", other: "b.txt" },
];

fn real_editor_saves(failures: &mut Vec<String>) {
    for editor in [Editor::Vim, Editor::Emacs, Editor::VsCode, Editor::JetBrains] {
        for dirty in [false, true] {
            for case in &SAVE_CASES {
                let o = open_project(&format!("w86f-{}-{editor:?}-{dirty}", case.label), case.files);
                let mut disk = Disk::attach_new(&o.root, case.files, &[]);
                let base_text = disk.inodes[disk.index(case.opened)].text.clone();
                let doc = open_doc(&o, case.opened, dirty.then_some("USER EDITS\n"));
                let _ = open_doc(&o, case.other, None);
                let _ = drain(&o.app, 300);
                (case.ops)(&mut disk);
                let batch = Batch::of(&disk);
                let truth = batch.truth.get(case.opened).cloned().unwrap_or_default();
                let out = drain(&o.app, 2000);
                let s = snap(&o.app, doc);
                let want_text = if dirty { "USER EDITS\n" } else { base_text.as_str() };
                let landed = s.path == o.root.join(&truth) && !s.deleted && s.view == ConflictView::Clean && s.text == want_text;
                let carried = o.root.join(&truth);
                let new_text = match editor {
                    Editor::Vim => "VIM\n",
                    Editor::Emacs => "EMACS\n",
                    Editor::VsCode => "VSCODE\n",
                    Editor::JetBrains => "JB\n",
                };
                editor_shape(&carried, new_text, editor);
                let save_out = drain(&o.app, 2000);
                let mut s2 = snap(&o.app, doc);
                let mut final_ok = s2.path == carried
                    && if dirty {
                        s2.view == ConflictView::ChangedOnDisk && s2.text == "USER EDITS\n"
                    } else {
                        s2.view == ConflictView::Clean && s2.text == new_text
                    };
                let mut saved = None;
                if dirty && s2.path == carried && s2.view == ConflictView::ChangedOnDisk {
                    o.app.resolve_conflict(doc, ConflictResolution::KeepMine).expect("keep mine");
                    saved = Some(err_text(o.app.save_document(doc).map(|_| ())));
                    if disk_text(&carried) == "USER EDITS\n" {
                        final_ok = true;
                    }
                    let _ = drain(&o.app, 400);
                    s2 = snap(&o.app, doc);
                }
                check(
                    failures,
                    &format!(
                        "w86f-after-a-real-watcher-{}-a-document-saved-by-{editor:?}-at-its-carried-file-stays-on-it-dirty{dirty}",
                        case.label
                    ),
                    landed
                        && final_ok
                        && offers_in(&out, doc) == 0
                        && offers_in(&save_out, doc) == 0
                        && conflicts_in(&save_out, doc) == usize::from(dirty)
                        && seam84::live_shared_paths(&o.app, o.p).is_empty()
                        && seam82::live_docs_at(&o.app, o.p, &carried) == 1,
                    format!(
                        "landed={landed} after_batch={} after_save={} disk={:?} saved={saved:?} batch_events=[{}] save_events=[{}]",
                        show(&s, &o.root),
                        show(&s2, &o.root),
                        disk_text(&carried),
                        texts_of(&out),
                        texts_of(&save_out)
                    ),
                );
                close(&o);
            }
        }
    }
}

pub fn run_all(failures: &mut Vec<String>) {
    let sections = std::env::var("W86_SECTIONS").unwrap_or_default();
    let want = |name: &str| sections.is_empty() || sections.split(',').any(|s| s == name);
    let mut section = |name: &str, body: &dyn Fn(&mut Vec<String>)| {
        if !want(name) {
            return;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(failures)));
        if result.is_err() {
            check(failures, &format!("w86-section-{name}-probe-panicked"), false, "the probe panicked in this section (see the log)".to_string());
        }
    };
    section("chronology", &chronology);
    section("search", &search);
    section("loser", &loser_battery);
    section("lsp", &lsp_detached);
    section("real", &real_watcher);
    section("saves", &real_editor_saves);
}
