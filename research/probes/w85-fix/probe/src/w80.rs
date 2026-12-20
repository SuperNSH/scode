#![allow(dead_code)]
use super::*;
use scode_workspace::FsEventKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct Snap {
    path: PathBuf,
    view: ConflictView,
    dirty: bool,
    text: String,
    prompt: String,
    deleted: bool,
    consented: bool,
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
    }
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

fn modified(p: &Path) -> Ev {
    (FsEventKind::Modified, p.to_path_buf(), None)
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
    all_of(app, out, polls)
}

fn all_of(app: &App, mut out: Vec<AppEvent>, polls: usize) -> (Vec<AppEvent>, usize) {
    let echo = drain(app, 700);
    out.extend(echo);
    (out, polls)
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

fn closed_in(out: &[AppEvent], doc: DocHandle) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::DocumentClosed { doc: d, .. } if *d == doc))
        .count()
}

fn text_of(e: &AppEvent) -> String {
    let full = format!("{e:?}");
    full.chars().take(200).collect()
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

fn shared(o: &Proj) -> String {
    format!(
        "{:?}",
        seam79::shared_paths(&o.app, o.p)
            .iter()
            .map(|p| relp(p, &o.root))
            .collect::<Vec<_>>()
    )
}

fn docs_report(o: &Proj, docs: &[DocHandle]) -> String {
    docs.iter()
        .map(|d| show(&snap(&o.app, *d), &o.root))
        .collect::<Vec<_>>()
        .join(" | ")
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
                bad.push(format!("clean document differs from its file: {}", show(&s, &o.root)));
            }
        } else if s.view != ConflictView::DeletedOnDisk {
            bad.push(format!("missing file not surfaced: {}", show(&s, &o.root)));
        }
    }
    bad
}

// ---------------------------------------------------------------------------
// (a) the look-ahead and the release: a chain through an open document onto a
//     blocked end, with a second arrival on the released document's origin
// ---------------------------------------------------------------------------

const CHAIN_FILES: [(&str, &str); 4] = [
    ("sub/d.txt", "D\n"),
    ("sub/e.txt", "E\n"),
    ("f.txt", "F\n"),
    ("sub/g.txt", "G\n"),
];

struct Chain {
    d: DocHandle,
    e: DocHandle,
    f: DocHandle,
    g: DocHandle,
    pd: PathBuf,
    pe: PathBuf,
    pf: PathBuf,
    pg: PathBuf,
}

fn chain_fixture(label: &str) -> (Proj, Chain) {
    let o = open_project(label, &CHAIN_FILES);
    let (pd, pe, pf, pg) = (
        o.root.join("sub/d.txt"),
        o.root.join("sub/e.txt"),
        o.root.join("f.txt"),
        o.root.join("sub/g.txt"),
    );
    let d = open_doc(&o, "sub/d.txt", None);
    let e = open_doc(&o, "sub/e.txt", None);
    let f = open_doc(&o, "f.txt", None);
    let g = open_doc(&o, "sub/g.txt", None);
    let _ = drain(&o.app, 300);
    (
        o,
        Chain {
            d,
            e,
            f,
            g,
            pd,
            pe,
            pf,
            pg,
        },
    )
}

/// g -> e (e open), f -> g, e (now g's bytes) -> d (d open).
fn chain_disk_ops(c: &Chain) -> Vec<Ev> {
    std::fs::rename(&c.pg, &c.pe).unwrap();
    std::fs::rename(&c.pf, &c.pg).unwrap();
    std::fs::rename(&c.pe, &c.pd).unwrap();
    vec![
        renamed(&c.pg, &c.pe),
        renamed(&c.pf, &c.pg),
        renamed(&c.pe, &c.pd),
    ]
}

fn chain_docs(c: &Chain) -> Vec<DocHandle> {
    vec![c.d, c.e, c.f, c.g]
}

