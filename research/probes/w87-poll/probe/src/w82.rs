#![allow(dead_code)]
//! W82 — final confirmation audit of scode-app after W81: the carry-admission fixpoint
//! (every blocked-carry composition, chains meeting swaps, a closed chain with one link
//! blocked, chunked batches), the batch-end release, `rename_file` (deleted siblings, a
//! document opened at the target inside the `willRenameFiles` window and during the move
//! itself), the in-IDE rename end to end with the Vim / Emacs / VS Code / JetBrains shapes.
use super::*;
use scode_workspace::FsEventKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// helpers (the W80 shapes)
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

fn detached_from(s: &Snap, origin: &Path) -> bool {
    s.detached.as_deref() == Some(origin)
        && s.path.as_os_str().is_empty()
        && !s.deleted
        && s.dirty
        && s.view == ConflictView::Clean
}

fn relp(p: &Path, root: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

fn show(s: &Snap, root: &Path) -> String {
    format!(
        "path={} view={:?} text={:?} dirty={} deleted={} consented={} prompt={:?}",
        relp(&s.path, root),
        s.view,
        s.text,
        s.dirty,
        s.deleted,
        s.consented,
        s.prompt
    )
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

fn candidates_in(out: &[AppEvent], doc: DocHandle) -> Vec<Vec<String>> {
    out.iter()
        .filter_map(|ev| match ev {
            AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => Some(
                candidates
                    .iter()
                    .map(|c| {
                        c.path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string()
                    })
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

fn rescans_in(out: &[AppEvent]) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::RescanNeeded { .. }))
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

fn text_of(e: &AppEvent) -> String {
    let full = format!("{e:?}");
    full.chars().take(160).collect()
}

fn texts_of(out: &[AppEvent]) -> String {
    out.iter()
        .map(text_of)
        .collect::<Vec<_>>()
        .join(" | ")
}

fn disk_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn docs_report(o: &Proj, docs: &[DocHandle]) -> String {
    docs.iter()
        .map(|d| show(&snap(&o.app, *d), &o.root))
        .collect::<Vec<_>>()
        .join(" | ")
}

fn shared(o: &Proj) -> String {
    format!(
        "{:?}",
        seam79::shared_paths(&o.app, o.p)
            .iter()
            .map(|p| relp(p, &o.root))
            .collect::<Vec<_>>()
    )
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

/// The W79 invariants on a set of documents: one open document per path, a clean
/// document shows the bytes at its path, a missing file is surfaced, every
/// document still open.
fn violations(o: &Proj, docs: &[DocHandle]) -> Vec<String> {
    let mut bad = Vec::new();
    let shared = seam79::shared_paths(&o.app, o.p);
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

/// Moves `from` onto `to` on disk (relative to `root`); the event names both.
fn mv(root: &Path, from: &str, to: &str) -> Ev {
    let (f, t) = (root.join(from), root.join(to));
    std::fs::create_dir_all(t.parent().unwrap()).unwrap();
    std::fs::rename(&f, &t).unwrap();
    renamed(&f, &t)
}

/// The coalesced event of a move (no disk operation).
fn ev(root: &Path, from: &str, to: &str) -> Ev {
    renamed(&root.join(from), &root.join(to))
}

/// A swap of two files through a temporary name; returns the coalesced pair.
fn swap_disk(root: &Path, a: &str, b: &str, tmp: &str) -> Vec<Ev> {
    mv(root, a, tmp);
    mv(root, b, a);
    mv(root, tmp, b);
    vec![ev(root, a, b), ev(root, b, a)]
}

// ---------------------------------------------------------------------------
// (a) the carry-admission fixpoint: scenarios through the seam
// ---------------------------------------------------------------------------

const A_B_C_D_X: [(&str, &str); 5] = [
    ("a.txt", "A\n"),
    ("b.txt", "B\n"),
    ("c.txt", "C\n"),
    ("d.txt", "D\n"),
    ("x.txt", "X\n"),
];

const OPEN_ABCX: [&str; 4] = ["a.txt", "b.txt", "c.txt", "x.txt"];
const OPEN_ABX: [&str; 3] = ["a.txt", "b.txt", "x.txt"];
const OPEN_ABC: [&str; 3] = ["a.txt", "b.txt", "c.txt"];
const OPEN_ABCD: [&str; 4] = ["a.txt", "b.txt", "c.txt", "d.txt"];
const CYCLE_FILES: [(&str, &str); 4] = [
    ("a.txt", "A\n"),
    ("b.txt", "B\n"),
    ("c.txt", "C\n"),
    ("z.txt", "Z\n"),
];

/// One file travelling: x -> a -> b -> c (a and b are gone afterwards, c holds x).
fn ops_chain(root: &Path) -> Vec<Ev> {
    vec![
        mv(root, "x.txt", "a.txt"),
        mv(root, "a.txt", "b.txt"),
        mv(root, "b.txt", "c.txt"),
    ]
}

/// Every file moves one step and the end is free: c -> d first, then b -> c, a -> b, x -> a.
fn ops_chain_free_end(root: &Path) -> Vec<Ev> {
    vec![
        mv(root, "c.txt", "d.txt"),
        mv(root, "b.txt", "c.txt"),
        mv(root, "a.txt", "b.txt"),
        mv(root, "x.txt", "a.txt"),
    ]
}

fn ops_swap_ab(root: &Path) -> Vec<Ev> {
    swap_disk(root, "a.txt", "b.txt", "t.txt")
}

fn ops_chain_into_swap(root: &Path) -> Vec<Ev> {
    mv(root, "x.txt", "a.txt");
    swap_disk(root, "a.txt", "b.txt", "t.txt");
    vec![
        ev(root, "x.txt", "a.txt"),
        ev(root, "a.txt", "b.txt"),
        ev(root, "b.txt", "a.txt"),
    ]
}

/// Disk: a -> t, c -> a, b -> c, t -> b (a holds C, b holds A, c holds B); the coalesced
/// events are the three-way cycle a -> b -> c -> a.
fn ops_cycle3(root: &Path) -> Vec<Ev> {
    mv(root, "a.txt", "t.txt");
    mv(root, "c.txt", "a.txt");
    mv(root, "b.txt", "c.txt");
    mv(root, "t.txt", "b.txt");
    vec![
        ev(root, "a.txt", "b.txt"),
        ev(root, "b.txt", "c.txt"),
        ev(root, "c.txt", "a.txt"),
    ]
}

fn ops_cycle4(root: &Path) -> Vec<Ev> {
    mv(root, "a.txt", "t.txt");
    mv(root, "d.txt", "a.txt");
    mv(root, "c.txt", "d.txt");
    mv(root, "b.txt", "c.txt");
    mv(root, "t.txt", "b.txt");
    vec![
        ev(root, "a.txt", "b.txt"),
        ev(root, "b.txt", "c.txt"),
        ev(root, "c.txt", "d.txt"),
        ev(root, "d.txt", "a.txt"),
    ]
}

fn ops_two_swaps(root: &Path) -> Vec<Ev> {
    let mut events = swap_disk(root, "a.txt", "b.txt", "t1.txt");
    events.extend(swap_disk(root, "c.txt", "d.txt", "t2.txt"));
    events
}

fn ops_folder_swap(root: &Path) -> Vec<Ev> {
    mv(root, "sub", "t");
    mv(root, "other", "sub");
    mv(root, "t", "other");
    vec![ev(root, "sub", "other"), ev(root, "other", "sub")]
}

fn ops_cycle3_then_arrival_on_a(root: &Path) -> Vec<Ev> {
    let mut events = ops_cycle3(root);
    events.push(mv(root, "z.txt", "a.txt"));
    events
}

fn ops_cycle3_then_arrival_on_b(root: &Path) -> Vec<Ev> {
    let mut events = ops_cycle3(root);
    events.push(mv(root, "z.txt", "b.txt"));
    events
}

/// Disk: r -> p, p -> x, p (re-created) -> x again, x -> q, then a swap of a and b; the
/// events in disk order. The two carries of `p` are both blocked by the document at `x`.
fn ops_cross_edge(root: &Path) -> Vec<Ev> {
    mv(root, "r.txt", "p.txt");
    mv(root, "p.txt", "x.txt");
    write(root, "p.txt", "P2\n");
    mv(root, "p.txt", "x.txt");
    mv(root, "x.txt", "q.txt");
    let swap = swap_disk(root, "a.txt", "b.txt", "t.txt");
    let mut events = vec![
        ev(root, "r.txt", "p.txt"),
        ev(root, "p.txt", "x.txt"),
        ev(root, "p.txt", "x.txt"),
        ev(root, "x.txt", "q.txt"),
    ];
    events.extend(swap);
    events
}

const CROSS_EDGE_FILES: [(&str, &str); 6] = [
    ("r.txt", "R\n"),
    ("p.txt", "P\n"),
    ("x.txt", "X\n"),
    ("q.txt", "Q\n"),
    ("a.txt", "A\n"),
    ("b.txt", "B\n"),
];
const CROSS_EDGE_OPEN: [&str; 6] = ["r.txt", "p.txt", "x.txt", "q.txt", "a.txt", "b.txt"];
const SWAP_LAND: [(&str, &str); 2] = [("a.txt", "b.txt"), ("b.txt", "a.txt")];

struct Scenario {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    open: &'static [&'static str],
    ops: fn(&Path) -> Vec<Ev>,
    land: &'static [(&'static str, &'static str)],
}

fn run_chunked(o: &Proj, events: &[Ev], lead: usize) -> (Vec<AppEvent>, usize) {
    let mut queued = fillers(&o.root, "w82-fill-a-", 0, 256 - lead);
    queued.extend(events.iter().cloned());
    while queued.len() < 257 {
        let n = queued.len();
        queued.extend(fillers(&o.root, "w82-fill-b-", n, 1));
    }
    queue(&o.app, o.p, &queued);
    let mut polls = 0usize;
    let mut out = Vec::new();
    while seam::pending_len(&o.app, o.p) > 0 {
        polls += 1;
        out.extend(o.app.poll_events(Duration::from_millis(20)));
    }
    out.extend(drain(&o.app, 700));
    (out, polls)
}

fn run_scenario(
    failures: &mut Vec<String>,
    sc: &Scenario,
    order: &[usize],
    chunk: Option<usize>,
    suffix: &str,
) {
    let o = open_project(sc.name, sc.files);
    seam82::take_watcher(&o.app, o.p);
    let mut handles: Vec<(&str, DocHandle)> = Vec::new();
    for rel in sc.open {
        handles.push((rel, open_doc(&o, rel, None)));
    }
    let _ = drain(&o.app, 300);
    let events = (sc.ops)(&o.root);
    let events: Vec<Ev> = order.iter().map(|&i| events[i].clone()).collect();
    let (out, polls) = match chunk {
        None => (inject(&o.app, o.p, &events), 0),
        Some(lead) => run_chunked(&o, &events, lead),
    };
    let docs: Vec<DocHandle> = handles.iter().map(|(_, doc)| *doc).collect();
    let bad = violations(&o, &docs);
    let mut landing = Vec::new();
    for (rel, at) in sc.land {
        let doc = handles
            .iter()
            .find(|(opened, _)| *opened == *rel)
            .map(|(_, doc)| *doc)
            .expect("landed doc opened");
        let s = snap(&o.app, doc);
        let want = o.root.join(at);
        if !(s.path == want && s.view == ConflictView::Clean && s.text == disk_text(&want)) {
            landing.push(format!("{rel} not on {}: {}", at, show(&s, &o.root)));
        }
    }
    let label = format!(
        "{}-order{:?}{}{suffix}",
        sc.name,
        order,
        chunk.map(|lead| format!("-chunk{lead}")).unwrap_or_default()
    );
    check(
        failures,
        &label,
        bad.is_empty() && landing.is_empty(),
        format!(
            "events={:?} polls={polls} bad={bad:?} landing={landing:?} docs={} events_out=[{}]",
            events
                .iter()
                .map(|e| (
                    relp(&e.1, &o.root),
                    e.2.as_ref().map(|p| relp(p, &o.root))
                ))
                .collect::<Vec<_>>(),
            docs_report(&o, &docs),
            texts_of(&out)
        ),
    );
    close(&o);
}

fn perms3() -> Vec<Vec<usize>> {
    vec![
        vec![0, 1, 2],
        vec![0, 2, 1],
        vec![1, 0, 2],
        vec![1, 2, 0],
        vec![2, 0, 1],
        vec![2, 1, 0],
    ]
}

fn orders4() -> Vec<Vec<usize>> {
    vec![
        vec![0, 1, 2, 3],
        vec![3, 2, 1, 0],
        vec![1, 2, 3, 0],
        vec![2, 3, 0, 1],
        vec![3, 0, 1, 2],
        vec![0, 2, 1, 3],
        vec![3, 1, 0, 2],
    ]
}

fn admission(failures: &mut Vec<String>) {
    let chain_blocked = Scenario {
        name: "w82a-a-travelling-file-through-open-documents-onto-a-blocked-end-admits-nothing-and-keeps-the-invariants",
        files: &A_B_C_D_X,
        open: &OPEN_ABCX,
        ops: ops_chain,
        land: &[],
    };
    let chain_free = Scenario {
        name: "w82a-a-chain-with-a-free-end-flows-pass-by-pass",
        files: &A_B_C_D_X,
        open: &OPEN_ABX,
        ops: ops_chain_free_end,
        land: &[("x.txt", "a.txt"), ("a.txt", "b.txt"), ("b.txt", "c.txt")],
    };
    let swap = Scenario {
        name: "w82a-a-swap-with-both-documents-open-is-admitted-as-a-cycle",
        files: &A_B_C_D_X,
        open: &OPEN_ABX,
        ops: ops_swap_ab,
        land: &SWAP_LAND,
    };
    let chain_into_swap = Scenario {
        name: "w82a-a-chain-into-a-swap-admits-the-swap-and-blocks-the-head",
        files: &A_B_C_D_X,
        open: &OPEN_ABX,
        ops: ops_chain_into_swap,
        land: &SWAP_LAND,
    };
    let cycle3 = Scenario {
        name: "w82a-a-three-way-cycle-with-every-document-open-keeps-each-on-its-own-file",
        files: &[("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")],
        open: &OPEN_ABC,
        ops: ops_cycle3,
        land: &[("a.txt", "b.txt"), ("b.txt", "c.txt"), ("c.txt", "a.txt")],
    };
    let cycle4 = Scenario {
        name: "w82a-a-four-way-cycle-with-every-document-open-keeps-each-on-its-own-file",
        files: &A_B_C_D_X,
        open: &OPEN_ABCD,
        ops: ops_cycle4,
        land: &[
            ("a.txt", "b.txt"),
            ("b.txt", "c.txt"),
            ("c.txt", "d.txt"),
            ("d.txt", "a.txt"),
        ],
    };
    let two_swaps = Scenario {
        name: "w82a-two-disjoint-swaps-in-one-batch-are-both-admitted",
        files: &A_B_C_D_X,
        open: &OPEN_ABCD,
        ops: ops_two_swaps,
        land: &[
            ("a.txt", "b.txt"),
            ("b.txt", "a.txt"),
            ("c.txt", "d.txt"),
            ("d.txt", "c.txt"),
        ],
    };
    let folder_swap = Scenario {
        name: "w82a-a-folder-swap-with-same-named-files-open-keeps-each-document-on-its-own-file",
        files: &[("sub/f.txt", "F1\n"), ("other/f.txt", "F2\n")],
        open: &["sub/f.txt", "other/f.txt"],
        ops: ops_folder_swap,
        land: &[("sub/f.txt", "other/f.txt"), ("other/f.txt", "sub/f.txt")],
    };
    let cycle3_arrival_a = Scenario {
        name: "w82a-a-closed-chain-with-a-second-arrival-on-one-of-its-links-target-admits-the-chain-and-blocks-the-arrival-a",
        files: &CYCLE_FILES,
        open: &["a.txt", "b.txt", "c.txt", "z.txt"],
        ops: ops_cycle3_then_arrival_on_a,
        land: &[("a.txt", "b.txt"), ("b.txt", "c.txt"), ("c.txt", "a.txt")],
    };
    let cycle3_arrival_b = Scenario {
        name: "w82a-a-closed-chain-with-a-second-arrival-on-one-of-its-links-target-admits-the-chain-and-blocks-the-arrival-b",
        files: &CYCLE_FILES,
        open: &["a.txt", "b.txt", "c.txt", "z.txt"],
        ops: ops_cycle3_then_arrival_on_b,
        land: &[("a.txt", "b.txt"), ("b.txt", "c.txt"), ("c.txt", "a.txt")],
    };
    for order in perms3() {
        run_scenario(failures, &chain_blocked, &order, None, "");
        run_scenario(failures, &cycle3, &order, None, "");
        run_scenario(failures, &chain_into_swap, &order, None, "");
    }
    for order in orders4() {
        run_scenario(failures, &chain_free, &order, None, "");
        run_scenario(failures, &cycle4, &order, None, "");
        run_scenario(failures, &two_swaps, &order, None, "");
        run_scenario(failures, &cycle3_arrival_a, &order, None, "");
        run_scenario(failures, &cycle3_arrival_b, &order, None, "");
    }
    for order in [[0, 1], [1, 0]] {
        run_scenario(failures, &swap, &order, None, "");
        run_scenario(failures, &folder_swap, &order, None, "");
    }
    for lead in 0..=3usize {
        run_scenario(failures, &chain_blocked, &[0, 1, 2], Some(lead), "");
        run_scenario(failures, &cycle3, &[0, 1, 2], Some(lead), "");
        run_scenario(failures, &chain_into_swap, &[0, 1, 2], Some(lead), "");
    }
    for lead in 0..=4usize {
        run_scenario(failures, &chain_free, &[0, 1, 2, 3], Some(lead), "");
        run_scenario(failures, &cycle4, &[0, 1, 2, 3], Some(lead), "");
        run_scenario(failures, &two_swaps, &[0, 1, 2, 3], Some(lead), "");
        run_scenario(failures, &cycle3_arrival_a, &[0, 1, 2, 3], Some(lead), "");
        run_scenario(failures, &cycle3_arrival_b, &[0, 1, 2, 3], Some(lead), "");
    }
    for lead in 0..=2usize {
        run_scenario(failures, &swap, &[0, 1], Some(lead), "");
        run_scenario(failures, &folder_swap, &[0, 1], Some(lead), "");
    }
    admission_dirty(failures);
    deleted_document_at_the_target(failures);
    cross_edge(failures);
    cross_edge_search(failures);
    admission_real_watcher(failures);
}

fn admission_dirty(failures: &mut Vec<String>) {
    for (dirty_a, dirty_b) in [(true, true), (true, false), (false, true)] {
        let o = open_project(
            &format!("w82a-swap-dirty-{dirty_a}-{dirty_b}"),
            &A_B_C_D_X,
        );
        let a = open_doc(&o, "a.txt", dirty_a.then_some("A\nUSER A\n"));
    seam82::take_watcher(&o.app, o.p);
        let b = open_doc(&o, "b.txt", dirty_b.then_some("B\nUSER B\n"));
        let _ = drain(&o.app, 300);
        let events = ops_swap_ab(&o.root);
        let out = inject(&o.app, o.p, &events);
        let (sa, sb) = (snap(&o.app, a), snap(&o.app, b));
        let ok = sa.path == o.root.join("b.txt")
            && sb.path == o.root.join("a.txt")
            && sa.dirty == dirty_a
            && sb.dirty == dirty_b
            && sa.view == ConflictView::Clean
            && sb.view == ConflictView::Clean
            && sa.text == if dirty_a { "A\nUSER A\n" } else { "A\n" }
            && sb.text == if dirty_b { "B\nUSER B\n" } else { "B\n" };
        check(
            failures,
            &format!("w82a-a-swap-with-a-dirty-document-keeps-each-document-on-its-own-file-with-its-text-dirty{dirty_a}{dirty_b}"),
            ok && violations(&o, &[a, b]).is_empty(),
            format!(
                "a={} b={} events=[{}]",
                show(&sa, &o.root),
                show(&sb, &o.root),
                texts_of(&out)
            ),
        );
        close(&o);
    }
}

fn deleted_document_at_the_target(failures: &mut Vec<String>) {
    let o = open_project(
        "w82a-deleted-document-at-the-target",
        &[("a.txt", "A\n"), ("x.txt", "X\n")],
    );
    let (pa, px) = (o.root.join("a.txt"), o.root.join("x.txt"));
    seam82::take_watcher(&o.app, o.p);
    let a = open_doc(&o, "a.txt", None);
    let x = open_doc(&o, "x.txt", None);
    std::fs::remove_file(&pa).unwrap();
    let first = inject(&o.app, o.p, &[removed(&pa)]);
    assert_eq!(offers_in(&first, a), 1, "fixture: the first offer");
    std::fs::rename(&px, &pa).unwrap();
    let out = inject(&o.app, o.p, &[renamed(&px, &pa)]);
    let (sa, sx) = (snap(&o.app, a), snap(&o.app, x));
    check(
        failures,
        "w82a-a-rename-onto-the-path-of-a-document-deleted-on-disk-is-blocked-the-document-reloads-and-the-source-is-surfaced",
        sa.path == pa
            && !sa.deleted
            && sa.view == ConflictView::Clean
            && sa.text == "X\n"
            && sx.path == px
            && sx.view == ConflictView::DeletedOnDisk
            && candidates_in(&out, x) == vec![vec!["a.txt".to_string()]]
            && violations(&o, &[a, x]).is_empty(),
        format!(
            "a={} x={} events=[{}]",
            show(&sa, &o.root),
            show(&sx, &o.root),
            texts_of(&out)
        ),
    );
    close(&o);
}

/// The chain search and the batch, on one project each.
fn cross_edge_batch(failures: &mut Vec<String>, events_of: fn(&Path) -> Vec<Ev>, order: &[usize], tag: &str) {
    let o = open_project(&format!("w82a-cross-edge-{tag}"), &CROSS_EDGE_FILES);
    seam82::take_watcher(&o.app, o.p);
    let mut handles: Vec<(&str, DocHandle)> = Vec::new();
    for rel in CROSS_EDGE_OPEN {
        handles.push((rel, open_doc(&o, rel, None)));
    }
    let _ = drain(&o.app, 300);
    let events = events_of(&o.root);
    let ordered: Vec<Ev> = order.iter().map(|&i| events[i].clone()).collect();
    let docs: Vec<DocHandle> = handles.iter().map(|(_, doc)| *doc).collect();
    let out = inject(&o.app, o.p, &ordered);
    let bad = violations(&o, &docs);
    let mut landing = Vec::new();
    for (rel, at) in SWAP_LAND {
        let rel: &str = rel;
        let doc = handles
            .iter()
            .find(|(opened, _)| *opened == rel)
            .map(|(_, doc)| *doc)
            .expect("landed doc opened");
        let s = snap(&o.app, doc);
        let want = o.root.join(at);
        if !(s.path == want && s.view == ConflictView::Clean && s.text == disk_text(&want)) {
            landing.push(format!("{rel} not on {}: {}", at, show(&s, &o.root)));
        }
    }
    check(
        failures,
        &format!("w82a-a-swap-in-a-batch-whose-earlier-renames-include-a-document-carried-twice-is-still-admitted-{tag}"),
        bad.is_empty() && landing.is_empty(),
        format!(
            "order={order:?} events={:?} bad={bad:?} landing={landing:?} docs={} events_out=[{}]",
            ordered
                .iter()
                .map(|e| (relp(&e.1, &o.root), e.2.as_ref().map(|p| relp(p, &o.root))))
                .collect::<Vec<_>>(),
            docs_report(&o, &docs),
            texts_of(&out)
        ),
    );
    close(&o);
}

/// The same disk operations without the re-created `p` (one carry of `p`): the control.
fn ops_cross_edge_single(root: &Path) -> Vec<Ev> {
    mv(root, "r.txt", "p.txt");
    mv(root, "p.txt", "x.txt");
    mv(root, "x.txt", "q.txt");
    let swap = swap_disk(root, "a.txt", "b.txt", "t.txt");
    let mut events = vec![
        ev(root, "r.txt", "p.txt"),
        ev(root, "p.txt", "x.txt"),
        ev(root, "x.txt", "q.txt"),
    ];
    events.extend(swap);
    events
}

fn cross_edge(failures: &mut Vec<String>) {
    cross_edge_batch(failures, ops_cross_edge, &[0, 1, 2, 3, 4, 5], "disk-order");
    cross_edge_batch(failures, ops_cross_edge_single, &[0, 1, 2, 3, 4], "control-single-carry");
    cross_edge_batch(failures, ops_cross_edge, &[4, 5, 0, 1, 2, 3], "control-swap-first");
}

/// What the real watcher delivers for a folder swap through a temporary name, on a
/// watcher of its own (the shapes the app then admits or blocks).
fn real_watcher_delivery(failures: &mut Vec<String>, label: &str, files: &[(&str, &str)], ops: fn(&Path)) -> Vec<String> {
    let fx = fixture(&format!("w82a-delivery-{label}"));
    for (rel, text) in files {
        write(&fx.root, rel, text);
    }
    let mut w = watch_seam::Watcher::new(&fx.root, &[]).expect("watcher");
    std::thread::sleep(Duration::from_millis(400));
    let _ = w.poll();
    ops(&fx.root);
    let deadline = Instant::now() + Duration::from_millis(1800);
    let mut batches = Vec::new();
    while Instant::now() < deadline {
        if let Ok(Some(watch_seam::WatchEvent::Batch(events))) = w.poll() {
            if !events.is_empty() {
                batches.push(format!(
                    "[{}]",
                    events
                        .iter()
                        .map(|e| format!(
                            "{:?}{}{}",
                            e.kind,
                            relp(&e.path, &fx.root),
                            e.old_path
                                .as_ref()
                                .map(|p| format!(" <- {}", relp(p, &fx.root)))
                                .unwrap_or_default()
                        ))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_dir_all(&fx.base);
    batches
}

fn folder_swap_ops(root: &Path) {
    std::fs::rename(root.join("sub"), root.join("t")).unwrap();
    std::fs::rename(root.join("other"), root.join("sub")).unwrap();
    std::fs::rename(root.join("t"), root.join("other")).unwrap();
}

fn file_swap_ops(root: &Path) {
    std::fs::rename(root.join("a.txt"), root.join("t")).unwrap();
    std::fs::rename(root.join("b.txt"), root.join("a.txt")).unwrap();
    std::fs::rename(root.join("t"), root.join("b.txt")).unwrap();
}

fn admission_real_watcher(failures: &mut Vec<String>) {
    let mut own = 0usize;
    let mut split = 0usize;
    let mut samples = Vec::new();
    for run in 0..8usize {
        let delivery = real_watcher_delivery(
            failures,
            &format!("folder-swap-{run}"),
            &[("sub/f.txt", "F1\n"), ("other/f.txt", "F2\n")],
            folder_swap_ops,
        );
        let one = delivery.len() == 1 && delivery[0].matches("Renamed").count() == 2;
        if !one {
            split += 1;
        }
        samples.push(format!("{delivery:?}"));
        let o = open_project(
            &format!("w82a-real-folder-swap-{run}"),
            &[("sub/f.txt", "F1\n"), ("other/f.txt", "F2\n")],
        );
        let f = open_doc(&o, "sub/f.txt", None);
        let g = open_doc(&o, "other/f.txt", None);
        let _ = drain(&o.app, 300);
        folder_swap_ops(&o.root);
        let out = drain(&o.app, 1800);
        let (sf, sg) = (snap(&o.app, f), snap(&o.app, g));
        let on_own = sf.path == o.root.join("other/f.txt") && sg.path == o.root.join("sub/f.txt");
        own += usize::from(on_own);
        let bad = violations(&o, &[f, g]);
        info(
            &format!("w82a-real-watcher-folder-swap-with-same-named-files-open-run{run}"),
            format!(
                "own_files={on_own} bad={bad:?} f={} g={} events=[{}]",
                show(&sf, &o.root),
                show(&sg, &o.root),
                texts_of(&out)
            ),
        );
        check(
            failures,
            &format!("w82a-a-real-watcher-folder-swap-with-same-named-files-open-keeps-the-invariants-whatever-the-coalescer-delivers-run{run}"),
            bad.is_empty(),
            format!("own_files={on_own} docs={}", docs_report(&o, &[f, g])),
        );
        close(&o);
    }
    info(
        "w82a-real-watcher-delivery-of-a-folder-swap-through-a-temporary-name-8-runs",
        format!("one_batch_admitted={own} split_or_other={split} deliveries={samples:?}"),
    );
    let delivery = real_watcher_delivery(
        failures,
        "file-swap",
        &[("a.txt", "A\n"), ("b.txt", "B\n")],
        file_swap_ops,
    );
    info(
        "w82a-real-watcher-delivery-of-a-file-swap-through-a-temporary-name",
        format!("batches={delivery:?}"),
    );
    let o = open_project("w82a-real-file-swap", &[("a.txt", "A\n"), ("b.txt", "B\n")]);
    let a = open_doc(&o, "a.txt", None);
    let b = open_doc(&o, "b.txt", None);
    let _ = drain(&o.app, 300);
    file_swap_ops(&o.root);
    let out = drain(&o.app, 1800);
    let (sa, sb) = (snap(&o.app, a), snap(&o.app, b));
    let own_files = sa.path == o.root.join("b.txt") && sb.path == o.root.join("a.txt");
    info(
        "w82a-real-watcher-file-swap-both-open",
        format!(
            "own_files={own_files} a={} b={} events=[{}]",
            show(&sa, &o.root),
            show(&sb, &o.root),
            texts_of(&out)
        ),
    );
    check(
        failures,
        "w82a-a-real-watcher-file-swap-with-both-documents-open-keeps-the-invariants-whatever-the-coalescer-delivers",
        violations(&o, &[a, b]).is_empty(),
        format!("own_files={own_files} docs={}", docs_report(&o, &[a, b])),
    );
    close(&o);

    let o = open_project(
        "w82a-real-chain-into-swap",
        &[("a.txt", "A\n"), ("b.txt", "B\n"), ("x.txt", "X\n")],
    );
    let a = open_doc(&o, "a.txt", None);
    let b = open_doc(&o, "b.txt", None);
    let x = open_doc(&o, "x.txt", None);
    let _ = drain(&o.app, 300);
    std::fs::rename(o.root.join("x.txt"), o.root.join("a.txt")).unwrap();
    std::fs::rename(o.root.join("a.txt"), o.root.join("t")).unwrap();
    std::fs::rename(o.root.join("b.txt"), o.root.join("a.txt")).unwrap();
    std::fs::rename(o.root.join("t"), o.root.join("b.txt")).unwrap();
    let out = drain(&o.app, 1800);
    check(
        failures,
        "w82a-a-real-watcher-chain-into-a-swap-keeps-the-invariants-whatever-the-coalescer-delivers",
        violations(&o, &[a, b, x]).is_empty(),
        format!(
            "docs={} events=[{}]",
            docs_report(&o, &[a, b, x]),
            texts_of(&out)
        ),
    );
    close(&o);
}

/// The chain search alone, on a fresh project: the closed chain it finds for the batch.
fn cross_edge_search(failures: &mut Vec<String>) {
    let o = open_project("w82a-cross-edge-search", &CROSS_EDGE_FILES);
    seam82::take_watcher(&o.app, o.p);
    for rel in CROSS_EDGE_OPEN {
        let _ = open_doc(&o, rel, None);
    }
    let _ = drain(&o.app, 300);
    let events: Vec<Ev> = ops_cross_edge(&o.root)
        .into_iter()
        .map(|(kind, to, from)| (kind, to, from))
        .collect();
    let (pending, cycle, announced) = seam82poll::chain_search_app(&o.app, o.p, &events);
    let cycle_text = cycle
        .as_deref()
        .map(|links| {
            links
                .iter()
                .map(|(index, pre, new_path, occupant)| {
                    format!(
                        "#{index}: {} -> {} (occupant {})",
                        relp(pre, &o.root),
                        relp(new_path, &o.root),
                        occupant.map(|d| d.as_u64()).map(|n| n.to_string()).unwrap_or("-".into())
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|| "none".into());
    let finds_swap = cycle.as_ref().is_some_and(|links| {
        links
            .iter()
            .any(|(_, pre, _, _)| relp(pre, &o.root) == "a.txt")
            && links
                .iter()
                .any(|(_, pre, _, _)| relp(pre, &o.root) == "b.txt")
    });
    check(
        failures,
        "w82a-the-chain-search-finds-the-closed-chain-in-a-batch-whose-earlier-renames-include-a-document-carried-twice",
        pending == 6 && finds_swap,
        format!(
            "pending_before_settle={pending} announced_events={announced} cycle=[{cycle_text}] events={:?}",
            events
                .iter()
                .map(|e| (relp(&e.1, &o.root), e.2.as_ref().map(|p| relp(p, &o.root))))
                .collect::<Vec<_>>()
        ),
    );
    close(&o);
}

// ---------------------------------------------------------------------------
// (b) the batch-end release (`release_collisions`), reached through the seam
// ---------------------------------------------------------------------------

fn carry_and_end(o: &Proj, carries: &[(DocHandle, PathBuf, PathBuf)]) -> Vec<AppEvent> {
    seam82poll::carry_onto_and_end(&o.app, o.p, carries)
}

fn at(o: &Proj, rel: &str) -> PathBuf {
    o.root.join(rel)
}

/// `open_document` at a path a deleted-in-place document still names: over many projects (the
/// documents' map iterates in a per-process hash order) it must always return the live keeper.
fn open_at_deleted_in_place(failures: &mut Vec<String>) {
    let mut wrong = 0usize;
    let mut seen = Vec::new();
    for i in 0..16usize {
        let o = open_project(
            &format!("w82b-open-at-deleted-in-place-{i}"),
            &[("p.txt", "X\n"), ("o.txt", "Y\n"), ("k.txt", "W\n")],
        );
        let (pp, po, pk) = (at(&o, "p.txt"), at(&o, "o.txt"), at(&o, "k.txt"));
        let x = open_doc(&o, "p.txt", None);
        let y = open_doc(&o, "o.txt", None);
        let w = open_doc(&o, "k.txt", None);
        let _ = drain(&o.app, 200);
        carry_and_end(
            &o,
            &[
                (y, po.clone(), pp.clone()),
                (w, pk.clone(), po.clone()),
            ],
        );
        let sy = snap(&o.app, y);
        assert!(detached_from(&sy, &pp), "fixture: detached under its keeper");
        let opened = o.app.open_document(o.p, &pp).map(|d| d.as_u64());
        if opened != Ok(x.as_u64()) {
            wrong += 1;
        }
        seen.push(opened.ok().map(|id| if id == x.as_u64() { "x" } else { "y" }).unwrap_or("?"));
        close(&o);
    }
    check(
        failures,
        "w82b-open-document-at-a-path-holding-a-deleted-in-place-document-always-returns-the-live-keeper",
        wrong == 0,
        format!("projects=16 returned_the_deleted_in_place_document={wrong} order={seen:?}"),
    );
}

fn release(failures: &mut Vec<String>) {
    let o = open_project(
        "w82b-release-origin-held",
        &[("p.txt", "X\n"), ("o.txt", "Y\n"), ("k.txt", "W\n")],
    );
    let (pp, po, pk) = (at(&o, "p.txt"), at(&o, "o.txt"), at(&o, "k.txt"));
    let x = open_doc(&o, "p.txt", None);
    let y = open_doc(&o, "o.txt", None);
    let w = open_doc(&o, "k.txt", None);
    let _ = drain(&o.app, 300);
    let out = carry_and_end(
        &o,
        &[
            (y, po.clone(), pp.clone()),
            (w, pk.clone(), po.clone()),
        ],
    );
    let (sx, sy, sw) = (snap(&o.app, x), snap(&o.app, y), snap(&o.app, w));
    let live_at_p = seam82::live_docs_at(&o.app, o.p, &pp);
    let save = o.app.save_document(y).map(|_| ()).map_err(|e| e.code);
    check(
        failures,
        "w82b-a-loser-whose-origin-a-later-arrival-holds-is-marked-deleted-in-place-keeps-no-live-share-and-cannot-save",
        live_at_p == 1
            && detached_from(&sy, &pp)
            && sx.path == pp
            && !sx.deleted
            && sx.view == ConflictView::Clean
            && sx.text == "X\n"
            && sw.path == po
            && !sw.deleted
            && sw.view == ConflictView::Clean
            && sw.text == "Y\n"
            && save == Err(ErrorCode::Conflict)
            && disk_text(&pp) == "X\n",
        format!(
            "live_at_p={live_at_p} x={} y={} w={} save={save:?} events=[{}]",
            show(&sx, &o.root),
            show(&sy, &o.root),
            show(&sw, &o.root),
            texts_of(&out)
        ),
    );
    let release_offers = offers_in(&out, y);
    let release_rescans = rescans_in(&out);
    let reconciled = o.app.reconcile_moves().map_err(|e| e.code);
    let echo = drain(&o.app, 400);
    let sy2 = snap(&o.app, y);
    let sx2 = snap(&o.app, x);
    let live_after = seam82::live_docs_at(&o.app, o.p, &pp);
    check(
        failures,
        "w82b-reconcile-moves-leaves-a-document-marked-deleted-in-place-deleted-while-the-keeper-holds-the-path",
        live_after == 1
            && detached_from(&sy2, &pp)
            && sy2.text == "Y\n"
            && sx2.text == "X\n"
            && seam82::docs_at_with_deleted(&o.app, o.p, &pp) == vec![(x, false)],
        format!(
            "release_offers={release_offers} release_rescans={release_rescans} reconcile={reconciled:?} live_at_p={live_after} at_p={:?} y={} x={} echo=[{}]",
            seam82::docs_at_with_deleted(&o.app, o.p, &pp),
            show(&sy2, &o.root),
            show(&sx2, &o.root),
            texts_of(&echo)
        ),
    );
    close(&o);

    let o = open_project(
        "w82b-release-origin-free",
        &[("p.txt", "X\n"), ("o.txt", "Y\n")],
    );
    let (pp, po) = (at(&o, "p.txt"), at(&o, "o.txt"));
    let x = open_doc(&o, "p.txt", None);
    let y = open_doc(&o, "o.txt", None);
    let _ = drain(&o.app, 300);
    let out = carry_and_end(&o, &[(y, po.clone(), pp.clone())]);
    let (sx, sy) = (snap(&o.app, x), snap(&o.app, y));
    let back = sy.path == po
        && !sy.deleted
        && sy.view == ConflictView::Clean
        && sy.text == "Y\n"
        && sx.path == pp
        && sx.view == ConflictView::Clean
        && sx.text == "X\n"
        && seam82::live_docs_at(&o.app, o.p, &pp) == 1
        && seam82::live_docs_at(&o.app, o.p, &po) == 1
        && out
            .iter()
            .any(|e| matches!(e, AppEvent::FileChanged { path, .. } if *path == pp));
    let reconciled = o.app.reconcile_moves().map_err(|e| e.code);
    let sy2 = snap(&o.app, y);
    check(
        failures,
        "w82b-a-loser-whose-origin-is-free-returns-to-it-clean",
        back
            && sy2.path == po
            && sy2.view == ConflictView::Clean
            && sy2.text == "Y\n"
            && reconciled == Ok(0)
            && violations(&o, &[x, y]).is_empty(),
        format!(
            "x={} y={} after_reconcile={} reconcile={reconciled:?} events=[{}]",
            show(&sx, &o.root),
            show(&sy, &o.root),
            show(&sy2, &o.root),
            texts_of(&out)
        ),
    );
    close(&o);

    for (tag, first, keeper, keeper_text, returned, returned_text) in [
        ("earliest-arrival-keeps-when-no-file-matches", "y", "y", "OTHER\n", "w", "W\n"),
        ("reversed-arrivals", "w", "w", "OTHER\n", "y", "Y\n"),
    ] {
        let o = open_project(
            &format!("w82b-release-{tag}"),
            &[("p.txt", "OTHER\n"), ("o.txt", "Y\n"), ("k.txt", "W\n")],
        );
        let (pp, po, pk) = (at(&o, "p.txt"), at(&o, "o.txt"), at(&o, "k.txt"));
        let y = open_doc(&o, "o.txt", None);
        let w = open_doc(&o, "k.txt", None);
        let _ = drain(&o.app, 300);
        let carries: Vec<(DocHandle, PathBuf, PathBuf)> = if first == "y" {
            vec![(y, po.clone(), pp.clone()), (w, pk.clone(), pp.clone())]
        } else {
            vec![(w, pk.clone(), pp.clone()), (y, po.clone(), pp.clone())]
        };
        let out = carry_and_end(&o, &carries);
        let (sy, sw) = (snap(&o.app, y), snap(&o.app, w));
        let (sk, sr) = if keeper == "y" { (sy.clone(), sw.clone()) } else { (sw.clone(), sy.clone()) };
        let (origin, origin_text) = if returned == "w" { (pk.clone(), "W\n") } else { (po.clone(), "Y\n") };
        let ok = sk.path == pp
            && !sk.deleted
            && sk.view == ConflictView::Clean
            && sk.text == keeper_text
            && sr.path == origin
            && !sr.deleted
            && sr.view == ConflictView::Clean
            && sr.text == origin_text
            && seam82::live_docs_at(&o.app, o.p, &pp) == 1
            && violations(&o, &[y, w]).is_empty();
        check(
            failures,
            &format!("w82b-two-carry-arrivals-on-a-path-whose-file-matches-neither-the-{tag}"),
            ok,
            format!(
                "y={} w={} events=[{}]",
                show(&sy, &o.root),
                show(&sw, &o.root),
                texts_of(&out)
            ),
        );
        close(&o);
    }

    for (tag, file_p) in [("file-owner-keeps", "X\n"), ("the-document-the-batch-did-not-carry-keeps", "OTHER\n")] {
        let o = open_project(
            &format!("w82b-release-{tag}"),
            &[("p.txt", file_p), ("o.txt", "Y\n")],
        );
        let (pp, po) = (at(&o, "p.txt"), at(&o, "o.txt"));
        let x = open_doc(&o, "p.txt", None);
        let y = open_doc(&o, "o.txt", None);
        let _ = drain(&o.app, 300);
        let out = carry_and_end(&o, &[(y, po.clone(), pp.clone())]);
        let (sx, sy) = (snap(&o.app, x), snap(&o.app, y));
        check(
            failures,
            &format!("w82b-a-loser-returns-to-its-origin-when-{tag}"),
            sx.path == pp
                && !sx.deleted
                && sx.view == ConflictView::Clean
                && sx.text == file_p
                && sy.path == po
                && !sy.deleted
                && sy.view == ConflictView::Clean
                && sy.text == "Y\n"
                && seam82::live_docs_at(&o.app, o.p, &pp) == 1
                && violations(&o, &[x, y]).is_empty(),
            format!(
                "x={} y={} events=[{}]",
                show(&sx, &o.root),
                show(&sy, &o.root),
                texts_of(&out)
            ),
        );
        close(&o);
    }
}

// ---------------------------------------------------------------------------
// (c) `rename_file` (W81): deleted siblings, the target during the round trip and
//     during the move, end to end with the editor save shapes
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Editor {
    Vim,
    Emacs,
    VsCode,
    JetBrains,
}

fn editor_shape(root: &Path, f: &Path, text: &str, editor: Editor) {
    let dir = f.parent().unwrap();
    match editor {
        Editor::Vim => {
            std::fs::write(root.join("4913"), "").unwrap();
            std::fs::remove_file(root.join("4913")).unwrap();
            std::fs::rename(f, dir.join("f.txt~")).unwrap();
            std::fs::write(f, text).unwrap();
        }
        Editor::Emacs => {
            std::fs::rename(f, dir.join("f.txt~")).unwrap();
            std::fs::write(dir.join("#f.txt#"), "partial").unwrap();
            std::fs::write(f, text).unwrap();
            std::fs::remove_file(dir.join("#f.txt#")).unwrap();
        }
        Editor::VsCode => {
            std::fs::write(dir.join("f.txt.tmp"), text).unwrap();
            std::fs::rename(dir.join("f.txt.tmp"), f).unwrap();
        }
        Editor::JetBrains => {
            std::fs::rename(f, dir.join("f.txt___jb_old___")).unwrap();
            std::fs::write(dir.join("f.txt___jb_tmp___"), text).unwrap();
            std::fs::rename(dir.join("f.txt___jb_tmp___"), f).unwrap();
        }
    }
}

fn in_ide_rename_then_editor_save(failures: &mut Vec<String>, editor: Editor, dirty: bool) {
    let o = open_project(
        &format!("w82c-in-ide-editor-{editor:?}-{dirty}"),
        &[("d/f.txt", "V1\n"), ("d/other.txt", "O\n")],
    );
    let (d, e) = (at(&o, "d"), at(&o, "e"));
    let f = e.join("f.txt");
    let doc = open_doc(&o, "d/f.txt", dirty.then_some("USER EDITS\n"));
    let _ = drain(&o.app, 300);
    let report = o
        .app
        .rename_file(o.p, &d, &e)
        .map(|r| r.to.map(|p| relp(&p, &o.root)))
        .map_err(|e| (e.code, e.message.clone()));
    let echo = drain(&o.app, 900);
    let mid = snap(&o.app, doc);
    let carried_ok = report == Ok(Some("e".to_string()))
        && mid.path == f
        && mid.view == ConflictView::Clean
        && offers_in(&echo, doc) == 0
        && seam79::shared_paths(&o.app, o.p).is_empty();
    let new_text = match editor {
        Editor::Vim => "VIM\n",
        Editor::Emacs => "EMACS\n",
        Editor::VsCode => "VSCODE\n",
        Editor::JetBrains => "JB\n",
    };
    editor_shape(&o.root, &f, new_text, editor);
    let out = drain(&o.app, 1800);
    let mut s = snap(&o.app, doc);
    let mut final_ok = s.path == f
        && if dirty {
            s.view == ConflictView::ChangedOnDisk && s.text == "USER EDITS\n"
        } else {
            s.view == ConflictView::Clean && s.text == new_text
        };
    let mut saved = None;
    if dirty && s.path == f && s.view == ConflictView::ChangedOnDisk {
        o.app
            .resolve_conflict(doc, ConflictResolution::KeepMine)
            .expect("keep mine");
        saved = Some(
            o.app
                .save_document(doc)
                .map(|r| relp(&r.path, &o.root))
                .map_err(|e| e.code),
        );
        if saved
            .as_ref()
            .is_some_and(|r| matches!(r, Ok(x) if x == "e/f.txt"))
            && disk_text(&f) == "USER EDITS\n"
        {
            final_ok = true;
        }
        let _ = drain(&o.app, 300);
        s = snap(&o.app, doc);
    }
    check(
        failures,
        &format!("w82c-a-document-carried-by-an-in-ide-folder-rename-then-saved-by-{editor:?}-at-the-carried-path-stays-on-it-dirty{dirty}"),
        carried_ok && final_ok && offers_in(&out, doc) == 0 && seam79::shared_paths(&o.app, o.p).is_empty(),
        format!(
            "report={report:?} carried={} after_save={} disk={:?} saved={saved:?} echo=[{}][{}]",
            show(&mid, &o.root),
            show(&s, &o.root),
            disk_text(&f),
            texts_of(&echo),
            texts_of(&out)
        ),
    );
    close(&o);
}

fn in_ide_rename_twice_before_the_echo(failures: &mut Vec<String>) {
    let o = open_project(
        "w82c-in-ide-rename-twice-before-the-echo",
        &[("sub/a.txt", "OLD\n"), ("copy.txt", "OLD\n"), ("sub/b.txt", "B\n")],
    );
    let (sub, sub2, sub3) = (at(&o, "sub"), at(&o, "sub2"), at(&o, "sub3"));
    let a = sub.join("a.txt");
    let doc = open_doc(&o, "sub/a.txt", Some("USER\n"));
    let b = open_doc(&o, "sub/b.txt", None);
    std::fs::remove_file(&a).unwrap();
    let first = inject(&o.app, o.p, &[removed(&a)]);
    assert_eq!(offers_in(&first, doc), 1, "fixture: the first offer");
    o.app
        .resolve_conflict(doc, ConflictResolution::KeepMine)
        .expect("keep mine");
    let _ = drain(&o.app, 500);
    let report = |r: ScodeResult<sapp::RenameReport>| {
        r.map(|r| r.to.map(|p| relp(&p, &o.root)))
            .map_err(|e| (e.code, e.message.clone()))
    };
    let r1 = report(o.app.rename_file(o.p, &sub, &sub2));
    let r2 = report(o.app.rename_file(o.p, &sub2, &sub3));
    let after = snap(&o.app, doc);
    let real_echo = drain(&o.app, 1200);
    let after_real = snap(&o.app, doc);
    let seam_echo = inject(&o.app, o.p, &[renamed(&sub, &sub2), renamed(&sub2, &sub3)]);
    let after_seam = snap(&o.app, doc);
    let sb = snap(&o.app, b);
    let save = o
        .app
        .save_document(doc)
        .map(|r| relp(&r.path, &o.root))
        .map_err(|e| e.code);
    check(
        failures,
        "w82c-two-in-ide-folder-renames-before-the-watchers-echo-carry-a-keepmine-document-with-its-prompt-to-the-final-folder",
        r1 == Ok(Some("sub2".to_string()))
            && r2 == Ok(Some("sub3".to_string()))
            && after.path == sub3.join("a.txt")
            && after.prompt == "dismissed"
            && after.deleted
            && after.consented
            && after.view == ConflictView::Clean
            && after.text == "USER\n"
            && after_real.path == sub3.join("a.txt")
            && after_real.prompt == "dismissed"
            && offers_in(&real_echo, doc) == 0
            && after_seam.prompt == "dismissed"
            && offers_in(&seam_echo, doc) == 0
            && rescans_in(&seam_echo) == 0
            && sb.path == sub3.join("b.txt")
            && sb.view == ConflictView::Clean
            && sb.text == "B\n"
            && save == Ok("sub3/a.txt".to_string())
            && disk_text(&sub3.join("a.txt")) == "USER\n"
            && seam79::shared_paths(&o.app, o.p).is_empty(),
        format!(
            "r1={r1:?} r2={r2:?} after={} after_real_echo={} real_echo_offers={} real_echo_rescans={} after_seam_echo={} b={} save={save:?} real_echo=[{}] seam_echo=[{}]",
            show(&after, &o.root),
            show(&after_real, &o.root),
            offers_in(&real_echo, doc),
            rescans_in(&real_echo),
            show(&after_seam, &o.root),
            show(&sb, &o.root),
            texts_of(&real_echo),
            texts_of(&seam_echo)
        ),
    );
    close(&o);
}

fn open_during_the_move(failures: &mut Vec<String>, folder: bool) {
    let (label, files, source_rel, target_rel, doc_rel, moved_path): (&str, &[(&str, &str)], &str, &str, &str, String) =
        if folder {
            (
                "w82c-open-during-the-move-folder",
                &[("sub/x.txt", "X\n")],
                "sub",
                "sub2",
                "sub/x.txt",
                "sub2/x.txt".to_string(),
            )
        } else {
            (
                "w82c-open-during-the-move-file",
                &[("a.txt", "A\n"), ("b.txt", "OLD B\n")],
                "a.txt",
                "b.txt",
                "a.txt",
                "b.txt".to_string(),
            )
        };
    let o = open_project(label, files);
    let source = at(&o, source_rel);
    let target = at(&o, target_rel);
    let doc = open_doc(&o, doc_rel, None);
    let _ = drain(&o.app, 300);
    let hook = seam82::install_fs_hook(&o.app);
    let app2 = o.app.clone();
    let opener_target = at(&o, &moved_path);
    let project = o.p;
    let (tx, rx) = std::sync::mpsc::channel();
    let armed = hook.on_rename(&source, move || {
        let app = app2.clone();
        let target = opener_target.clone();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let opened = app
                .open_document(project, &target)
                .map(|d| d.as_u64())
                .map_err(|e| e.code);
            let _ = tx.send(opened);
        });
    });
    let renamed = o
        .app
        .rename_file(o.p, &source, &target)
        .map(|r| r.to.map(|p| relp(&p, &o.root)))
        .map_err(|e| (e.code, e.message.clone()));
    let opened = rx.recv_timeout(Duration::from_secs(10));
    let opened_moved = matches!(&opened, Ok(Ok(id)) if *id == doc.as_u64());
    let out = drain(&o.app, 900);
    let s = snap(&o.app, doc);
    let per_path = seam79::docs_per_path(&o.app, o.p);
    check(
        failures,
        &format!("w82c-a-document-opened-at-the-rename-target-while-the-move-runs-lands-on-the-moved-document-and-never-shares-the-path-{}", if folder { "folder" } else { "file" }),
        armed
            && hook.fired() == 1
            && opened_moved
            && renamed == Ok(Some(target_rel.to_string()))
            && s.path == at(&o, &moved_path)
            && s.view == ConflictView::Clean
            && s.text == disk_text(&at(&o, &moved_path))
            && per_path.iter().all(|(_, n)| *n == 1)
            && seam82::live_docs_at(&o.app, o.p, &at(&o, &moved_path)) == 1,
        format!(
            "armed={armed} fired={} renamed={renamed:?} opened={opened:?} doc={} docs_per_path={per_path:?} renames={:?} events=[{}]",
            hook.fired(),
            show(&s, &o.root),
            hook.renames()
                .iter()
                .map(|(f, t)| (relp(f, &o.root), relp(t, &o.root)))
                .collect::<Vec<_>>(),
            texts_of(&out)
        ),
    );
    close(&o);
}

fn rename_race(failures: &mut Vec<String>) {
    let o = open_project(
        "w82c-rename-race",
        &[("a.txt", "A\n"), ("b.txt", "B\n")],
    );
    let (pa, pb) = (at(&o, "a.txt"), at(&o, "b.txt"));
    let a = open_doc(&o, "a.txt", None);
    let _ = drain(&o.app, 300);
    let project = o.p;
    let stop = Arc::new(AtomicBool::new(false));
    let mut racers = Vec::new();
    for _ in 0..2usize {
        let app = o.app.clone();
        let stop = stop.clone();
        let target = pb.clone();
        let tracked = a;
        racers.push(std::thread::spawn(move || {
            let mut opened = 0usize;
            while !stop.load(Ordering::SeqCst) {
                match app.open_document(project, &target) {
                    Ok(d) => {
                        opened += 1;
                        std::thread::sleep(Duration::from_micros(400));
                        if d != tracked {
                            let _ = app.close_document(project, d, DirtyPolicy::Discard);
                        }
                        std::thread::sleep(Duration::from_micros(1500));
                    }
                    Err(_) => std::thread::sleep(Duration::from_micros(1500)),
                }
            }
            opened
        }));
    }
    let mut refused = 0usize;
    let mut moved = 0usize;
    let mut bad = Vec::new();
    for i in 0..60usize {
        let (from, to) = if i % 2 == 0 { (&pa, &pb) } else { (&pb, &pa) };
        match o.app.rename_file(o.p, from, to) {
            Ok(_) => moved += 1,
            Err(_) => refused += 1,
        }
        std::thread::sleep(Duration::from_micros(300));
        if i % 10 == 9 {
            drain(&o.app, 100);
            bad.extend(violations(&o, &[a]));
        }
    }
    stop.store(true, Ordering::SeqCst);
    let opened: usize = racers.into_iter().map(|h| h.join().unwrap()).sum();
    drain(&o.app, 800);
    bad.extend(violations(&o, &[a]));
    let per_path = seam79::docs_per_path(&o.app, o.p);
    check(
        failures,
        "w82c-rename-file-racing-open-and-close-at-the-target-never-leaves-two-documents-on-a-path",
        bad.is_empty() && per_path.iter().all(|(_, n)| *n == 1) && opened > 0 && moved > 0,
        format!(
            "moved={moved} refused={refused} racer_opens={opened} bad={bad:?} docs_per_path={per_path:?} a={}",
            show(&snap(&o.app, a), &o.root)
        ),
    );
    close(&o);
}

fn plan_rollback(failures: &mut Vec<String>, shared: bool, dirty: bool) {
    let fx = fixture(&format!("w82c-plan-rollback-{shared}-{dirty}"));
    let main_p = write(&fx.root, "main.rs", "mod lib;\n");
    let lib_p = write(&fx.root, "lib.rs", "fn lib() {}\n");
    let lib2 = fx.root.join("lib2.rs");
    let script = std::env::var("W82_FAKE_SERVER").unwrap_or_else(|_| {
        "/home/thragg/nsh/scode/research/probes/w82-review-app/willrename_slow.py".to_string()
    });
    let record = fx.base.join("record.txt");
    let mut recipe = scode_lsp::router::Recipe::new("fake-willrename-plan", "/usr/bin/python3", &["rust"]);
    recipe.args = vec![script.into()];
    recipe.env.insert("FAKE_RECORD".into(), record.to_string_lossy().into_owned().into());
    recipe.env.insert("FAKE_WILLRENAME_MS".into(), "1500".into());
    recipe.env.insert("FAKE_WILLRENAME_PLAN".into(), "1".into());
    let mut recipes = scode_lsp::router::Recipes::empty();
    recipes.upsert(recipe);
    let mut config = AppConfig::with_storage_root(fx.storage.clone());
    config.recipes = Some(recipes);
    let app = Arc::new(App::new(config).expect("app"));
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let (fake, main_doc) = if shared {
        let (fake, source, sink) = shared_pair(7, "mod lib;\n");
        let d = app
            .open_document_shared(p, &main_p, &OpenOpts::default(), source, sink)
            .expect("shared open");
        (Some(fake), d)
    } else {
        let d = app.open_document(p, &main_p).expect("open main");
        (None, d)
    };
    if dirty {
        match &fake {
            Some(fake) => fake.insert_utf16(9, "// mine\n").expect("type"),
            None => {
                app.document_edited(main_doc, "mod lib;\n// mine\n").unwrap();
            }
        }
    }
    let want_text = if dirty { "mod lib;\n// mine\n" } else { "mod lib;\n" };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !std::fs::read_to_string(&record).unwrap_or_default().contains("initialize") {
        assert!(Instant::now() < deadline, "server never initialized");
        let _ = app.poll_events(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(500));
    let _ = app.poll_events(Duration::from_millis(50));
    let before = snap(&app, main_doc);
    let (tx, rx) = std::sync::mpsc::channel();
    let app2 = app.clone();
    let opener_target = lib2.clone();
    let opener = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        std::fs::write(&opener_target, "fn new\n").unwrap();
        let opened = app2
            .open_document(p, &opener_target)
            .map(|d| d.as_u64())
            .map_err(|e| e.code);
        let _ = tx.send(opened);
    });
    let started = Instant::now();
    let renamed = app
        .rename_file(p, &lib_p, &lib2)
        .map(|_| ())
        .map_err(|e| (e.code, e.message.clone()));
    let took = started.elapsed();
    opener.join().unwrap();
    let opened = rx.recv().unwrap();
    let s = snap(&app, main_doc);
    let fake_text = fake.as_ref().map(|f| f.text());
    let record_text = std::fs::read_to_string(&record).unwrap_or_default();
    let per_path = seam79::docs_per_path(&app, p);
    let exercised = record_text.contains("workspace/willRenameFiles") && took >= Duration::from_millis(1400);
    check(
        failures,
        &format!("w82c-rename_file-refused-after-a-willrename-plan-rolled-back-leaves-the-plan-edited-{}-document-at-its-text-dirty{}", if shared { "shared" } else { "headless" }, dirty),
        exercised
            && renamed.as_ref().err().is_some_and(|(code, _)| *code == ErrorCode::Conflict)
            && opened.is_ok()
            && s.text == want_text
            && s.dirty == dirty
            && s.view == before.view
            && before.view == ConflictView::Clean
            && fake_text.as_deref().unwrap_or(want_text) == want_text
            && disk_text(&main_p) == "mod lib;\n"
            && disk_text(&lib_p) == "fn lib() {}\n"
            && disk_text(&lib2) == "fn new\n"
            && !record_text.contains("workspace/didRenameFiles")
            && per_path.iter().all(|(_, n)| *n == 1),
        format!(
            "exercised={exercised} took={took:?} rename_file={:?} opened={:?} before={} main={} fake_text={fake_text:?} disk_main={:?} disk_lib={:?} docs_per_path={per_path:?} record={:?}",
            renamed
                .as_ref()
                .map(|_| ())
                .map_err(|(code, message)| format!("{code:?} {message}")),
            opened
                .as_ref()
                .map(|id| id.to_string())
                .map_err(|e| format!("{e:?}")),
            show(&before, &fx.root),
            show(&s, &fx.root),
            disk_text(&main_p),
            disk_text(&lib_p),
            record_text.lines().collect::<Vec<_>>()
        ),
    );
    let _ = app.close_project(p, DirtyPolicy::Discard);
}

/// A swap on disk whose watcher batch is still stored between two poll chunks (its first half
/// blocked) when the user renames the file that now sits at `a.txt` through the IDE.
fn rename_file_between_chunks(failures: &mut Vec<String>) {
    let o = open_project(
        "w82c-rename-file-between-chunks",
        &[("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")],
    );
    let (pa, pb, pc) = (at(&o, "a.txt"), at(&o, "b.txt"), at(&o, "c.txt"));
    let a = open_doc(&o, "a.txt", None);
    let b = open_doc(&o, "b.txt", None);
    let _ = drain(&o.app, 300);
    let t = at(&o, "t");
    std::fs::rename(&pa, &t).unwrap();
    std::fs::rename(&pb, &pa).unwrap();
    std::fs::rename(&t, &pb).unwrap();
    seam82::take_watcher(&o.app, o.p);
    let mut chunk1 = fillers(&o.root, "w82-f1-", 0, 255);
    chunk1.push(ev(&o.root, "a.txt", "b.txt"));
    chunk1.extend(fillers(&o.root, "w82-f1b-", 0, 1));
    queue(&o.app, o.p, &chunk1);
    let first = o.app.poll_events(Duration::from_millis(20));
    let left_after_first = seam::pending_len(&o.app, o.p);
    let stored = seam82::stored_batch(&o.app, o.p);
    let report = o
        .app
        .rename_file(o.p, &pa, &pc)
        .map(|r| r.to.map(|p| relp(&p, &o.root)))
        .map_err(|e| (e.code, e.message.clone()));
    let mid = snap(&o.app, a);
    let mid_stale = !mid.dirty && mid.view == ConflictView::Clean && mid.text != disk_text(&mid.path);
    let mut chunk2 = vec![ev(&o.root, "b.txt", "a.txt"), ev(&o.root, "a.txt", "c.txt")];
    chunk2.extend(fillers(&o.root, "w82-f2-", 0, 255));
    queue(&o.app, o.p, &chunk2);
    while seam::pending_len(&o.app, o.p) > 0 {
        let _ = o.app.poll_events(Duration::from_millis(20));
    }
    let _ = drain(&o.app, 300);
    let bad = violations(&o, &[a, b]);
    info(
        "w82c-rename-file-between-the-chunks-of-a-stored-batch",
        format!(
            "first_poll_events={} left_after_first_poll={left_after_first} stored={stored} report={report:?} mid={} mid_stale_clean={mid_stale} final={} bad={bad:?}",
            first.len(),
            show(&mid, &o.root),
            docs_report(&o, &[a, b])
        ),
    );
    check(
        failures,
        "w82c-rename_file-between-the-chunks-of-a-stored-batch-converges-to-the-disk-after-the-echo",
        stored
            && left_after_first == 1
            && report == Ok(Some("c.txt".to_string()))
            && bad.is_empty()
            && seam79::shared_paths(&o.app, o.p).is_empty(),
        format!(
            "stored={stored} report={report:?} mid_stale_clean={mid_stale} final={} bad={bad:?}",
            docs_report(&o, &[a, b]),
        ),
    );
    close(&o);
}

pub fn run_all(failures: &mut Vec<String>) {
    admission(failures);
    release(failures);
    open_at_deleted_in_place(failures);
    for editor in [Editor::Vim, Editor::Emacs, Editor::VsCode, Editor::JetBrains] {
        for dirty in [false, true] {
            in_ide_rename_then_editor_save(failures, editor, dirty);
        }
    }
    in_ide_rename_twice_before_the_echo(failures);
    open_during_the_move(failures, false);
    open_during_the_move(failures, true);
    rename_race(failures);
    for shared in [false, true] {
        for dirty in [false, true] {
            plan_rollback(failures, shared, dirty);
        }
    }
    rename_file_between_chunks(failures);
}
