#![allow(dead_code)]
//! W84 — final confirmation audit of scode-app after W83: the canonical-order DFS and the
//! "contested rename settles after the rest" rule over every composition (contested + swap +
//! rotation + chain, folders, dirty and deleted documents, chunked batches; a seeded permutation
//! search with folders), the deleted-in-place loser under its keeper through everything the UI
//! does next, and the W71–W83 surface end to end with the real watcher.
use super::*;
use scode_workspace::FsEventKind;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// helpers (the W82 shapes)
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

fn text_of(e: &AppEvent) -> String {
    let full = format!("{e:?}");
    full.chars().take(140).collect()
}

/// The first `n` events, without the filler `FileChanged`s of the chunked runs.
fn texts_of(out: &[AppEvent]) -> String {
    out.iter()
        .filter(|e| {
            !matches!(e, AppEvent::FileChanged { path, .. }
                if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("w84-fill")))
        })
        .take(14)
        .map(text_of)
        .collect::<Vec<_>>()
        .join(" | ")
}

fn disk_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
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

/// A stored batch split over two poll chunks through the real poll path: `lead` of `events`
/// in the first chunk (after `256 - lead` filler events), the rest in the second.
fn run_chunked(o: &Proj, events: &[Ev], lead: usize, salt: usize) -> Vec<AppEvent> {
    let mut queued = fillers(&o.root, &format!("w84-fill-a{salt}-"), 0, 256 - lead);
    queued.extend(events.iter().cloned());
    while queued.len() < 257 {
        let n = queued.len();
        queued.extend(fillers(&o.root, &format!("w84-fill-b{salt}-"), n, 1));
    }
    queue(&o.app, o.p, &queued);
    let mut out = Vec::new();
    while seam::pending_len(&o.app, o.p) > 0 {
        out.extend(o.app.poll_events(Duration::from_millis(20)));
    }
    out.extend(drain(&o.app, 350));
    out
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
            continue;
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

fn mv(root: &Path, from: &str, to: &str) -> Ev {
    let (f, t) = (root.join(from), root.join(to));
    std::fs::create_dir_all(t.parent().unwrap()).unwrap();
    std::fs::rename(&f, &t).unwrap();
    renamed(&f, &t)
}

fn ev(root: &Path, from: &str, to: &str) -> Ev {
    renamed(&root.join(from), &root.join(to))
}

fn swap_disk(root: &Path, a: &str, b: &str, tmp: &str) -> Vec<Ev> {
    mv(root, a, tmp);
    mv(root, b, a);
    mv(root, tmp, b);
    vec![ev(root, a, b), ev(root, b, a)]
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

// ---------------------------------------------------------------------------
// (a) compositions: the canonical order and the settle-after-the-rest rule
// ---------------------------------------------------------------------------

struct Scenario {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    open: &'static [&'static str],
    dirty: &'static [(&'static str, &'static str)],
    ops: fn(&Path) -> Vec<Ev>,
    land: &'static [(&'static str, &'static str)],
}

fn permutations(n: usize) -> Vec<Vec<usize>> {
    fn go(prefix: &mut Vec<usize>, left: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if left.is_empty() {
            out.push(prefix.clone());
            return;
        }
        for i in 0..left.len() {
            let item = left.remove(i);
            prefix.push(item);
            go(prefix, left, out);
            prefix.pop();
            left.insert(i, item);
        }
    }
    let mut out = Vec::new();
    go(&mut Vec::new(), &mut (0..n).collect(), &mut out);
    out
}

fn shuffled(len: usize, seed: u64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    let mut state = seed | 1;
    for i in (1..len).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let j = (state >> 33) as usize % (i + 1);
        order.swap(i, j);
    }
    order
}

fn strictly_under(inner: &Path, outer: &Path) -> bool {
    inner != outer && inner.starts_with(outer)
}

fn endpoints(event: &Ev) -> [PathBuf; 2] {
    [event.1.clone(), event.2.clone().unwrap_or_default()]
}

fn nested_pair(a: &Ev, b: &Ev) -> bool {
    endpoints(a)
        .iter()
        .any(|p| endpoints(b).iter().any(|q| strictly_under(p, q) || strictly_under(q, p)))
}

/// Renames of one batch that share an endpoint (a contest group: the batch settles them
/// together, in a fixed order, when the last of them has arrived).
#[derive(Clone, Debug)]
struct Layout {
    groups: Vec<usize>,
    nested: Vec<(usize, usize)>,
}

fn same_endpoint(a: &Ev, b: &Ev) -> bool {
    endpoints(a).iter().any(|p| endpoints(b).contains(p))
}