fn lookahead_release(failures: &mut Vec<String>) {
    // (a1) one batch, seam, the watcher's own order
    {
        let (o, c) = chain_fixture("w80a-chain-release");
        let events = chain_disk_ops(&c);
        let out = inject(&o.app, o.p, &events);
        let bad = violations(&o, &chain_docs(&c));
        let docs_now = docs_report(&o, &chain_docs(&c));
        let first_at_g = seam78::docs_at_path(&o.app, o.p, &c.pg).first().copied();
        let opened = o.app.open_document(o.p, &c.pg).map_err(|e| e.code);
        let echo = drain(&o.app, 1500);
        let bad_after_echo = violations(&o, &chain_docs(&c));
        check(
            failures,
            "w80a-a-chain-through-an-open-document-onto-a-blocked-end-with-a-second-arrival-on-the-origin-keeps-one-document-per-path",
            bad.is_empty() && bad_after_echo.is_empty(),
            format!(
                "bad={bad:?} bad_after_echo={bad_after_echo:?} docs={} docs_per_path={:?} open_document(g)={:?} first_doc_at_g={:?} events={} echo={}",
                docs_now,
                seam79::docs_per_path(&o.app, o.p).iter().map(|(p, n)| (relp(p, &o.root), *n)).collect::<Vec<_>>(),
                opened.map(|d| d.as_u64()).map_err(|e| format!("{e:?}")),
                first_at_g.map(|d| d.as_u64()),
                texts_of(&out),
                texts_of(&echo)
            ),
        );
        let at_g = seam78::docs_at_path(&o.app, o.p, &c.pg);
        if at_g.len() == 2 {
            let (other, dup) = (at_g[0], at_g[1]);
            o.app.document_edited(dup, "EDITED IN THE DUPLICATE\n").unwrap();
            let saved = o.app.save_document(dup).map(|r| relp(&r.path, &o.root)).map_err(|e| e.code);
            let after = drain(&o.app, 900);
            let so = snap(&o.app, other);
            let conflict_events = views_in(&after, other)
                .iter()
                .filter(|v| **v != ConflictView::Clean)
                .count();
            check(
                failures,
                "w80a-a-save-from-the-duplicate-document-silently-replaces-the-other-documents-file",
                !(saved.is_ok() && so.view == ConflictView::Clean && conflict_events == 0),
                format!(
                    "only_when_shared saved={saved:?} disk_g={:?} other={} conflict_events={conflict_events} events={}",
                    disk_text(&c.pg),
                    show(&so, &o.root),
                    texts_of(&after)
                ),
            );
        }
        close(&o);
    }
    // (a2) the same three renames in the first chunk of a 257-event batch: the
    // transient share is stored with the batch, the release happens at the end
    {
        let (o, c) = chain_fixture("w80a-chain-release-chunked");
        let mut events = fillers(&o.root, "w80a-f-", 0, 253);
        events.extend(chain_disk_ops(&c));
        assert_eq!(events.len(), 256);
        events.extend(fillers(&o.root, "w80a-t-", 0, 3));
        queue(&o.app, o.p, &events);
        assert_eq!(seam::pending_len(&o.app, o.p), 259);
        let _ = o.app.poll_events(Duration::from_millis(20));
        let mid_pending = seam::pending_len(&o.app, o.p);
        let mid_shared = seam79::shared_paths(&o.app, o.p)
            .iter()
            .map(|p| relp(p, &o.root))
            .collect::<Vec<_>>();
        let mid_batch = seam78::batch_in_progress(&o.app, o.p);
        let mid_open_e = o.app.open_document(o.p, &c.pe).map(|d| d.as_u64()).map_err(|e| e.code);
        let (out, polls) = poll_queued(&o.app, o.p);
        let bad = violations(&o, &chain_docs(&c));
        check(
            failures,
            "w80a-the-chain-split-inside-a-257-event-batch-keeps-one-document-per-path-at-the-batch-end",
            bad.is_empty() && polls == 1 && !seam78::batch_in_progress(&o.app, o.p),
            format!(
                "bad={bad:?} mid_pending={mid_pending} mid_shared={mid_shared:?} mid_batch={mid_batch} mid_open_document(e)={mid_open_e:?} docs={} events={}",
                docs_report(&o, &chain_docs(&c)),
                texts_of(&out)
            ),
        );
        close(&o);
    }
    // (a3) every order of the three renames (the debouncer's delivery order is not fixed)
    {
        let mut bad_orders = Vec::new();
        let mut details = Vec::new();
        for order in 0..6 {
            let (o, c) = chain_fixture(&format!("w80a-chain-order-{order}"));
            let evs = chain_disk_ops(&c);
            let (g, f, e) = (evs[0].clone(), evs[1].clone(), evs[2].clone());
            let events = match order {
                0 => vec![g.clone(), f.clone(), e.clone()],
                1 => vec![g.clone(), e.clone(), f.clone()],
                2 => vec![f.clone(), g.clone(), e.clone()],
                3 => vec![f.clone(), e.clone(), g.clone()],
                4 => vec![e.clone(), g.clone(), f.clone()],
                _ => vec![e.clone(), f.clone(), g.clone()],
            };
            let out = inject(&o.app, o.p, &events);
            let bad = violations(&o, &chain_docs(&c));
            if !bad.is_empty() {
                bad_orders.push(order);
            }
            details.push(format!(
                "order{order}[g>e,f>g,e>d / g>e,e>d,f>g / f>g,g>e,e>d / f>g,e>d,g>e / e>d,g>e,f>g / e>d,f>g,g>e] bad={bad:?} docs={}",
                docs_report(&o, &chain_docs(&c))
            ));
            let _ = texts_of(&out);
            close(&o);
        }
        check(
            failures,
            "w80a-every-delivery-order-of-the-chain-keeps-one-document-per-path",
            bad_orders.is_empty(),
            format!("bad_orders={bad_orders:?} {}", details.join(" || ")),
        );
    }
    // (a4) the real watcher
    {
        let (o, c) = chain_fixture("w80a-chain-release-real");
        let _ = chain_disk_ops(&c);
        let out = drain(&o.app, 1800);
        let bad = violations(&o, &chain_docs(&c));
        check(
            failures,
            "w80a-the-chain-through-the-real-watcher-keeps-one-document-per-path",
            bad.is_empty(),
            format!(
                "bad={bad:?} docs={} events={}",
                docs_report(&o, &chain_docs(&c)),
                texts_of(&out)
            ),
        );
        close(&o);
    }
}