fn layout(events: &[Ev]) -> Layout {
    let mut groups: Vec<usize> = (0..events.len()).collect();
    for i in 0..events.len() {
        for j in i + 1..events.len() {
            if events[i].0 == FsEventKind::Renamed
                && events[j].0 == FsEventKind::Renamed
                && same_endpoint(&events[i], &events[j])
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
    let mut nested = Vec::new();
    for i in 0..events.len() {
        for j in i + 1..events.len() {
            if events[i].0 == FsEventKind::Renamed
                && events[j].0 == FsEventKind::Renamed
                && groups[i] != groups[j]
                && nested_pair(&events[i], &events[j])
            {
                nested.push((i, j));
            }
        }
    }
    Layout { groups, nested }
}

/// An arrival order keeps the batch's chronology when every two contest groups connected by a
/// nested path keep the relative order of all their members (a nested rename applies to what
/// the renames before it left behind).
fn causal_order(layout: &Layout, order: &[usize]) -> bool {
    let at = |i: usize| order.iter().position(|o| *o == i).unwrap_or(usize::MAX);
    layout.nested.iter().all(|(i, j)| {
        let (gi, gj) = (layout.groups[*i], layout.groups[*j]);
        (0..layout.groups.len())
            .filter(|a| layout.groups[*a] == gi)
            .all(|a| {
                (0..layout.groups.len())
                    .filter(|b| layout.groups[*b] == gj)
                    .all(|b| (a < b) == (at(a) < at(b)))
            })
    })
}

/// A poll chunk boundary after `lead` events cuts a contest group in two.
fn cuts_a_group(layout: &Layout, lead: usize) -> bool {
    (0..layout.groups.len()).any(|i| {
        let members: Vec<usize> = (0..layout.groups.len())
            .filter(|j| layout.groups[*j] == layout.groups[i])
            .collect();
        members.iter().any(|j| *j < lead) && members.iter().any(|j| *j >= lead)
    })
}


fn orders_for(n: usize) -> Vec<(String, Vec<usize>)> {
    let mut out = Vec::new();
    if n <= 4 {
        for (i, order) in permutations(n).into_iter().enumerate() {
            out.push((format!("p{i:02}"), order));
        }
    } else {
        out.push(("disk".into(), (0..n).collect()));
        out.push(("reversed".into(), (0..n).rev().collect()));
        for r in 1..n {
            out.push((format!("rot{r}"), (0..n).map(|i| (i + r) % n).collect()));
        }
        for s in 0..4usize {
            out.push((
                format!("shuffle{s}"),
                shuffled(n, 0x9E37_79B9_7F4A_7C15u64.wrapping_mul(s as u64 + 1)),
            ));
        }
    }
    out
}

struct Run {
    landing: Landing,
    bad: Vec<String>,
    land_err: Vec<String>,
    contested: usize,
    detail: String,
}

fn run_scenario_order(sc: &Scenario, order: &[usize], tag: &str) -> Run {
    let o = open_project(&format!("{}-{tag}", sc.name), sc.files);
    seam82::take_watcher(&o.app, o.p);
    let mut docs: Vec<(&str, DocHandle)> = Vec::new();
    for rel in sc.open {
        let edit = sc
            .dirty
            .iter()
            .find(|(r, _)| *r == *rel)
            .map(|(_, t)| *t);
        docs.push((*rel, open_doc(&o, rel, edit)));
    }
    let _ = drain(&o.app, 250);
    let events = (sc.ops)(&o.root);
    let ordered: Vec<Ev> = order.iter().map(|&i| events[i].clone()).collect();
    #[cfg(feature = "w83")]
    let contested = seam84poll::contested_of(&o.app, o.p, &ordered.iter().map(fs_event).collect::<Vec<_>>());
    #[cfg(not(feature = "w83"))]
    let contested: Vec<(PathBuf, PathBuf)> = Vec::new();
    let out = inject(&o.app, o.p, &ordered);
    let landing = landing_of(&o, &docs);
    let handles: Vec<DocHandle> = docs.iter().map(|(_, doc)| *doc).collect();
    let bad = violations(&o, &handles);
    let mut land_err = Vec::new();
    for (rel, at) in sc.land {
        match landing.get(*rel) {
            Some((path, deleted, view, text)) => {
                let want = o.root.join(at);
                if *path != *at
                    || *deleted
                    || *view != ConflictView::Clean
                    || *text != disk_text(&want)
                {
                    land_err.push(format!("{rel} not on {at}: {path} {view:?} {text:?}"));
                }
            }
            None => land_err.push(format!("{rel} was not opened")),
        }
    }
    let contested_text = contested
        .iter()
        .map(|(from, to)| format!("{}<-{}", relp(to, &o.root), relp(from, &o.root)))
        .collect::<Vec<_>>()
        .join(", ");
    let detail = format!(
        "events=[{}] contested=[{contested_text}] bad={bad:?} land_err={land_err:?} landing={}",
        events_text(&o.root, &ordered),
        landing_text(&landing),
    );
    close(&o);
    Run {
        landing,
        bad,
        land_err,
        contested: contested.len(),
        detail,
    }
}

fn run_scenario(failures: &mut Vec<String>, sc: &Scenario) {
    let probe = open_project(&format!("{}-count", sc.name), sc.files);
    let probe_events = (sc.ops)(&probe.root);
    let n = probe_events.len();
    let layout = layout(&probe_events);
    let pairs = layout.nested.clone();
    close(&probe);
    let mut first: Option<(String, Landing)> = None;
    let mut differing = Vec::new();
    let mut other_history = Vec::new();
    let mut bad = Vec::new();
    let mut chron_err = Vec::new();
    let mut disk_detail = String::new();
    let mut runs = 0usize;
    let mut all_runs = 0usize;
    let mut contested_any = 0usize;
    for (tag, order) in orders_for(n) {
        let run = run_scenario_order(sc, &order, &tag);
        let causal = causal_order(&layout, &order);
        runs += usize::from(causal);
        all_runs += 1;
        contested_any = contested_any.max(run.contested);
        if tag == "p00" || tag == "disk" {
            disk_detail = run.detail.clone();
            chron_err = run.land_err.clone();
        }
        match &first {
            None => first = Some((tag.clone(), run.landing.clone())),
            Some((first_tag, landing)) => {
                if landing != &run.landing {
                    let text = format!(
                        "{tag} (vs {first_tag}): {}",
                        landing_text(&run.landing)
                    );
                    if causal {
                        differing.push(text);
                    } else {
                        other_history.push(text);
                    }
                }
            }
        }
        if !run.bad.is_empty() {
            bad.push(format!("{tag}: {:?}", run.bad));
        }
    }
    if !other_history.is_empty() {
        info(
            &format!("w84a-{}-orders-that-reorder-nested-renames", sc.name),
            format!(
                "events={n} nested_pairs={pairs:?} non_causal_orders={}: {other_history:?}",
                orders_for(n).len() - runs
            ),
        );
    }
    let (chunked, chunked_bad, chunked_detail) = run_scenario_chunked(sc, n);
    info(
        &format!("w84a-{}-landing-in-disk-order", sc.name),
        format!(
            "events={n} causal_orders={runs} nested_pairs={} contested={contested_any} | one chunk: {disk_detail} | two chunks: {chunked_detail}",
            pairs.len()
        ),
    );
    check(
        failures,
        &format!("w84a-{}-lands-the-same-in-every-order", sc.name),
        differing.is_empty(),
        format!(
            "events={n} causal_orders={runs} nested_pairs={} contested={contested_any} differing={differing:?}",
            pairs.len()
        ),
    );
    check(
        failures,
        &format!(
            "w84a-{}-lands-each-document-on-its-own-file-in-the-chronological-order",
            sc.name
        ),
        chron_err.is_empty(),
        format!("events={n} landing_errors={chron_err:?} | {disk_detail}"),
    );
    check(
        failures,
        &format!("w84a-{}-keeps-the-invariants-in-every-order", sc.name),
        bad.is_empty(),
        format!("events={n} orders={all_runs} invariant_breaks={bad:?}"),
    );
    check(
        failures,
        &format!(
            "w84a-{}-a-chronological-batch-split-over-two-poll-chunks-lands-like-one-chunk",
            sc.name
        ),
        chunked_bad.is_empty(),
        format!("one chunk: {disk_detail} | two chunks: {chunked_detail}"),
    );
}

/// The same batch in disk order with a poll chunk boundary after every event; every split
/// must keep the invariants and land like the one-chunk batch (the landing of the disk order).
fn run_scenario_chunked(sc: &Scenario, n: usize) -> (Vec<Landing>, Vec<String>, String) {
    let mut landings = Vec::new();
    let mut bad = Vec::new();
    let mut details = Vec::new();
    for split in 0..=n {
        let o = open_project(&format!("{}-chunk{split}", sc.name), sc.files);
        seam82::take_watcher(&o.app, o.p);
        let mut docs: Vec<(&str, DocHandle)> = Vec::new();
        for rel in sc.open {
            let edit = sc
                .dirty
                .iter()
                .find(|(r, _)| *r == *rel)
                .map(|(_, t)| *t);
            docs.push((*rel, open_doc(&o, rel, edit)));
        }
        let _ = drain(&o.app, 250);
        let events = (sc.ops)(&o.root);
        let out = run_chunked(&o, &events, split, 10 + split);
        let landing = landing_of(&o, &docs);
        landings.push(landing.clone());
        let handles: Vec<DocHandle> = docs.iter().map(|(_, doc)| *doc).collect();
        let mut b = violations(&o, &handles);
        for (rel, at) in sc.land {
            if let Some((path, deleted, view, text)) = landing.get(*rel) {
                let want = o.root.join(at);
                if *path != *at
                    || *deleted
                    || *view != ConflictView::Clean
                    || *text != disk_text(&want)
                {
                    b.push(format!("{rel} not on {at}: {path} {view:?} {text:?}"));
                }
            }
        }
        if !b.is_empty() {
            bad.push(format!("split after {split}: {b:?}"));
        }
        details.push(format!("split {split}: {}", landing_text(&landing)));
        close(&o);
    }
    (landings, bad, details.join(" || "))
}

const NINE: [(&str, &str); 9] = [
    ("r.txt", "R\n"),
    ("p.txt", "P\n"),
    ("x.txt", "X\n"),
    ("q.txt", "Q\n"),
    ("a.txt", "A\n"),
    ("b.txt", "B\n"),
    ("c.txt", "C\n"),
    ("z.txt", "Z\n"),
    ("n.txt", "N\n"),
];
const NINE_OPEN: [&str; 9] = [
    "r.txt", "p.txt", "x.txt", "q.txt", "a.txt", "b.txt", "c.txt", "z.txt", "n.txt",
];
const SWAP_LAND: [(&str, &str); 2] = [("a.txt", "b.txt"), ("b.txt", "a.txt")];

/// A document carried twice (the source re-created and renamed again), the chain behind its
/// target, a swap and a three-way rotation, in one batch.
fn ops_everything(root: &Path) -> Vec<Ev> {
    let mut events = vec![mv(root, "r.txt", "p.txt"), mv(root, "p.txt", "x.txt")];
    write(root, "p.txt", "P2\n");
    events.push(mv(root, "p.txt", "x.txt"));
    events.push(mv(root, "x.txt", "q.txt"));
    events.extend(swap_disk(root, "a.txt", "b.txt", "t.txt"));
    mv(root, "c.txt", "t.txt");
    mv(root, "n.txt", "c.txt");
    mv(root, "z.txt", "n.txt");
    mv(root, "t.txt", "z.txt");
    events.push(ev(root, "c.txt", "z.txt"));
    events.push(ev(root, "z.txt", "n.txt"));
    events.push(ev(root, "n.txt", "c.txt"));
    events
}

const FIVE: [(&str, &str); 5] = [
    ("p.txt", "P\n"),
    ("x.txt", "X\n"),
    ("y.txt", "Y\n"),
    ("r.txt", "R\n"),
    ("s.txt", "S\n"),
];
const FIVE_OPEN: [&str; 5] = ["p.txt", "x.txt", "y.txt", "r.txt", "s.txt"];

fn ops_two_contested_sources(root: &Path) -> Vec<Ev> {
    let mut events = vec![mv(root, "r.txt", "p.txt"), mv(root, "p.txt", "x.txt")];
    write(root, "p.txt", "P2\n");
    events.push(mv(root, "p.txt", "x.txt"));
    events.push(mv(root, "s.txt", "y.txt"));
    events.push(mv(root, "y.txt", "x.txt"));
    events
}

fn ops_two_onto_free(root: &Path) -> Vec<Ev> {
    vec![mv(root, "a.txt", "t.txt"), mv(root, "b.txt", "t.txt")]
}

fn ops_one_source_two_destinations(root: &Path) -> Vec<Ev> {
    let mut events = vec![mv(root, "p.txt", "x.txt")];
    write(root, "p.txt", "P2\n");
    events.push(mv(root, "p.txt", "y.txt"));
    events
}

const FOLDER_OUT: [(&str, &str); 4] = [
    ("sub/f.txt", "F\n"),
    ("sub/g.txt", "G\n"),
    ("a.txt", "A\n"),
    ("b.txt", "B\n"),
];
const FOLDER_OUT_OPEN: [&str; 4] = ["sub/f.txt", "sub/g.txt", "a.txt", "b.txt"];

fn ops_folder_then_file_out(root: &Path) -> Vec<Ev> {
    let mut events = vec![mv(root, "sub", "sub2"), mv(root, "sub2/f.txt", "x.txt")];
    events.extend(swap_disk(root, "a.txt", "b.txt", "t.txt"));
    events
}

const INTO_FOLDER: [(&str, &str); 2] = [("f.txt", "F\n"), ("sub/g.txt", "G\n")];

fn ops_file_into_folder_then_folder_renamed(root: &Path) -> Vec<Ev> {
    vec![mv(root, "f.txt", "sub/h.txt"), mv(root, "sub", "sub2")]
}

fn ops_folder_renamed_then_file_into_its_new_name(root: &Path) -> Vec<Ev> {
    vec![mv(root, "sub", "sub2"), mv(root, "f.txt", "sub2/h.txt")]
}

fn ops_folder_renamed_then_file_out_of_its_new_name(root: &Path) -> Vec<Ev> {
    vec![mv(root, "sub", "sub2"), mv(root, "sub2/g.txt", "h.txt")]
}

const NESTED: [(&str, &str); 4] = [
    ("sub/inner/f.txt", "F\n"),
    ("sub/g.txt", "G\n"),
    ("a.txt", "A\n"),
    ("b.txt", "B\n"),
];
const NESTED_OPEN: [&str; 4] = ["sub/inner/f.txt", "sub/g.txt", "a.txt", "b.txt"];

fn ops_nested_contest(root: &Path) -> Vec<Ev> {
    let mut events = vec![mv(root, "sub/inner", "x"), mv(root, "sub", "sub2")];
    events.extend(swap_disk(root, "a.txt", "b.txt", "t.txt"));
    events
}

fn ops_folder_renamed_then_inner_folder_out(root: &Path) -> Vec<Ev> {
    let mut events = vec![mv(root, "sub", "sub2"), mv(root, "sub2/inner", "x")];
    events.extend(swap_disk(root, "a.txt", "b.txt", "t.txt"));
    events
}

const FOLDER_SWAP: [(&str, &str); 4] = [
    ("sub/f.txt", "F1\n"),
    ("sub/g.txt", "G1\n"),
    ("other/f.txt", "F2\n"),
    ("other/g.txt", "G2\n"),
];
const FOLDER_SWAP_OPEN: [&str; 4] = ["sub/f.txt", "sub/g.txt", "other/f.txt", "other/g.txt"];

fn folder_swap_disk(root: &Path) -> Vec<Ev> {
    mv(root, "sub", "T");
    mv(root, "other", "sub");
    mv(root, "T", "other");
    vec![ev(root, "sub", "other"), ev(root, "other", "sub")]
}

fn ops_folder_swap_with_inner_file_swap(root: &Path) -> Vec<Ev> {
    let mut events = swap_disk(root, "sub/f.txt", "sub/g.txt", "sub/t.txt");
    events.extend(folder_swap_disk(root));
    events
}

fn ops_folder_swap_then_file_out(root: &Path) -> Vec<Ev> {
    let mut events = folder_swap_disk(root);
    events.push(mv(root, "other/g.txt", "h.txt"));
    events
}

fn ops_twice_with_dirty_swap(root: &Path) -> Vec<Ev> {
    let mut events = vec![mv(root, "r.txt", "p.txt"), mv(root, "p.txt", "x.txt")];
    write(root, "p.txt", "P2\n");
    events.push(mv(root, "p.txt", "x.txt"));
    events.extend(swap_disk(root, "a.txt", "b.txt", "t.txt"));
    events
}

fn ops_folder_into_folder_then_outer_renamed(root: &Path) -> Vec<Ev> {
    vec![mv(root, "sub", "other/inner"), mv(root, "other", "sub2")]
}

const INTO_FOLDER_2: [(&str, &str); 3] = [
    ("sub/f.txt", "F\n"),
    ("sub/g.txt", "G\n"),
    ("other/h.txt", "H\n"),
];

fn ops_dirty_two_onto_free(root: &Path) -> Vec<Ev> {
    ops_two_onto_free(root)
}

fn compositions(failures: &mut Vec<String>) {
    let scenarios = [
        Scenario {
            name: "contested-chain-swap-and-rotation-in-one-batch",
            files: &NINE,
            open: &NINE_OPEN,
            dirty: &[],
            ops: ops_everything,
            land: &[
                ("a.txt", "b.txt"),
                ("b.txt", "a.txt"),
                ("c.txt", "z.txt"),
                ("z.txt", "n.txt"),
                ("n.txt", "c.txt"),
            ],
        },
        Scenario {
            name: "two-contested-sources-sharing-one-target",
            files: &FIVE,
            open: &FIVE_OPEN,
            dirty: &[],
            ops: ops_two_contested_sources,
            land: &[],
        },
        Scenario {
            name: "two-files-onto-one-free-path",
            files: &[("a.txt", "A\n"), ("b.txt", "B\n")],
            open: &["a.txt", "b.txt"],
            dirty: &[],
            ops: ops_two_onto_free,
            land: &[],
        },
        Scenario {
            name: "two-dirty-files-onto-one-free-path",
            files: &[("a.txt", "A\n"), ("b.txt", "B\n")],
            open: &["a.txt", "b.txt"],
            dirty: &[("a.txt", "A\nUSER A\n"), ("b.txt", "B\nUSER B\n")],
            ops: ops_dirty_two_onto_free,
            land: &[],
        },
        Scenario {
            name: "one-source-two-destinations",
            files: &[("p.txt", "P\n"), ("x.txt", "X\n"), ("y.txt", "Y\n")],
            open: &["p.txt", "x.txt", "y.txt"],
            dirty: &[],
            ops: ops_one_source_two_destinations,
            land: &[],
        },
        Scenario {
            name: "folder-renamed-then-a-file-moved-out-of-its-new-name",
            files: &FOLDER_OUT,
            open: &FOLDER_OUT_OPEN,
            dirty: &[],
            ops: ops_folder_then_file_out,
            land: &[
                ("sub/f.txt", "x.txt"),
                ("sub/g.txt", "sub2/g.txt"),
                ("a.txt", "b.txt"),
                ("b.txt", "a.txt"),
            ],
        },
        Scenario {
            name: "file-moved-into-a-folder-then-the-folder-renamed",
            files: &INTO_FOLDER,
            open: &["f.txt", "sub/g.txt"],
            dirty: &[],
            ops: ops_file_into_folder_then_folder_renamed,
            land: &[("f.txt", "sub2/h.txt"), ("sub/g.txt", "sub2/g.txt")],
        },
        Scenario {
            name: "folder-renamed-then-a-file-moved-into-its-new-name",
            files: &INTO_FOLDER,
            open: &["f.txt", "sub/g.txt"],
            dirty: &[],
            ops: ops_folder_renamed_then_file_into_its_new_name,
            land: &[("sub/g.txt", "sub2/g.txt"), ("f.txt", "sub2/h.txt")],
        },
        Scenario {
            name: "folder-renamed-then-a-file-moved-out-of-its-new-name",
            files: &INTO_FOLDER,
            open: &["f.txt", "sub/g.txt"],
            dirty: &[],
            ops: ops_folder_renamed_then_file_out_of_its_new_name,
            land: &[("sub/g.txt", "h.txt")],
        },
        Scenario {
            name: "inner-folder-moved-out-then-the-outer-folder-renamed",
            files: &NESTED,
            open: &NESTED_OPEN,
            dirty: &[],
            ops: ops_nested_contest,
            land: &[
                ("sub/inner/f.txt", "x/f.txt"),
                ("sub/g.txt", "sub2/g.txt"),
                ("a.txt", "b.txt"),
                ("b.txt", "a.txt"),
            ],
        },
        Scenario {
            name: "folder-renamed-then-its-inner-folder-moved-out",
            files: &NESTED,
            open: &NESTED_OPEN,
            dirty: &[],
            ops: ops_folder_renamed_then_inner_folder_out,
            land: &[
                ("sub/inner/f.txt", "x/f.txt"),
                ("sub/g.txt", "sub2/g.txt"),
                ("a.txt", "b.txt"),
                ("b.txt", "a.txt"),
            ],
        },
        Scenario {
            name: "folder-swap-with-an-inner-file-swap-in-one-batch",
            files: &FOLDER_SWAP,
            open: &FOLDER_SWAP_OPEN,
            dirty: &[],
            ops: ops_folder_swap_with_inner_file_swap,
            land: &[
                ("sub/f.txt", "other/g.txt"),
                ("sub/g.txt", "other/f.txt"),
                ("other/f.txt", "sub/f.txt"),
                ("other/g.txt", "sub/g.txt"),
            ],
        },
        Scenario {
            name: "folder-swap-then-a-file-moved-out",
            files: &FOLDER_SWAP,
            open: &FOLDER_SWAP_OPEN,
            dirty: &[],
            ops: ops_folder_swap_then_file_out,
            land: &[
                ("sub/f.txt", "other/f.txt"),
                ("sub/g.txt", "h.txt"),
                ("other/f.txt", "sub/f.txt"),
                ("other/g.txt", "sub/g.txt"),
            ],
        },
        Scenario {
            name: "contested-chain-with-a-dirty-swap",
            files: &NINE,
            open: &NINE_OPEN,
            dirty: &[
                ("a.txt", "A\nUSER A\n"),
                ("b.txt", "B\nUSER B\n"),
                ("p.txt", "P\nUSER P\n"),
            ],
            ops: ops_twice_with_dirty_swap,
            land: &[],
        },
        Scenario {
            name: "folder-moved-into-another-folder-then-the-outer-folder-renamed",
            files: &INTO_FOLDER_2,
            open: &["sub/f.txt", "sub/g.txt", "other/h.txt"],
            dirty: &[],
            ops: ops_folder_into_folder_then_outer_renamed,
            land: &[
                ("sub/f.txt", "sub2/inner/f.txt"),
                ("sub/g.txt", "sub2/inner/g.txt"),
                ("other/h.txt", "sub2/h.txt"),
            ],
        },
    ];
    for sc in &scenarios {
        run_scenario(failures, sc);
    }
    deleted_document_compositions(failures);
    loser_compositions(failures);
    loser_after_the_keeper_leaves(failures);
}

/// A document deleted on disk at the source of a contested pair: nothing is carried, the
/// removal is not offered a second time.
fn deleted_document_compositions(failures: &mut Vec<String>) {
    let o = open_project(
        "w84a-deleted-document-at-a-contested-source",
        &[("p.txt", "P\n"), ("x.txt", "X\n"), ("y.txt", "Y\n")],
    );
    seam82::take_watcher(&o.app, o.p);
    let (pp, px, py) = (
        o.root.join("p.txt"),
        o.root.join("x.txt"),
        o.root.join("y.txt"),
    );
    let p = open_doc(&o, "p.txt", None);
    let x = open_doc(&o, "x.txt", None);
    std::fs::remove_file(&pp).unwrap();
    let first = inject(&o.app, o.p, &[removed(&pp)]);
    assert_eq!(offers_in(&first, p), 1, "fixture: the first offer");
    for (tag, events) in [
        ("x-first", vec![renamed(&pp, &px), renamed(&pp, &py)]),
        ("y-first", vec![renamed(&pp, &py), renamed(&pp, &px)]),
    ] {
        let out = inject(&o.app, o.p, &events);
        let (sp, sx) = (snap(&o.app, p), snap(&o.app, x));
        check(
            failures,
            &format!(
                "w84a-a-contested-rename-of-a-document-deleted-on-disk-carries-nothing-and-offers-nothing-twice-{tag}"
            ),
            sp.path == pp
                && sp.deleted
                && sp.view == ConflictView::DeletedOnDisk
                && sp.text == "P\n"
                && sx.path == px
                && !sx.deleted
                && sx.view == ConflictView::Clean
                && sx.text == "X\n"
                && offers_in(&out, p) == 0
                && violations(&o, &[p, x]).is_empty(),
            format!(
                "p={} x={} offers={} events=[{}]",
                show(&sp, &o.root),
                show(&sx, &o.root),
                offers_in(&out, p),
                texts_of(&out)
            ),
        );
    }
    close(&o);
}

// ---------------------------------------------------------------------------
// the deleted-in-place loser (the W79b release state) and its compositions
// ---------------------------------------------------------------------------

const LOSER_FILES: [(&str, &str); 3] = [("p.txt", "X\n"), ("o.txt", "Y\n"), ("k.txt", "W\n")];

struct Loser {
    x: DocHandle,
    y: DocHandle,
    w: DocHandle,
    p: PathBuf,
    o: PathBuf,
    k: PathBuf,
    release: Vec<AppEvent>,
}

/// x (live at p); y carried onto p; w carried onto o (y's origin), so y cannot return: the
/// release detaches y (W85): pathless, dirty, `detached_origin` = p, `DocumentDetached` once.
fn loser_in_place(o: &Proj) -> Loser {
    let (p, oo, k) = (
        o.root.join("p.txt"),
        o.root.join("o.txt"),
        o.root.join("k.txt"),
    );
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
    let detached: Vec<PathBuf> = release
        .iter()
        .filter_map(|e| match e {
            AppEvent::DocumentDetached { doc, origin, .. } if *doc == y => Some(origin.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(detached, vec![p.clone()], "fixture: detached once: {release:?}");
    assert_eq!(seam82::live_docs_at(&o.app, o.p, &p), 1, "fixture: one live document at p");
    Loser {
        x,
        y,
        w,
        p,
        o: oo,
        k,
        release,
    }
}

/// Every `MoveCandidates` of `doc` emitted from now on (the app's queue drained).
fn offers_from_now(o: &Proj, doc: DocHandle, ms: u64) -> usize {
    offers_in(&drain(&o.app, ms), doc)
}

/// Every event naming `doc` (its `Debug` line carries `doc: DocHandle(n)`).
fn naming(out: &[AppEvent], doc: DocHandle) -> Vec<String> {
    out.iter()
        .filter(|e| format!("{e:?}").contains(&format!("doc: {doc:?}")))
        .map(text_of)
        .collect()
}

fn loser_compositions(failures: &mut Vec<String>) {
    for (tag, order) in [("z-first", [0usize, 1]), ("z2-first", [1, 0])] {
        let o = open_project(&format!("w84a-loser-contested-away-{tag}"), &LOSER_FILES);
        let l = loser_in_place(&o);
        let (z, z2) = (o.root.join("z.txt"), o.root.join("z2.txt"));
        std::fs::rename(&l.p, &z).unwrap();
        let release_offers = offers_in(&l.release, l.y);
        let base = [renamed(&l.p, &z), renamed(&l.p, &z2)];
        let events: Vec<Ev> = order.iter().map(|&i| base[i].clone()).collect();
        let out = inject(&o.app, o.p, &events);
        let batch_offers = offers_in(&out, l.y);
        let later = offers_from_now(&o, l.y, 300);
        let docs = [l.x, l.y, l.w];
        let bad = violations(&o, &docs);
        let (sx, sy) = (snap(&o.app, l.x), snap(&o.app, l.y));
        check(
            failures,
            &format!(
                "w84a-a-contested-rename-of-the-shared-path-carries-the-keeper-leaves-the-loser-detached-and-never-offers-it-{tag}"
            ),
            bad.is_empty()
                && release_offers == 0
                && batch_offers == 0
                && later == 0
                && naming(&out, l.y).is_empty()
                && sx.path == z
                && !sx.deleted
                && sx.view == ConflictView::Clean
                && sx.text == "X\n"
                && detached_from(&sy, &l.p)
                && sy.text == "Y\n"
                && !l.p.exists()
                && seam84::live_docs(&o.app, o.p, &l.p).is_empty()
                && seam84::live_docs(&o.app, o.p, &z) == vec![l.x]
                && seam84::live_shared_paths(&o.app, o.p).is_empty(),
            format!(
                "release_offers={release_offers} batch_offers={batch_offers} later_offers={later} bad={bad:?} x={} y={} events=[{}]",
                show(&sx, &o.root),
                show(&sy, &o.root),
                texts_of(&out)
            ),
        );
        close(&o);
    }

    let mut files: Vec<(&str, &str)> = LOSER_FILES.to_vec();
    files.push(("q.txt", "Q\n"));
    files.push(("r.txt", "R\n"));
    for (tag, order) in [("q-first", [0usize, 1]), ("r-first", [1, 0])] {
        let o = open_project(&format!("w84a-loser-contested-onto-{tag}"), &files);
        let l = loser_in_place(&o);
        let (qp, rp) = (o.root.join("q.txt"), o.root.join("r.txt"));
        let q = open_doc(&o, "q.txt", None);
        let r = open_doc(&o, "r.txt", None);
        let _ = drain(&o.app, 200);
        let base = [renamed(&qp, &l.p), renamed(&rp, &l.p)];
        let events: Vec<Ev> = order.iter().map(|&i| base[i].clone()).collect();
        let out = inject(&o.app, o.p, &events);
        let docs = [l.x, l.y, l.w, q, r];
        let landing = landing_of(
            &o,
            &[("x", l.x), ("y", l.y), ("w", l.w), ("q", q), ("r", r)],
        );
        let bad = violations(&o, &docs);
        info(
            &format!("w84a-two-renames-onto-the-shared-path-landing-{tag}"),
            format!(
                "landing={} bad={bad:?} events=[{}]",
                landing_text(&landing),
                texts_of(&out)
            ),
        );
        check(
            failures,
            &format!(
                "w84a-two-renames-onto-the-shared-path-keep-one-live-document-and-leave-the-loser-detached-{tag}"
            ),
            bad.is_empty()
                && seam84::live_docs(&o.app, o.p, &l.p) == vec![l.x]
                && snap(&o.app, q).path == qp
                && snap(&o.app, r).path == rp
                && detached_from(&snap(&o.app, l.y), &l.p),
            format!(
                "bad={bad:?} live_at_p={:?} y={}",
                seam84::live_docs(&o.app, o.p, &l.p),
                show(&snap(&o.app, l.y), &o.root)
            ),
        );
        close(&o);
    }

    let o = open_project("w84a-loser-one-rename-onto", &files);
    let l = loser_in_place(&o);
    let qp = o.root.join("q.txt");
    let q = open_doc(&o, "q.txt", None);
    let _ = drain(&o.app, 200);
    let out = inject(&o.app, o.p, &[renamed(&qp, &l.p)]);
    let live = seam84::live_docs(&o.app, o.p, &l.p);
    let (sy, sq) = (snap(&o.app, l.y), snap(&o.app, q));
    let save_x = o
        .app
        .save_document(l.x)
        .map(|_| ())
        .map_err(|e| (e.code, e.message.clone()));
    info(
        "w84a-one-rename-onto-the-shared-path-landing",
        format!(
            "live_at_p={live:?} y={} q={} save_keeper={:?} events=[{}]",
            show(&sy, &o.root),
            show(&sq, &o.root),
            save_x.as_ref().err().map(|(code, message)| format!("{code:?} {message}")),
            texts_of(&out)
        ),
    );
    check(
        failures,
        "w84a-a-rename-onto-the-shared-path-never-heals-the-loser-under-its-keeper",
        detached_from(&sy, &l.p)
            && naming(&out, l.y).is_empty()
            && live == vec![l.x]
            && seam84::live_shared_paths(&o.app, o.p).is_empty()
            && save_x.is_ok(),
        format!(
            "y={} live_at_p={live:?} save_keeper={:?}",
            show(&sy, &o.root),
            save_x.as_ref().err().map(|(code, message)| format!("{code:?} {message}"))
        ),
    );
    close(&o);
}

/// A keeper renamed away (its document follows the kernel rename) leaves the detached document
/// alone: nothing observes, heals or re-offers it.
fn loser_after_the_keeper_leaves(failures: &mut Vec<String>) {
    let o = open_project("w84a-loser-keeper-renamed-away", &LOSER_FILES);
    let l = loser_in_place(&o);
    let z = o.root.join("z.txt");
    std::fs::rename(&l.p, &z).unwrap();
    let out = inject(&o.app, o.p, &[renamed(&l.p, &z)]);
    let _ = drain(&o.app, 200);
    let (sx, sy) = (snap(&o.app, l.x), snap(&o.app, l.y));
    let reconciled = o.app.reconcile_moves().map_err(|e| e.code);
    let sy2 = snap(&o.app, l.y);
    check(
        failures,
        "w84a-a-watcher-rename-of-the-shared-path-carries-the-keeper-and-leaves-the-loser-detached",
        sx.path == z
            && !sx.deleted
            && sx.view == ConflictView::Clean
            && sx.text == "X\n"
            && detached_from(&sy, &l.p)
            && sy.text == "Y\n"
            && reconciled == Ok(0)
            && show(&sy2, &o.root) == show(&sy, &o.root)
            && naming(&out, l.y).is_empty()
            && seam84::live_docs(&o.app, o.p, &l.p).is_empty()
            && seam84::live_docs(&o.app, o.p, &z) == vec![l.x]
            && seam84::live_shared_paths(&o.app, o.p).is_empty(),
        format!(
            "x={} y={} after_reconcile={} reconcile={reconciled:?} events=[{}]",
            show(&sx, &o.root),
            show(&sy, &o.root),
            show(&sy2, &o.root),
            texts_of(&out)
        ),
    );
    close(&o);
}

// ---------------------------------------------------------------------------
// (b) the permutation property with folders, dirty and deleted documents, and
//     chunked batches (a seeded search)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TOp {
    Move(usize, usize),
    Twice(usize, usize),
    Swap(usize, usize),
    Rot3(usize, usize, usize),
    Folder(usize),
}

const INIT: [(&str, &str); 7] = [
    ("a.txt", "c0\n"),
    ("b.txt", "c1\n"),
    ("c.txt", "c2\n"),
    ("d.txt", "c3\n"),
    ("sub/f.txt", "c4\n"),
    ("sub/g.txt", "c5\n"),
    ("other/f.txt", "c6\n"),
];
const SLOTS: [&str; 4] = ["e.txt", "sub2/f.txt", "x/a.txt", "other/g.txt"];
const FOLDERS: [&str; 2] = ["sub", "other"];

#[derive(Clone, Debug)]
struct Tree {
    root: PathBuf,
    where_: Vec<Option<String>>,
    events: Vec<Ev>,
}

impl Tree {
    fn new(root: &Path, gone: &[bool]) -> Self {
        Tree {
            root: root.to_path_buf(),
            where_: INIT
                .iter()
                .enumerate()
                .map(|(index, (rel, _))| (!gone[index]).then(|| rel.to_string()))
                .collect(),
            events: Vec::new(),
        }
    }

    fn mv(&mut self, from: &str, to: &str) {
        let (f, t) = (self.root.join(from), self.root.join(to));
        std::fs::create_dir_all(t.parent().unwrap()).unwrap();
        std::fs::rename(&f, &t).unwrap();
        self.events.push(renamed(&f, &t));
    }

    fn evict(&mut self, to: &str) {
        for w in self.where_.iter_mut() {
            if w.as_deref() == Some(to) {
                *w = None;
            }
        }
    }

    fn exists(&self, i: usize) -> Option<String> {
        self.where_[i].clone()
    }

    /// The destination of `Move` / `Twice`: a free slot, or the path of another content
    /// (the move replaces that file).
    fn target(&self, i: usize, s: usize) -> Option<String> {
        if s < SLOTS.len() {
            Some(SLOTS[s].to_string())
        } else {
            let other = s - SLOTS.len();
            (other != i)
                .then(|| self.where_[other].clone())
                .flatten()
        }
    }

    fn dir_exists(&self, dir: &str) -> bool {
        self.root.join(dir).is_dir()
    }

    fn re_prefix(&mut self, from: &str, to: &str) {
        for w in self.where_.iter_mut() {
            if let Some(path) = w
                && let Some(rest) = path.strip_prefix(&format!("{from}/"))
            {
                *path = format!("{to}/{rest}");
            }
        }
    }

    fn apply(&mut self, op: TOp) -> bool {
        match op {
            TOp::Move(i, s) => {
                let (Some(from), Some(to)) = (self.exists(i), self.target(i, s)) else {
                    return false;
                };
                if from == to {
                    return false;
                }
                self.evict(&to);
                self.mv(&from, &to);
                self.where_[i] = Some(to);
            }
            TOp::Twice(i, s) => {
                let (Some(from), Some(to)) = (self.exists(i), self.target(i, s)) else {
                    return false;
                };
                if from == to {
                    return false;
                }
                self.evict(&to);
                self.mv(&from, &to);
                let origin = self.root.join(&from);
                std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
                std::fs::write(&origin, "T\n").unwrap();
                self.mv(&from, &to);
                self.where_[i] = None;
            }
            TOp::Swap(i, j) => {
                let (Some(pi), Some(pj)) = (self.exists(i), self.exists(j)) else {
                    return false;
                };
                if i == j {
                    return false;
                }
                self.mv(&pi, "t.txt");
                self.mv(&pj, &pi);
                self.mv("t.txt", &pj);
                self.where_[i] = Some(pj);
                self.where_[j] = Some(pi);
            }
            TOp::Rot3(i, j, k) => {
                let (Some(pi), Some(pj), Some(pk)) =
                    (self.exists(i), self.exists(j), self.exists(k))
                else {
                    return false;
                };
                if i == j || j == k || i == k {
                    return false;
                }
                self.mv(&pi, "t.txt");
                self.mv(&pk, &pi);
                self.mv(&pj, &pk);
                self.mv("t.txt", &pj);
                self.where_[i] = Some(pj);
                self.where_[j] = Some(pk);
                self.where_[k] = Some(pi);
            }
            TOp::Folder(f) => match f {
                0 | 1 => {
                    let from = FOLDERS[f];
                    if !self.dir_exists(from) || self.dir_exists("sub2") {
                        return false;
                    }
                    self.mv(from, "sub2");
                    self.re_prefix(from, "sub2");
                }
                _ => {
                    if !self.dir_exists("sub") || !self.dir_exists("other") {
                        return false;
                    }
                    self.mv("sub", "T");
                    self.mv("other", "sub");
                    self.mv("T", "other");
                    self.re_prefix("sub", "SWAPTMP");
                    self.re_prefix("other", "sub");
                    self.re_prefix("SWAPTMP", "other");
                }
            },
        }
        true
    }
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
    for (rel, text) in INIT {
        write(root, rel, text);
    }
}

struct Case {
    open_mask: u8,
    dirty_mask: u8,
    delete_mask: u8,
    ops: Vec<TOp>,
}

impl Case {
    fn text(&self) -> String {
        format!(
            "open={:07b} dirty={:07b} deleted={:07b} ops={:?}",
            self.open_mask, self.dirty_mask, self.delete_mask, self.ops
        )
    }
}

fn random_case(rng: &mut Rng) -> Case {
    let open_mask = (rng.next() as u8 | 1) & 0x7F;
    let dirty_mask = (rng.next() as u8) & open_mask;
    let delete_mask = (rng.next() as u8) & open_mask & !dirty_mask;
    let n = 1 + rng.below(5);
    let mut ops = Vec::new();
    for _ in 0..n {
        ops.push(match rng.below(5) {
            0 => TOp::Move(rng.below(7), rng.below(11)),
            1 => TOp::Twice(rng.below(7), rng.below(11)),
            2 => TOp::Swap(rng.below(7), rng.below(7)),
            3 => TOp::Rot3(rng.below(7), rng.below(7), rng.below(7)),
            _ => TOp::Folder(rng.below(3)),
        });
    }
    Case {
        open_mask,
        dirty_mask,
        delete_mask,
        ops,
    }
}

struct TreeRun {
    landing: Landing,
    bad: Vec<String>,
    contested: usize,
    events: usize,
    layout: Layout,
    detail: String,
}

fn run_tree_case(
    o: &Proj,
    case: &Case,
    order: Option<Vec<usize>>,
    chunk: Option<usize>,
    salt: usize,
) -> TreeRun {
    restore(&o.root);
    let _ = o.app.poll_events(Duration::ZERO);
    let mut docs: Vec<(usize, DocHandle)> = Vec::new();
    for (index, (rel, text)) in INIT.iter().enumerate() {
        if case.open_mask >> index & 1 == 1 {
            let dirty = case.dirty_mask >> index & 1 == 1;
            let edited = dirty.then(|| format!("{text}USER\n"));
            let doc = open_doc(o, rel, edited.as_deref());
            docs.push((index, doc));
        }
    }
    for (index, doc) in &docs {
        if case.delete_mask >> index & 1 == 1 {
            let path = o.root.join(INIT[*index].0);
            std::fs::remove_file(&path).unwrap();
            let out = inject(&o.app, o.p, &[removed(&path)]);
            assert_eq!(offers_in(&out, *doc), 1, "fixture: the first offer");
        }
    }
    let _ = drain(&o.app, 100);
    let mut gone = [false; 7];
    for (index, doc) in &docs {
        if case.delete_mask >> index & 1 == 1 {
            gone[*index] = true;
        }
    }
    let mut tree = Tree::new(&o.root, &gone);
    let applied: Vec<TOp> = case
        .ops
        .iter()
        .copied()
        .filter(|op| tree.apply(*op))
        .collect();
    let events = std::mem::take(&mut tree.events);
    let layout = layout(&events);
    let ordered: Vec<Ev> = order
        .map(|order| order.into_iter().map(|i| events[i].clone()).collect())
        .unwrap_or_else(|| events.clone());
    #[cfg(feature = "w83")]
    let contested = seam84poll::contested_of(&o.app, o.p, &ordered.iter().map(fs_event).collect::<Vec<_>>()).len();
    #[cfg(not(feature = "w83"))]
    let contested = 0usize;
    let out = match chunk {
        None => inject(&o.app, o.p, &ordered),
        Some(lead) => run_chunked(o, &ordered, lead, salt),
    };
    let named: Vec<(&str, DocHandle)> = docs
        .iter()
        .map(|(index, doc)| (INIT[*index].0, *doc))
        .collect();
    let landing = landing_of(o, &named);
    let handles: Vec<DocHandle> = docs.iter().map(|(_, doc)| *doc).collect();
    let mut bad = violations(o, &handles);
    for (index, doc) in &docs {
        if case.dirty_mask >> index & 1 == 1 {
            let s = snap(&o.app, *doc);
            let want = format!("{}USER\n", INIT[*index].1);
            if !s.dirty || s.text != want {
                bad.push(format!(
                    "dirty document {} lost its edits: {}",
                    INIT[*index].0,
                    show(&s, &o.root)
                ));
            }
        }
    }
    let detail = format!(
        "{} applied={applied:?} events=[{}] order={:?} landing={} bad={bad:?}",
        case.text(),
        events_text(&o.root, &events),
        ordered
            .iter()
            .map(|e| relp(&e.1, &o.root))
            .collect::<Vec<_>>(),
        landing_text(&landing),
    );
    for doc in handles {
        let _ = o.app.close_document(o.p, doc, DirtyPolicy::Discard);
    }
    TreeRun {
        landing,
        bad,
        contested,
        events: events.len(),
        layout,
        detail,
    }
}

fn permutation_search(failures: &mut Vec<String>) {
    let cases = std::env::var("W84_CASES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(240);
    let mut rng = Rng(0x84_2026_1220);
    let o = open_project("w84b-permutation-search", &INIT);
    seam82::take_watcher(&o.app, o.p);
    let mut perm_fail = Vec::new();
    let mut chunk_fail = Vec::new();
    let mut invariant_fail = Vec::new();
    let mut chunked_runs = 0usize;
    let mut contested_cases = 0usize;
    let mut folder_cases = 0usize;
    let mut total_events = 0usize;
    let mut nested_cases = 0usize;
    let mut other_history = 0usize;
    let mut cut_groups = 0usize;
    let mut cut_fail: Vec<String> = Vec::new();
    let started = Instant::now();
    for case_index in 0..cases {
        let case = random_case(&mut rng);
        folder_cases += usize::from(case.ops.iter().any(|op| matches!(op, TOp::Folder(_))));
        let disk = run_tree_case(&o, &case, None, None, 0);
        total_events += disk.events;
        contested_cases += usize::from(disk.contested > 0);
        nested_cases += usize::from(!disk.layout.nested.is_empty());
        if !disk.bad.is_empty() {
            invariant_fail.push(format!(
                "case {case_index} disk order: {:?} | {}",
                disk.bad, disk.detail
            ));
        }
        for (tag, seed) in [("reversed", 0u64), ("shuffle1", 7u64), ("shuffle2", 99u64)] {
            let n = disk.events;
            let order: Vec<usize> = match tag {
                "reversed" => (0..n).rev().collect(),
                _ => shuffled(n, seed.wrapping_mul(case_index as u64 + 1)),
            };
            if !causal_order(&disk.layout, &order) {
                other_history += 1;
                continue;
            }
            let run = run_tree_case(&o, &case, Some(order), None, 1);
            if !run.bad.is_empty() {
                invariant_fail.push(format!(
                    "case {case_index} {tag}: {:?} | {}",
                    run.bad, run.detail
                ));
            } else if run.landing != disk.landing {
                perm_fail.push(format!(
                    "case {case_index} {tag}: {} | disk: {} | {}",
                    landing_text(&run.landing),
                    landing_text(&disk.landing),
                    disk.detail
                ));
            }
        }
        for lead in 0..=disk.events.min(5) {
            chunked_runs += 1;
            let cut = cuts_a_group(&disk.layout, lead);
            cut_groups += usize::from(cut);
            let run = run_tree_case(&o, &case, None, Some(lead), 2);
            if !run.bad.is_empty() {
                invariant_fail.push(format!(
                    "case {case_index} chunked after {lead}: {:?} | {}",
                    run.bad, run.detail
                ));
            } else if run.landing != disk.landing {
                let text = format!(
                    "case {case_index} split after {lead} ({}): {} | one chunk: {} | {}",
                    if cut { "cuts a contest group" } else { "no contest group cut" },
                    landing_text(&run.landing),
                    landing_text(&disk.landing),
                    disk.detail
                );
                if cut {
                    cut_fail.push(text);
                } else {
                    chunk_fail.push(text);
                }
            }
        }
    }
    close(&o);
    info(
        "w84b-permutation-search-coverage",
        format!(
            "cases={cases} events={total_events} folder_cases={folder_cases} nested_cases={nested_cases} contested_cases={contested_cases} chunked_runs={chunked_runs} splits_cutting_a_contest_group={cut_groups} non_causal_orders_skipped={other_history} took={} s",
            started.elapsed().as_secs()
        ),
    );
    check(
        failures,
        "w84b-random-batches-with-folders-dirty-and-deleted-documents-land-the-same-in-every-causal-order",
        perm_fail.is_empty(),
        format!(
            "cases={cases} nested_cases={nested_cases} non_causal_orders_skipped={other_history} order_dependent={} first={:?}",
            perm_fail.len(),
            perm_fail.iter().take(3).collect::<Vec<_>>()
        ),
    );
    check(
        failures,
        "w84b-the-invariants-hold-in-every-order-and-every-chunk-split",
        invariant_fail.is_empty(),
        format!(
            "cases={cases} runs={} breaks={} first={:?}",
            cases * 4 + chunked_runs,
            invariant_fail.len(),
            invariant_fail.iter().take(3).collect::<Vec<_>>()
        ),
    );
    info(
        "w84b-chunked-batches-versus-one-chunk",
        format!(
            "chunked_runs={chunked_runs} splits_cutting_a_contest_group={cut_groups} differ_where_a_group_is_cut={} first_cut={:?} differ_without_a_cut={} first={:?}",
            cut_fail.len(),
            cut_fail.iter().take(2).collect::<Vec<_>>(),
            chunk_fail.len(),
            chunk_fail.iter().take(4).collect::<Vec<_>>()
        ),
    );
    check(
        failures,
        "w84b-a-stored-batch-split-over-two-poll-chunks-lands-like-one-chunk",
        chunk_fail.is_empty(),
        format!(
            "chunked_runs={chunked_runs} splits_cutting_a_contest_group={cut_groups} differing={} first={:?}",
            chunk_fail.len(),
            chunk_fail.iter().take(3).collect::<Vec<_>>()
        ),
    );
}

// ---------------------------------------------------------------------------
// (c) the deleted-in-place loser under its keeper: everything the UI does next
// ---------------------------------------------------------------------------

fn keeper_held(failures: &mut Vec<String>) {
    let o = open_project("w84c-loser-under-keeper", &LOSER_FILES);
    let l = loser_in_place(&o);
    let p = l.p.clone();
    let save = o.app.save_document(l.y).map_err(|e| e.code);
    let before_answer = snap(&o.app, l.y);
    let _ = o.app.resolve_conflict(l.y, ConflictResolution::KeepMine);
    let consented = o
        .app
        .save_document(l.y)
        .map_err(|e| (e.code, e.message.clone()));
    let reconciled = o.app.reconcile_moves().map_err(|e| e.code);
    let sy = snap(&o.app, l.y);
    let reopened = o.app.open_document(o.p, &p).map(|d| d.as_u64());
    let (_, source, sink) = shared_pair(41, "X\n");
    let shared_open = o
        .app
        .open_document_shared(o.p, &p, &OpenOpts::default(), source, sink)
        .map(|d| d.as_u64());
    let sx = snap(&o.app, l.x);
    check(
        failures,
        "w84c-while-the-keeper-holds-the-path-the-loser-cannot-save-is-not-healed-and-the-path-reopens-to-the-keeper",
        save == Err(ErrorCode::Conflict)
            && consented
                .as_ref()
                .err()
                .is_some_and(|(code, _)| *code == ErrorCode::Conflict)
            && reconciled == Ok(0)
            && detached_from(&before_answer, &p)
            && detached_from(&sy, &p)
            && sy.view == ConflictView::Clean
            && sy.prompt == "none"
            && sy.text == "Y\n"
            && reopened == Ok(l.x.as_u64())
            && shared_open == Ok(l.x.as_u64())
            && sx.path == p
            && !sx.deleted
            && sx.view == ConflictView::Clean
            && sx.text == "X\n"
            && disk_text(&p) == "X\n"
            && seam84::live_docs(&o.app, o.p, &p) == vec![l.x],
        format!(
            "save={save:?} consented_save={:?} reconcile={reconciled:?} y={} reopened={reopened:?} shared_open={shared_open:?} x={}",
            consented.as_ref().err().map(|(code, message)| format!("{code:?} {message}")),
            show(&sy, &o.root),
            show(&sx, &o.root)
        ),
    );
    let reloaded = o
        .app
        .reload_document(l.y)
        .map(|d| d.as_u64())
        .map_err(|e| e.code);
    let y_open = o.app.document(l.y).is_ok();
    check(
        failures,
        "w84c-reload-of-the-loser-refuses-and-leaves-it-detached",
        reloaded == Err(ErrorCode::NotFound)
            && y_open
            && detached_from(&snap(&o.app, l.y), &p)
            && seam84::live_docs(&o.app, o.p, &p) == vec![l.x],
        format!(
            "reload={reloaded:?} loser_open={y_open} live_at_p={:?}",
            seam84::live_docs(&o.app, o.p, &p)
        ),
    );
    close(&o);

    for answer in ["offered", "dismissed"] {
        let o = open_project(
            &format!("w84c-loser-follow-own-path-{answer}"),
            &LOSER_FILES,
        );
        let l = loser_in_place(&o);
        if answer == "dismissed" {
            assert_eq!(
                o.app.dismiss_move_candidates(l.y).map_err(|e| e.code),
                Err(ErrorCode::Conflict),
                "a detached document carries no prompt to dismiss"
            );
        }
        let before = snap(&o.app, l.y);
        let followed = o
            .app
            .follow_move(l.y, &l.p)
            .map_err(|e| (e.code, e.message.clone()));
        let out = drain(&o.app, 300);
        let sy = snap(&o.app, l.y);
        let x_gone = o.app.document(l.x).is_err();
        check(
            failures,
            &format!(
                "w84c-follow-of-the-loser-onto-the-path-it-shares-with-its-keeper-refuses-and-changes-nothing-{answer}"
            ),
            followed.as_ref().err().is_some_and(|(code, _)| *code == ErrorCode::Conflict)
                && closed_in(&out, l.x) == 0
                && !x_gone
                && show(&sy, &o.root) == show(&before, &o.root)
                && detached_from(&sy, &l.p)
                && seam84::live_docs(&o.app, o.p, &l.p) == vec![l.x]
                && seam84::live_shared_paths(&o.app, o.p).is_empty(),
            format!(
                "before={} follow={:?} keeper_closed={} y={} events=[{}]",
                show(&before, &o.root),
                followed.as_ref().err().map(|(code, message)| format!("{code:?} {message}")),
                closed_in(&out, l.x),
                show(&sy, &o.root),
                texts_of(&out)
            ),
        );
        close(&o);
    }

    let o = open_project("w84c-loser-follow-away", &LOSER_FILES);
    let l = loser_in_place(&o);
    let y2 = write(&o.root, "found.txt", "Y\n");
    let before = snap(&o.app, l.y);
    let followed = o
        .app
        .follow_move(l.y, &y2)
        .map_err(|e| (e.code, e.message.clone()));
    let out = drain(&o.app, 300);
    let (sy, sx) = (snap(&o.app, l.y), snap(&o.app, l.x));
    check(
        failures,
        "w84c-follow-of-the-loser-to-its-own-file-elsewhere-refuses-and-leaves-the-keeper-alone",
        followed.as_ref().err().is_some_and(|(code, _)| *code == ErrorCode::Conflict)
            && closed_in(&out, l.x) == 0
            && show(&sy, &o.root) == show(&before, &o.root)
            && sx.path == l.p
            && !sx.deleted
            && sx.view == ConflictView::Clean
            && sx.text == "X\n"
            && seam84::live_shared_paths(&o.app, o.p).is_empty(),
        format!(
            "follow={:?} y={} x={} events=[{}]",
            followed.as_ref().err().map(|(code, message)| format!("{code:?} {message}")),
            show(&sy, &o.root),
            show(&sx, &o.root),
            texts_of(&out)
        ),
    );
    close(&o);
}

fn keeper_closed(failures: &mut Vec<String>) {
    let o = open_project("w84c-keeper-closed", &LOSER_FILES);
    let l = loser_in_place(&o);
    let p = l.p.clone();
    let closed = o
        .app
        .close_document(o.p, l.x, DirtyPolicy::Discard)
        .map_err(|e| e.code);
    let echo = drain(&o.app, 250);
    let before = snap(&o.app, l.y);
    let reopened = o
        .app
        .open_document(o.p, &p)
        .map(|d| (d.as_u64(), show(&snap(&o.app, d), &o.root)))
        .map_err(|e| e.code);
    let (_, source, sink) = shared_pair(42, "X\n");
    let shared_open = o
        .app
        .open_document_shared(o.p, &p, &OpenOpts::default(), source, sink)
        .map(|d| (d.as_u64(), show(&snap(&o.app, d), &o.root)))
        .map_err(|e| (e.code, e.message.clone()));
    let live = seam84::live_docs(&o.app, o.p, &p);
    check(
        failures,
        "w84c-once-the-keeper-is-closed-opening-the-path-yields-one-live-document-with-the-files-bytes",
        closed.is_ok()
            && reopened
                .as_ref()
                .is_ok_and(|(_, text)| text.contains("view=Clean") && text.contains("text=\"X\\n\"") && !text.contains("deleted=true"))
            && shared_open.is_ok()
            && live.len() == 1
            && seam84::live_shared_paths(&o.app, o.p).is_empty(),
        format!(
            "closed={closed:?} loser_before={} reopened={reopened:?} shared_open={:?} live_at_p={live:?} echo=[{}]",
            show(&before, &o.root),
            shared_open
                .as_ref()
                .map(|(_, text)| text.clone())
                .map_err(|(code, message)| format!("{code:?} {message}")),
            texts_of(&echo)
        ),
    );
    let reconciled = o.app.reconcile_moves().map_err(|e| e.code);
    let healed = snap(&o.app, l.y);
    let live_after = seam84::live_docs(&o.app, o.p, &p);
    check(
        failures,
        "w84c-once-the-keeper-is-closed-reconcile-moves-leaves-the-detached-document-detached",
        reconciled.is_ok()
            && show(&healed, &o.root) == show(&before, &o.root)
            && detached_from(&healed, &p)
            && live_after.len() == 1,
        format!(
            "reconcile={reconciled:?} y={} live_at_p={live_after:?}",
            show(&healed, &o.root)
        ),
    );
    close(&o);
}

fn rename_file_over_the_loser(failures: &mut Vec<String>) {
    let o = open_project("w84c-rename-file-over-the-loser", &LOSER_FILES);
    let l = loser_in_place(&o);
    let p = l.p.clone();
    let z = o.root.join("z.txt");
    let report = o
        .app
        .rename_file(o.p, &p, &z)
        .map(|r| r.to.map(|path| relp(&path, &o.root)))
        .map_err(|e| (e.code, e.message.clone()));
    let mid = (snap(&o.app, l.x), snap(&o.app, l.y));
    let echo = drain(&o.app, 1200);
    let after = (snap(&o.app, l.x), snap(&o.app, l.y));
    let live_z = seam84::live_docs(&o.app, o.p, &z);
    let save_x = o
        .app
        .save_document(l.x)
        .map(|_| ())
        .map_err(|e| (e.code, e.message.clone()));
    let live_z_after = seam84::live_docs(&o.app, o.p, &z);
    check(
        failures,
        "w84c-an-in-ide-rename-of-the-shared-path-keeps-one-live-document-per-path",
        report == Ok(Some("z.txt".to_string()))
            && live_z.len() == 1
            && live_z == vec![l.x]
            && seam84::live_shared_paths(&o.app, o.p).is_empty()
            && detached_from(&after.1, &p)
            && show(&after.1, &o.root) == show(&mid.1, &o.root)
            && naming(&echo, l.y).is_empty()
            && save_x.is_ok(),
        format!(
            "report={report:?} mid={} | {} after_echo={} | {} live_at_z={live_z:?} save_keeper={:?} live_at_z_after={live_z_after:?} echo=[{}]",
            show(&mid.0, &o.root),
            show(&mid.1, &o.root),
            show(&after.0, &o.root),
            show(&after.1, &o.root),
            save_x.as_ref().err().map(|(code, message)| format!("{code:?} {message}")),
            texts_of(&echo)
        ),
    );
    let _ = write(&o.root, "w84-trigger.txt", "n\n");
    let more = drain(&o.app, 1200);
    let settled = (snap(&o.app, l.x), snap(&o.app, l.y));
    let live_z_settled = seam84::live_docs(&o.app, o.p, &z);
    info(
        "w84c-an-in-ide-rename-over-the-loser-then-the-next-watcher-batch",
        format!(
            "x={} | y={} live_at_z={live_z_settled:?} events=[{}]",
            show(&settled.0, &o.root),
            show(&settled.1, &o.root),
            texts_of(&more)
        ),
    );
    close(&o);
}

fn delete_and_restore(failures: &mut Vec<String>) {
    let o = open_project("w84c-delete-file", &LOSER_FILES);
    let l = loser_in_place(&o);
    let deleted = o
        .app
        .delete_file(o.p, &l.p, DirtyPolicy::Discard)
        .map_err(|e| e.code);
    let (x_gone, y_gone) = (o.app.document(l.x).is_err(), o.app.document(l.y).is_err());
    check(
        failures,
        "w84c-delete-file-of-the-shared-path-closes-the-keeper-and-leaves-the-detached-document",
        deleted.is_ok()
            && x_gone
            && !y_gone
            && detached_from(&snap(&o.app, l.y), &l.p)
            && !l.p.exists(),
        format!(
            "deleted={deleted:?} x_gone={x_gone} y_gone={y_gone} file_exists={}",
            l.p.exists()
        ),
    );
    close(&o);

    let o = open_project("w84c-delete-file-saveall-dirty-loser", &LOSER_FILES);
    let l = loser_in_place(&o);
    o.app.document_edited(l.y, "Y\nTYPED\n").expect("type in the detached document");
    let before = snap(&o.app, l.y);
    let deleted = o
        .app
        .delete_file(o.p, &l.p, DirtyPolicy::SaveAll)
        .map_err(|e| (e.code, e.message.clone()));
    let (x_open, y_open) = (o.app.document(l.x).is_ok(), o.app.document(l.y).is_ok());
    check(
        failures,
        "w84c-delete-file-saveall-of-the-former-path-closes-the-keeper-and-leaves-the-detached-document",
        deleted.is_ok()
            && !x_open
            && y_open
            && show(&snap(&o.app, l.y), &o.root) == show(&before, &o.root)
            && !l.p.exists(),
        format!(
            "deleted={:?} x_open={x_open} y_open={y_open} disk={:?}",
            deleted
                .as_ref()
                .map(|_| ())
                .map_err(|(code, message)| format!("{code:?} {message}")),
            disk_text(&l.p)
        ),
    );
    close(&o);

    let o = open_project("w84c-session-restore", &LOSER_FILES);
    let l = loser_in_place(&o);
    let root = o.root.clone();
    let app = o.app.clone();
    let project = o.p;
    let closed = app
        .close_project(project, DirtyPolicy::Discard)
        .map(|_| ())
        .map_err(|e| e.code);
    drop(o);
    let reopened = app.open_project(&root, TrustDecision::Untrusted);
    let mut at_p = Vec::new();
    let mut total = 0usize;
    if let Ok(handle) = reopened {
        let _ = drain(&app, 1500);
        let docs = app.documents(handle);
        total = docs.len();
        at_p = docs
            .iter()
            .filter(|d| d.path == l.p)
            .map(|d| (d.handle.as_u64(), d.conflict))
            .collect();
        let _ = app.close_project(handle, DirtyPolicy::Discard);
    }
    check(
        failures,
        "w84c-a-session-restore-of-the-shared-path-opens-one-document-there",
        closed.is_ok() && reopened.is_ok() && at_p.len() == 1,
        format!(
            "closed={closed:?} reopened={} documents={total} at_p={at_p:?}",
            reopened.is_ok()
        ),
    );
}

// ---------------------------------------------------------------------------
// (d) end to end with the real watcher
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
    let name = f.file_name().unwrap().to_string_lossy().into_owned();
    match editor {
        Editor::Vim => {
            std::fs::write(root.join("4913"), "").unwrap();
            std::fs::remove_file(root.join("4913")).unwrap();
            std::fs::rename(f, dir.join(format!("{name}~"))).unwrap();
            std::fs::write(f, text).unwrap();
        }
        Editor::Emacs => {
            std::fs::rename(f, dir.join(format!("{name}~"))).unwrap();
            std::fs::write(dir.join(format!("#{name}#")), "partial").unwrap();
            std::fs::write(f, text).unwrap();
            std::fs::remove_file(dir.join(format!("#{name}#"))).unwrap();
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

/// A real-watcher file swap (admitted as a closed chain), then the editor save shape at the
/// carried path: clean and dirty.
fn real_swap_then_editor_save(failures: &mut Vec<String>, editor: Editor, dirty: bool) {
    let o = open_project(
        &format!("w84d-real-swap-{editor:?}-{dirty}"),
        &[("f.txt", "V1\n"), ("g.txt", "G\n")],
    );
    let (f, g) = (o.root.join("f.txt"), o.root.join("g.txt"));
    let doc = open_doc(&o, "f.txt", dirty.then_some("USER EDITS\n"));
    let other = open_doc(&o, "g.txt", None);
    let _ = drain(&o.app, 300);
    let t = o.root.join("t");
    std::fs::rename(&f, &t).unwrap();
    std::fs::rename(&g, &f).unwrap();
    std::fs::rename(&t, &g).unwrap();
    let swap_out = drain(&o.app, 1500);
    let (sd, so) = (snap(&o.app, doc), snap(&o.app, other));
    let admitted = sd.path == g
        && so.path == f
        && !sd.deleted
        && !so.deleted
        && sd.view == ConflictView::Clean
        && so.view == ConflictView::Clean
        && sd.text == if dirty { "USER EDITS\n" } else { "V1\n" }
        && so.text == "G\n";
    let new_text = match editor {
        Editor::Vim => "VIM\n",
        Editor::Emacs => "EMACS\n",
        Editor::VsCode => "VSCODE\n",
        Editor::JetBrains => "JB\n",
    };
    let carried = g;
    editor_shape(&o.root, &carried, new_text, editor);
    let out = drain(&o.app, 1800);
    let mut s = snap(&o.app, doc);
    let mut final_ok = s.path == carried
        && if dirty {
            s.view == ConflictView::ChangedOnDisk && s.text == "USER EDITS\n"
        } else {
            s.view == ConflictView::Clean && s.text == new_text
        };
    let mut saved = None;
    if dirty && s.path == carried && s.view == ConflictView::ChangedOnDisk {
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
            .is_some_and(|r| matches!(r, Ok(x) if x == "g.txt"))
            && disk_text(&carried) == "USER EDITS\n"
        {
            final_ok = true;
        }
        let _ = drain(&o.app, 300);
        s = snap(&o.app, doc);
    }
    check(
        failures,
        &format!(
            "w84d-after-a-real-watcher-swap-a-document-saved-by-{editor:?}-at-its-own-file-stays-on-it-dirty{dirty}"
        ),
        admitted
            && final_ok
            && offers_in(&out, doc) == 0
            && offers_in(&swap_out, doc) == 0
            && seam84::live_shared_paths(&o.app, o.p).is_empty()
            && seam82::live_docs_at(&o.app, o.p, &carried) == 1,
        format!(
            "admitted={admitted} after_swap={} other={} after_save={} disk={:?} saved={saved:?} swap_events=[{}] save_events=[{}]",
            show(&sd, &o.root),
            show(&so, &o.root),
            show(&s, &o.root),
            disk_text(&carried),
            texts_of(&swap_out),
            texts_of(&out)
        ),
    );
    close(&o);
}

/// What the real watcher delivers for disk operations, on a watcher of its own.
fn real_watcher_delivery(label: &str, files: &[(&str, &str)], ops: fn(&Path)) -> Vec<String> {
    let fx = fixture(&format!("w84d-delivery-{label}"));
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
        if let Ok(Some(watch_seam::WatchEvent::Batch(events))) = w.poll()
            && !events.is_empty()
        {
            batches.push(format!(
                "[{}]",
                events
                    .iter()
                    .map(|e| format!(
                        "{:?}:{}{}",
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
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_dir_all(&fx.base);
    batches
}

fn inner_out_then_folder_renamed(root: &Path) {
    std::fs::rename(root.join("sub/inner"), root.join("x")).unwrap();
    std::fs::rename(root.join("sub"), root.join("sub2")).unwrap();
}

const REAL_CONTESTED: [(&str, &str); 2] = [("sub/inner/f.txt", "F\n"), ("sub/g.txt", "G\n")];

fn real_contested_folder_composition(failures: &mut Vec<String>) {
    let mut own = 0usize;
    let mut samples = Vec::new();
    for run in 0..5usize {
        let delivery = real_watcher_delivery(
            &format!("inner-out-{run}"),
            &REAL_CONTESTED,
            inner_out_then_folder_renamed,
        );
        samples.push(format!("{delivery:?}"));
        let o = open_project(
            &format!("w84d-real-inner-out-{run}"),
            &REAL_CONTESTED,
        );
        let f = open_doc(&o, "sub/inner/f.txt", None);
        let g = open_doc(&o, "sub/g.txt", None);
        let _ = drain(&o.app, 300);
        inner_out_then_folder_renamed(&o.root);
        let out = drain(&o.app, 1800);
        let (sf, sg) = (snap(&o.app, f), snap(&o.app, g));
        let on_own = sf.path == o.root.join("x/f.txt")
            && sg.path == o.root.join("sub2/g.txt")
            && !sf.deleted
            && !sg.deleted;
        own += usize::from(on_own);
        let bad = violations(&o, &[f, g]);
        info(
            &format!("w84d-real-watcher-inner-folder-out-then-outer-renamed-run{run}"),
            format!(
                "on_own_files={on_own} bad={bad:?} f={} g={} events=[{}]",
                show(&sf, &o.root),
                show(&sg, &o.root),
                texts_of(&out)
            ),
        );
        check(
            failures,
            &format!(
                "w84d-a-real-watcher-inner-folder-moved-out-then-its-outer-folder-renamed-keeps-each-document-on-its-own-file-run{run}"
            ),
            bad.is_empty() && on_own,
            format!(
                "delivery={delivery:?} docs={}",
                docs_report_of(&o, &[f, g])
            ),
        );
        close(&o);
    }
    info(
        "w84d-real-watcher-delivery-of-inner-folder-out-then-outer-folder-renamed-5-runs",
        format!("on_own_files={own} deliveries={samples:?}"),
    );
}

fn docs_report_of(o: &Proj, docs: &[DocHandle]) -> String {
    docs.iter()
        .map(|d| show(&snap(&o.app, *d), &o.root))
        .collect::<Vec<_>>()
        .join(" | ")
}

fn file_into_folder_then_folder_renamed(root: &Path) {
    std::fs::rename(root.join("f.txt"), root.join("sub/h.txt")).unwrap();
    std::fs::rename(root.join("sub"), root.join("sub2")).unwrap();
}

fn real_file_into_folder(failures: &mut Vec<String>) {
    let delivery = real_watcher_delivery(
        "file-into-folder",
        &INTO_FOLDER,
        file_into_folder_then_folder_renamed,
    );
    let o = open_project("w84d-real-file-into-folder", &INTO_FOLDER);
    let f = open_doc(&o, "f.txt", None);
    let g = open_doc(&o, "sub/g.txt", None);
    let _ = drain(&o.app, 300);
    file_into_folder_then_folder_renamed(&o.root);
    let out = drain(&o.app, 1800);
    let (sf, sg) = (snap(&o.app, f), snap(&o.app, g));
    let bad = violations(&o, &[f, g]);
    info(
        "w84d-a-real-watcher-file-moved-into-a-folder-then-the-folder-renamed",
        format!(
            "delivery={delivery:?} f={} g={} offers_f={} candidates_f={:?} bad={bad:?} events=[{}]",
            show(&sf, &o.root),
            show(&sg, &o.root),
            offers_in(&out, f),
            out.iter()
                .filter_map(|e| match e {
                    AppEvent::MoveCandidates { doc, candidates } if *doc == f => Some(
                        candidates
                            .iter()
                            .map(|c| relp(&c.path, &o.root))
                            .collect::<Vec<_>>(),
                    ),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            texts_of(&out)
        ),
    );
    check(
        failures,
        "w84d-a-real-watcher-file-moved-into-a-folder-then-the-folder-renamed-keeps-the-invariants",
        bad.is_empty()
            && sg.path == o.root.join("sub2/g.txt")
            && sg.view == ConflictView::Clean
            && sg.text == "G\n",
        format!("delivery={delivery:?} docs={}", docs_report_of(&o, &[f, g])),
    );
    close(&o);
}

pub fn run_all(failures: &mut Vec<String>) {
    compositions(failures);
    permutation_search(failures);
    keeper_held(failures);
    keeper_closed(failures);
    rename_file_over_the_loser(failures);
    delete_and_restore(failures);
    for editor in [
        Editor::Vim,
        Editor::Emacs,
        Editor::VsCode,
        Editor::JetBrains,
    ] {
        for dirty in [false, true] {
            real_swap_then_editor_save(failures, editor, dirty);
        }
    }
    real_contested_folder_composition(failures);
    real_file_into_folder(failures);
}