/// A promise made by a pending folder rename that never vacates the path, and a
/// second arrival on the released document's origin: `a.txt -> sub/b.txt` (b open),
/// `c.txt -> a.txt`, `sub -> t` (a deleted-on-disk document sits at `t/b.txt`, so b's
/// carry is blocked). No two events form a chain the watcher's coalescer would collapse.
fn folder_promise(failures: &mut Vec<String>, real: bool) {
    let o = open_project(
        &format!("w80a-folder-promise-{real}"),
        &[("a.txt", "A\n"), ("c.txt", "C\n"), ("sub/b.txt", "B\n"), ("t/b.txt", "T\n")],
    );
    let (pa, pc, pb, sub, t, tb) = (
        o.root.join("a.txt"),
        o.root.join("c.txt"),
        o.root.join("sub/b.txt"),
        o.root.join("sub"),
        o.root.join("t"),
        o.root.join("t/b.txt"),
    );
    let a = open_doc(&o, "a.txt", None);
    let c = open_doc(&o, "c.txt", None);
    let b = open_doc(&o, "sub/b.txt", None);
    let td = open_doc(&o, "t/b.txt", None);
    let _ = drain(&o.app, 300);
    std::fs::remove_dir_all(&t).unwrap();
    let gone = inject(&o.app, o.p, &[removed(&t)]);
    let _ = drain(&o.app, 900);
    let st = snap(&o.app, td);
    assert!(
        st.deleted && st.path == tb,
        "fixture: the document at t/b.txt is deleted on disk ({})",
        show(&st, &o.root)
    );
    let _ = offers_in(&gone, td);
    std::fs::rename(&pa, &pb).unwrap();
    std::fs::rename(&pc, &pa).unwrap();
    std::fs::rename(&sub, &t).unwrap();
    let events = vec![renamed(&pa, &pb), renamed(&pc, &pa), renamed(&sub, &t)];
    let out = if real {
        drain(&o.app, 1800)
    } else {
        let out = inject(&o.app, o.p, &events);
        drain(&o.app, 1500);
        out
    };
    let docs = vec![a, c, b, td];
    let bad = violations(&o, &docs);
    let first_at_a = seam78::docs_at_path(&o.app, o.p, &pa).first().copied();
    let opened = o.app.open_document(o.p, &pa).map_err(|e| e.code);
    check(
        failures,
        &format!(
            "w80a-a-pending-folder-rename-that-never-vacates-the-path-plus-a-second-arrival-on-the-origin-keeps-one-document-per-path{}",
            if real { "-real-watcher" } else { "" }
        ),
        bad.is_empty(),
        format!(
            "bad={bad:?} docs={} docs_per_path={:?} open_document(a)={:?} first_doc_at_a={:?} disk_a={:?} disk_tb={:?} events={}",
            docs_report(&o, &docs),
            seam79::docs_per_path(&o.app, o.p).iter().map(|(p, n)| (relp(p, &o.root), *n)).collect::<Vec<_>>(),
            opened.map(|d| d.as_u64()).map_err(|e| format!("{e:?}")),
            first_at_a.map(|d| d.as_u64()),
            disk_text(&pa),
            disk_text(&tb),
            texts_of(&out)
        ),
    );
    close(&o);
}

// ---------------------------------------------------------------------------
// (b) answered removals through the in-IDE carry (`rename_file` of a folder)
// ---------------------------------------------------------------------------

fn rename_file_carry(failures: &mut Vec<String>, answer: &str) {
    let files: Vec<(&str, &str)> = match answer {
        "held" => vec![("sub/a.txt", "OLD\n"), ("sub/a.txt~", "OLD\n"), ("b.txt", "B\n")],
        _ => vec![("sub/a.txt", "OLD\n"), ("copy.txt", "OLD\n"), ("b.txt", "B\n")],
    };
    let o = open_project(&format!("w80b-rename-file-carry-{answer}"), &files);
    let (sub, sub2, sub3) = (
        o.root.join("sub"),
        o.root.join("sub2"),
        o.root.join("sub3"),
    );
    let a = sub.join("a.txt");
    let doc = open_doc(&o, "sub/a.txt", (answer == "keepmine").then_some("USER\n"));
    let _b = open_doc(&o, "b.txt", None);
    let expected_view = match answer {
        "keepmine" => {
            std::fs::remove_file(&a).unwrap();
            let first = inject(&o.app, o.p, &[removed(&a)]);
            assert_eq!(offers_in(&first, doc), 1, "fixture: the first offer");
            o.app
                .resolve_conflict(doc, ConflictResolution::KeepMine)
                .expect("keep mine");
            ConflictView::Clean
        }
        "dismiss" => {
            std::fs::remove_file(&a).unwrap();
            let first = inject(&o.app, o.p, &[removed(&a)]);
            assert_eq!(offers_in(&first, doc), 1, "fixture: the first offer");
            o.app.dismiss_move_candidates(doc).expect("dismiss");
            ConflictView::DeletedOnDisk
        }
        "live" => {
            std::fs::remove_file(&a).unwrap();
            let first = inject(&o.app, o.p, &[removed(&a)]);
            assert_eq!(
                candidates_in(&first, doc),
                vec![vec!["copy.txt".to_string()]],
                "fixture: the first offer"
            );
            ConflictView::DeletedOnDisk
        }
        _ => {
            std::fs::rename(&a, sub.join("a.txt~")).unwrap();
            let held = inject(&o.app, o.p, &[renamed(&a, &sub.join("a.txt~"))]);
            assert_eq!(offers_in(&held, doc), 0, "fixture: held, not offered");
            ConflictView::DeletedOnDisk
        }
    };
    let _ = drain(&o.app, 500);
    let before = snap(&o.app, doc);
    assert!(before.deleted, "fixture: still deleted");
    assert_eq!(before.path, a, "fixture: still at its path");
    let expected_prompt = before.prompt.clone();
    let report = o
        .app
        .rename_file(o.p, &sub, &sub2)
        .map(|r| r.to.map(|p| relp(&p, &o.root)))
        .map_err(|e| (e.code, e.message.clone()));
    let after = snap(&o.app, doc);
    // the watcher's own echo of the in-IDE folder rename
    let echo1 = drain(&o.app, 700);
    let after_echo1 = snap(&o.app, doc);
    check(
        failures,
        &format!("w80b-rename-file-of-a-folder-carrying-a-{answer}-document-keeps-its-prompt-like-a-watcher-rename"),
        report.as_ref().map(|t| t.as_deref()) == Ok(Some("sub2"))
            && after.path == sub2.join("a.txt")
            && after.prompt == expected_prompt
            && after.deleted
            && after.view == expected_view
            && after.consented == before.consented
            && after.text == before.text,
        format!(
            "rename_file={:?} before={} | after={} | after_echo1={} echo1={}",
            report
                .as_ref()
                .map(|t| t.clone())
                .map_err(|(code, message)| format!("{code:?} {message}")),
            show(&before, &o.root),
            show(&after, &o.root),
            show(&after_echo1, &o.root),
            texts_of(&echo1)
        ),
    );
    let (echo1_offers, echo1_rescans) = match answer {
        "keepmine" | "dismiss" => (0, 0),
        _ => (0, 1),
    };
    check(
        failures,
        &format!("w80b-the-watchers-echo-of-the-in-ide-folder-rename-does-not-offer-a-{answer}-removal-again"),
        offers_in(&echo1, doc) == echo1_offers
            && rescans_in(&echo1) == echo1_rescans
            && after_echo1.prompt == if answer == "held" { "offered(0)".to_string() } else { expected_prompt.clone() }
            && views_in(&echo1, doc).iter().all(|v| *v == expected_view)
            && seam79::shared_paths(&o.app, o.p).is_empty(),
        format!(
            "after_echo1={} offers={} rescans={} views={:?} events={}",
            show(&after_echo1, &o.root),
            offers_in(&echo1, doc),
            rescans_in(&echo1),
            views_in(&echo1, doc),
            texts_of(&echo1)
        ),
    );
    let (expected_rescans, expected_prompt_after) = match answer {
        "keepmine" | "dismiss" => (0, expected_prompt.clone()),
        "held" => (1, "offered(0)".to_string()),
        _ => (1, expected_prompt.clone()),
    };
    std::fs::rename(&sub2, &sub3).unwrap();
    let out = inject(&o.app, o.p, &[renamed(&sub2, &sub3)]);
    let after_carry = snap(&o.app, doc);
    let echo2 = drain(&o.app, 700);
    let final_s = snap(&o.app, doc);
    let save = o
        .app
        .save_document(doc)
        .map(|r| relp(&r.path, &o.root))
        .map_err(|e| e.code);
    let views_ok = views_in(&out, doc).iter().all(|v| *v == expected_view);
    let save_ok = if answer == "keepmine" {
        save == Ok("sub3/a.txt".to_string()) && disk_text(&sub3.join("a.txt")) == "USER\n"
    } else {
        save == Err(ErrorCode::Conflict) && !sub3.join("a.txt").exists()
    };
    check(
        failures,
        &format!("w80b-a-{answer}-removal-carried-by-rename-file-then-by-a-watcher-folder-rename-is-not-offered-again"),
        after_carry.path == sub3.join("a.txt")
            && offers_in(&out, doc) == 0
            && rescans_in(&out) == expected_rescans
            && after_carry.prompt == expected_prompt_after
            && views_ok
            && save_ok
            && seam79::shared_paths(&o.app, o.p).is_empty(),
        format!(
            "after_carry={} final={} offers={} rescans={} views={:?} save={save:?} events={} echo2={}",
            show(&after_carry, &o.root),
            show(&final_s, &o.root),
            offers_in(&out, doc),
            rescans_in(&out),
            views_in(&out, doc),
            texts_of(&out),
            texts_of(&echo2)
        ),
    );
    close(&o);
}

// ---------------------------------------------------------------------------
// (c) a dirty source blocked by an open destination; the shared occupant;
//     DocumentClosed order through the real watcher; new_file at a deleted
//     document's path; rename_file refusals
// ---------------------------------------------------------------------------

fn dirty_source_blocked(failures: &mut Vec<String>, real: bool) {
    let o = open_project(
        &format!("w80c-dirty-source-blocked-{real}"),
        &[("a.txt", "A\n"), ("c.txt", "C\n")],
    );
    let (pa, pc) = (o.root.join("a.txt"), o.root.join("c.txt"));
    let a = open_doc(&o, "a.txt", Some("USER A\n"));
    let c = open_doc(&o, "c.txt", None);
    let _ = drain(&o.app, 300);
    std::fs::rename(&pa, &pc).unwrap();
    let out = if real {
        drain(&o.app, 1500)
    } else {
        let out = inject(&o.app, o.p, &[renamed(&pa, &pc)]);
        drain(&o.app, 500);
        out
    };
    let (sa, sc) = (snap(&o.app, a), snap(&o.app, c));
    let save = o.app.save_document(a).map_err(|e| e.code);
    let ok = seam79::shared_paths(&o.app, o.p).is_empty()
        && sa.path == pa
        && sa.view == ConflictView::DeletedOnDisk
        && sa.deleted
        && sa.dirty
        && sa.text == "USER A\n"
        && offers_in(&out, a) == 1
        && candidates_in(&out, a).iter().all(|l| l == &["c.txt".to_string()])
        && rescans_in(&out) == 1
        && sc.path == pc
        && sc.view == ConflictView::Clean
        && sc.text == "A\n"
        && save == Err(ErrorCode::Conflict)
        && disk_text(&pc) == "A\n";
    check(
        failures,
        &format!("w80c-a-dirty-source-blocked-by-a-rename-onto-an-open-document-keeps-its-text-and-is-surfaced-once{}", if real { "-real-watcher" } else { "" }),
        ok,
        format!(
            "a={} c={} offers={} candidates={:?} rescans={} save={save:?} disk_c={:?} events={}",
            show(&sa, &o.root),
            show(&sc, &o.root),
            offers_in(&out, a),
            candidates_in(&out, a),
            rescans_in(&out),
            disk_text(&pc),
            texts_of(&out)
        ),
    );
    o.app
        .resolve_conflict(a, ConflictResolution::KeepMine)
        .expect("keep mine");
    let saved = o.app.save_document(a).map(|r| relp(&r.path, &o.root)).map_err(|e| e.code);
    let after = drain(&o.app, 600);
    let (sa, sc) = (snap(&o.app, a), snap(&o.app, c));
    check(
        failures,
        &format!("w80c-keep-mine-and-save-of-the-blocked-dirty-source-recreates-its-file-and-leaves-the-destination-alone{}", if real { "-real-watcher" } else { "" }),
        saved == Ok("a.txt".to_string())
            && disk_text(&pa) == "USER A\n"
            && sa.path == pa
            && sa.view == ConflictView::Clean
            && sc.path == pc
            && sc.text == "A\n"
            && seam79::shared_paths(&o.app, o.p).is_empty(),
        format!(
            "saved={saved:?} disk_a={:?} a={} c={} events={}",
            disk_text(&pa),
            show(&sa, &o.root),
            show(&sc, &o.root),
            texts_of(&after)
        ),
    );
    close(&o);
}

fn follow_shared_occupant(failures: &mut Vec<String>, dirty: bool) {
    let o = open_project(
        &format!("w80c-follow-shared-occupant-{dirty}"),
        &[("a.txt", "V\n"), ("c.txt", "V\n")],
    );
    let (pa, pc) = (o.root.join("a.txt"), o.root.join("c.txt"));
    let a = open_doc(&o, "a.txt", None);
    let (fake, source, sink) = shared_pair(7, "V\n");
    if dirty {
        fake.insert_utf16(2, "X").expect("type");
    }
    let b = o
        .app
        .open_document_shared(o.p, &pc, &OpenOpts::default(), source, sink)
        .expect("shared open");
    let _ = drain(&o.app, 300);
    std::fs::remove_file(&pa).unwrap();
    let first = inject(&o.app, o.p, &[removed(&pa)]);
    assert_eq!(offers_in(&first, a), 1, "fixture: the offer");
    let follow = o
        .app
        .follow_move(a, &pc)
        .map_err(|e| (e.code, e.message.clone()));
    let events = drain(&o.app, 700);
    let sa = snap(&o.app, a);
    let b_open = seam79::doc_exists(&o.app, b);
    let ok = if dirty {
        follow.as_ref().map_err(|(code, _)| *code) == Err(ErrorCode::Conflict)
            && follow
                .as_ref()
                .err()
                .is_some_and(|(_, message)| message.contains("c.txt"))
            && b_open
            && closed_in(&events, b) == 0
            && sa.path == pa
            && sa.view == ConflictView::DeletedOnDisk
    } else {
        follow.is_ok()
            && !b_open
            && closed_in(&events, b) == 1
            && events
                .first()
                .is_some_and(|e| matches!(e, AppEvent::DocumentClosed { doc, .. } if *doc == b))
            && sa.path == pc
            && sa.view == ConflictView::Clean
            && sa.text == "V\n"
            && seam79::open_document_count(&o.app, o.p) == 1
    };
    check(
        failures,
        &format!("w80c-follow-move-onto-a-shared-editor-document-closes-it-first-when-clean-and-refuses-when-dirty-dirty{dirty}"),
        ok && seam79::shared_paths(&o.app, o.p).is_empty(),
        format!(
            "follow={:?} b_open={b_open} a={} shared={} events={}",
            follow
                .as_ref()
                .map(|_| ())
                .map_err(|(code, message)| format!("{code:?} {message}")),
            show(&sa, &o.root),
            shared(&o),
            texts_of(&events)
        ),
    );
    close(&o);
}

fn closed_order_real(failures: &mut Vec<String>) {
    let o = open_project(
        "w80c-closed-order-real",
        &[("a.txt", "A\n"), ("c.txt", "C\n")],
    );
    let (pa, pc) = (o.root.join("a.txt"), o.root.join("c.txt"));
    let a = open_doc(&o, "a.txt", None);
    let b = open_doc(&o, "c.txt", None);
    let _ = drain(&o.app, 300);
    std::fs::rename(&pa, &pc).unwrap();
    let out = drain(&o.app, 1500);
    let offered = offers_in(&out, a) == 1
        && candidates_in(&out, a).iter().all(|l| l == &["c.txt".to_string()])
        && snap(&o.app, a).view == ConflictView::DeletedOnDisk;
    let _ = drain(&o.app, 400);
    let follow = o.app.follow_move(a, &pc).map_err(|e| e.code);
    let events = drain(&o.app, 1200);
    let sa = snap(&o.app, a);
    let closed_at = events
        .iter()
        .position(|e| matches!(e, AppEvent::DocumentClosed { doc, .. } if *doc == b));
    let own_events_at = events
        .iter()
        .position(|e| {
            matches!(
                e,
                AppEvent::DocumentReloaded { .. } | AppEvent::Conflict { .. } | AppEvent::FileChanged { .. }
            )
        });
    let ok = offered
        && follow == Ok(())
        && closed_at == Some(0)
        && own_events_at.is_some_and(|at| at > 0)
        && !seam79::doc_exists(&o.app, b)
        && sa.path == pc
        && sa.view == ConflictView::Clean
        && sa.text == "A\n"
        && seam79::open_document_count(&o.app, o.p) == 1;
    check(
        failures,
        "w80c-through-the-real-watcher-document-closed-precedes-the-follows-own-events",
        ok,
        format!(
            "offered={offered} follow={follow:?} closed_at={closed_at:?} own_events_at={own_events_at:?} a={} b_open={} docs={} events={}",
            show(&sa, &o.root),
            seam79::doc_exists(&o.app, b),
            seam79::open_document_count(&o.app, o.p),
            texts_of(&events)
        ),
    );
    close(&o);
}

fn new_file_at_deleted(failures: &mut Vec<String>) {
    let o = open_project("w80c-new-file-at-deleted", &[("a.txt", "OLD\n")]);
    let pa = o.root.join("a.txt");
    let a = open_doc(&o, "a.txt", Some("USER\n"));
    let _ = drain(&o.app, 300);
    std::fs::remove_file(&pa).unwrap();
    let first = inject(&o.app, o.p, &[removed(&pa)]);
    assert_eq!(offers_in(&first, a), 1, "fixture: the offer");
    let new = o.app.new_file(o.p, &pa, "NEW\n").map_err(|e| e.code);
    let _ = drain(&o.app, 400);
    let after = snap(&o.app, a);
    let reopened = o.app.open_document(o.p, &pa).map_err(|e| e.code);
    let ok = new == Ok(a)
        && seam79::open_document_count(&o.app, o.p) == 1
        && seam79::shared_paths(&o.app, o.p).is_empty()
        && reopened == Ok(a)
        && after.path == pa
        && after.text == "USER\n"
        && after.view == ConflictView::ChangedOnDisk
        && !after.deleted;
    check(
        failures,
        "w80c-new-file-at-the-path-of-a-deleted-document-returns-that-document-and-one-document-keeps-the-path",
        ok,
        format!(
            "new_file={:?} reopened={:?} docs={} a={} events={}",
            new.map(|d| d.as_u64()).map_err(|e| format!("{e:?}")),
            reopened.map(|d| d.as_u64()).map_err(|e| format!("{e:?}")),
            seam79::open_document_count(&o.app, o.p),
            show(&after, &o.root),
            texts_of(&first)
        ),
    );
    close(&o);
}

fn rename_file_refusals(failures: &mut Vec<String>) {
    // folder onto a folder that holds an open document
    {
        let o = open_project(
            "w80c-rename-file-refusals-folder",
            &[("sub/a.txt", "A\n"), ("t/b.txt", "B\n"), ("x.txt", "X\n")],
        );
        let (sub, t, x) = (
            o.root.join("sub"),
            o.root.join("t"),
            o.root.join("x.txt"),
        );
        let _a = open_doc(&o, "sub/a.txt", None);
        let b = open_doc(&o, "t/b.txt", None);
        let r1 = o.app.rename_file(o.p, &sub, &t).map_err(|e| (e.code, e.message.clone()));
        let r2 = o
            .app
            .rename_file(o.p, &sub.join("a.txt"), &t.join("b.txt"))
            .map_err(|e| (e.code, e.message.clone()));
        let r3 = o.app.rename_file(o.p, &x, &t.join("b.txt")).map_err(|e| (e.code, e.message.clone()));
        let _ = drain(&o.app, 400);
        let ok = [&r1, &r2, &r3].iter().all(|r| r.as_ref().map_err(|(code, _)| *code) == Err(ErrorCode::Conflict))
            && sub.exists()
            && t.exists()
            && disk_text(&t.join("b.txt")) == "B\n"
            && disk_text(&x) == "X\n"
            && snap(&o.app, b).path == t.join("b.txt")
            && seam79::shared_paths(&o.app, o.p).is_empty();
        let show_err = |r: &Result<sapp::RenameReport, (ErrorCode, String)>| match r {
            Ok(_) => "Ok".to_string(),
            Err((code, message)) => format!("{code:?} {message}"),
        };
        check(
            failures,
            "w80c-rename-file-onto-a-folder-or-file-holding-an-open-document-is-refused-and-nothing-moves",
            ok,
            format!(
                "folder_to_folder={} file_to_open={} docless_to_open={} shared={}",
                show_err(&r1),
                show_err(&r2),
                show_err(&r3),
                shared(&o)
            ),
        );
        close(&o);
    }
    // onto the path of a document that is deleted on disk
    {
        let o = open_project(
            "w80c-rename-file-refusals-deleted",
            &[("a.txt", "A\n"), ("c.txt", "C\n")],
        );
        let (pa, pc) = (o.root.join("a.txt"), o.root.join("c.txt"));
        let _a = open_doc(&o, "a.txt", None);
        let c = open_doc(&o, "c.txt", None);
        std::fs::remove_file(&pc).unwrap();
        inject(&o.app, o.p, &[removed(&pc)]);
        let refused = o.app.rename_file(o.p, &pa, &pc).map_err(|e| (e.code, e.message.clone()));
        let _ = drain(&o.app, 400);
        let ok = refused.as_ref().map_err(|(code, _)| *code) == Err(ErrorCode::Conflict)
            && disk_text(&pa) == "A\n"
            && !pc.exists()
            && snap(&o.app, c).path == pc
            && snap(&o.app, c).view == ConflictView::DeletedOnDisk;
        check(
            failures,
            "w80c-rename-file-onto-the-path-of-a-document-that-is-deleted-on-disk-is-refused-before-anything-moves",
            ok,
            format!(
                "rename_file={:?} disk_a={:?} c_exists={} c={} shared={}",
                refused
                    .as_ref()
                    .map(|_| ())
                    .map_err(|(code, message)| format!("{code:?} {message}")),
                disk_text(&pa),
                pc.exists(),
                show(&snap(&o.app, c), &o.root),
                shared(&o)
            ),
        );
        close(&o);
    }
}

/// `rename_file` checks its target before `willRenameFiles` and moves after it; the
/// state lock is dropped for the server round trip. A document opened at the target
/// inside that window must not end up sharing the path with the moved document.
fn rename_file_toctou(failures: &mut Vec<String>) {
    let fx = fixture("w80c-rename-file-willrename-window");
    let main_p = write(&fx.root, "main.rs", "fn main() {}\n");
    let lib_p = write(&fx.root, "lib.rs", "fn lib() {}\n");
    let script = std::env::var("W80_FAKE_SERVER")
        .unwrap_or_else(|_| "/home/thragg/nsh/scode/research/probes/w80-review-app/willrename_slow.py".to_string());
    let record = fx.base.join("record.txt");
    let mut recipe = scode_lsp::router::Recipe::new("fake-willrename", "/usr/bin/python3", &["rust"]);
    recipe.args = vec![script.into()];
    recipe.env.insert("FAKE_RECORD".into(), record.to_string_lossy().into_owned().into());
    recipe.env.insert("FAKE_WILLRENAME_MS".into(), "1500".into());
    let mut recipes = scode_lsp::router::Recipes::empty();
    recipes.upsert(recipe);
    let mut config = AppConfig::with_storage_root(fx.storage.clone());
    config.recipes = Some(recipes);
    let app = Arc::new(App::new(config).expect("app"));
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let main_doc = app.open_document(p, &main_p).expect("open main");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !std::fs::read_to_string(&record).unwrap_or_default().contains("initialize") {
        assert!(Instant::now() < deadline, "server never initialized");
        let _ = app.poll_events(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(500));
    let _ = app.poll_events(Duration::from_millis(50));
    let (tx, rx) = std::sync::mpsc::channel();
    let app2 = app.clone();
    let lib_for_opener = lib_p.clone();
    let opener = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        let opened = app2
            .open_document(p, &lib_for_opener)
            .map(|d| d.as_u64())
            .map_err(|e| e.code);
        let _ = tx.send(opened);
    });
    let started = Instant::now();
    let renamed = app
        .rename_file(p, &main_p, &lib_p)
        .map(|_| ())
        .map_err(|e| (e.code, e.message.clone()));
    let took = started.elapsed();
    opener.join().unwrap();
    let opened = rx.recv().unwrap();
    let lib_doc = match opened.as_ref() {
        Ok(id) => app
            .documents(p)
            .into_iter()
            .find(|d| d.handle.as_u64() == *id)
            .map(|d| d.handle),
        Err(_) => None,
    };
    let s_main = snap(&app, main_doc);
    let s_lib = lib_doc.map(|d| snap(&app, d));
    let per_path = seam79::docs_per_path(&app, p)
        .iter()
        .map(|(path, n)| (relp(path, &fx.root), *n))
        .collect::<Vec<_>>();
    let record_text = std::fs::read_to_string(&record).unwrap_or_default();
    let exercised = record_text.contains("workspace/willRenameFiles") && took >= Duration::from_millis(1400);
    check(
        failures,
        "w80c-rename-file-keeps-one-document-per-path-when-the-target-is-opened-inside-the-willrename-window",
        exercised && per_path.iter().all(|(_, n)| *n == 1) && seam79::shared_paths(&app, p).is_empty(),
        format!(
            "exercised={exercised} took={took:?} rename_file={:?} opened={:?} docs_per_path={per_path:?} main={} lib={} disk_main={:?} disk_lib={:?} record={:?}",
            renamed
                .as_ref()
                .map(|_| ())
                .map_err(|(code, message)| format!("{code:?} {message}")),
            opened
                .as_ref()
                .map(|id| id.to_string())
                .map_err(|e| format!("{e:?}")),
            show(&s_main, &fx.root),
            s_lib.as_ref().map(|s| show(s, &fx.root)).unwrap_or_default(),
            disk_text(&main_p),
            disk_text(&lib_p),
            record_text.lines().collect::<Vec<_>>()
        ),
    );
    if let Some(lib_doc) = lib_doc {
        let stale_clean = s_lib.as_ref().is_some_and(|s| !s.dirty && s.view == ConflictView::Clean && s.text != disk_text(&lib_p));
        let save = app
            .save_document(lib_doc)
            .map(|r| (relp(&r.path, &fx.root), r.overwrote_external))
            .map_err(|e| e.code);
        check(
            failures,
            "w80c-a-document-opened-inside-the-willrename-window-never-saves-stale-clean-bytes-over-the-moved-file",
            !(stale_clean && save.as_ref().is_ok_and(|(_, overwrote)| !overwrote) && disk_text(&lib_p) == "fn lib() {}\n"),
            format!(
                "only_when_shared stale_clean={stale_clean} save={save:?} disk_lib={:?} lib={}",
                disk_text(&lib_p),
                s_lib.as_ref().map(|s| show(s, &fx.root)).unwrap_or_default()
            ),
        );
    }
    let _ = app.close_project(p, DirtyPolicy::Discard);
}

// ---------------------------------------------------------------------------
// (d) end to end through the real watcher: a folder rename carries the
//     document, then an editor saves at the carried path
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

fn editor_saves_on_carried(failures: &mut Vec<String>, editor: Editor, dirty: bool) {
    let o = open_project(
        &format!("w80d-editor-{editor:?}-{dirty}"),
        &[("d/f.txt", "V1\n"), ("d/other.txt", "O\n")],
    );
    let f = o.root.join("d/f.txt");
    let doc = open_doc(&o, "d/f.txt", dirty.then_some("USER EDITS\n"));
    let _ = drain(&o.app, 300);
    std::fs::rename(o.root.join("d"), o.root.join("e")).unwrap();
    let carried = drain(&o.app, 1500);
    let mid = snap(&o.app, doc);
    let carried_ok = mid.path == o.root.join("e/f.txt")
        && mid.view == ConflictView::Clean
        && offers_in(&carried, doc) == 0
        && seam79::shared_paths(&o.app, o.p).is_empty();
    let new_text = match editor {
        Editor::Vim => "VIM\n",
        Editor::Emacs => "EMACS\n",
        Editor::VsCode => "VSCODE\n",
        Editor::JetBrains => "JB\n",
    };
    editor_shape(&o.root, &o.root.join("e/f.txt"), new_text, editor);
    let out = drain(&o.app, 1800);
    let s = snap(&o.app, doc);
    let mut final_ok = s.path == o.root.join("e/f.txt")
        && if dirty {
            s.view == ConflictView::ChangedOnDisk && s.text == "USER EDITS\n"
        } else {
            s.view == ConflictView::Clean && s.text == new_text
        };
    if dirty && s.path == o.root.join("e/f.txt") && s.view == ConflictView::ChangedOnDisk {
        o.app
            .resolve_conflict(doc, ConflictResolution::KeepMine)
            .expect("keep mine");
        let saved = o
            .app
            .save_document(doc)
            .map(|r| relp(&r.path, &o.root))
            .map_err(|e| e.code);
        if saved.as_ref().is_ok_and(|x| x == &"e/f.txt".to_string())
            && disk_text(&o.root.join("e/f.txt")) == "USER EDITS\n"
        {
            final_ok = true;
        }
        let _ = drain(&o.app, 300);
    }
    check(
        failures,
        &format!("w80d-a-document-carried-by-a-real-folder-rename-then-saved-by-{editor:?}-at-the-carried-path-stays-on-it-dirty{dirty}"),
        carried_ok && final_ok && offers_in(&out, doc) == 0 && seam79::shared_paths(&o.app, o.p).is_empty(),
        format!(
            "carried={} after_save={} disk={:?} events=[{}][{}]",
            show(&mid, &o.root),
            show(&s, &o.root),
            disk_text(&o.root.join("e/f.txt")),
            texts_of(&carried),
            texts_of(&out)
        ),
    );
    close(&o);
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let o = only.as_deref().unwrap_or("w80");
    let all = o == "w80" || o == "w80all";
    if all || o.contains("w80a") {
        lookahead_release(failures);
        folder_promise(failures, false);
        folder_promise(failures, true);
    }
    if all || o.contains("w80b") {
        for answer in ["keepmine", "dismiss", "live", "held"] {
            rename_file_carry(failures, answer);
        }
    }
    if all || o.contains("w80c") {
        dirty_source_blocked(failures, false);
        dirty_source_blocked(failures, true);
        follow_shared_occupant(failures, false);
        follow_shared_occupant(failures, true);
        closed_order_real(failures);
        new_file_at_deleted(failures);
        rename_file_refusals(failures);
        rename_file_toctou(failures);
    }
    if all || o.contains("w80d") {
        for editor in [Editor::Vim, Editor::Emacs, Editor::VsCode, Editor::JetBrains] {
            for dirty in [false, true] {
                editor_saves_on_carried(failures, editor, dirty);
            }
        }
    }
}
