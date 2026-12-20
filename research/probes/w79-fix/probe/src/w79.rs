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

fn announced(out: &[AppEvent], path: &Path) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::FileChanged { path: p, .. } if p == path))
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

fn closed_in(out: &[AppEvent], doc: DocHandle) -> usize {
    let doc_text = format!("doc: {doc:?}");
    out.iter()
        .filter(|e| {
            let text = format!("{e:?}");
            text.contains("DocumentClosed") && text.contains(&doc_text)
        })
        .count()
}

fn first_closed_index(out: &[AppEvent]) -> Option<usize> {
    out.iter()
        .position(|e| format!("{e:?}").contains("DocumentClosed"))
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

fn onto_open(failures: &mut Vec<String>, mode: &str) {
    let real = mode.starts_with("real");
    let dirty_dest = mode.contains("dirty");
    let docless = mode.contains("docless");
    let o = open_project(
        &format!("w79a-onto-open-{mode}"),
        &[("a.txt", "A\n"), ("c.txt", "C\n")],
    );
    let (pa, pc) = (o.root.join("a.txt"), o.root.join("c.txt"));
    let a = (!docless).then(|| open_doc(&o, "a.txt", None));
    let b = open_doc(&o, "c.txt", dirty_dest.then_some("USER C\n"));
    std::fs::rename(&pa, &pc).unwrap();
    let out = if real {
        drain(&o.app, 1500)
    } else {
        inject(&o.app, o.p, &[renamed(&pa, &pc)])
    };
    let echo = if real { Vec::new() } else { drain(&o.app, 500) };
    let all: Vec<AppEvent> = out.iter().chain(echo.iter()).cloned().collect();
    let sb = snap(&o.app, b);
    let dest_ok = if dirty_dest {
        sb.view == ConflictView::ChangedOnDisk && sb.text == "USER C\n" && sb.dirty
    } else {
        sb.view == ConflictView::Clean && sb.text == "A\n" && reloads_in(&all, b) == 1
    };
    let source_ok = match &a {
        Some(a) => {
            let sa = snap(&o.app, *a);
            sa.path == pa
                && sa.view == ConflictView::DeletedOnDisk
                && sa.text == "A\n"
                && sa.deleted
                && !sa.dirty
        }
        None => true,
    };
    let one_per_path = seam79::shared_paths(&o.app, o.p).is_empty();
    check(
        failures,
        &format!("w79a-a-rename-onto-an-open-document-{mode}-surfaces-the-source-and-reobserves-the-destination"),
        one_per_path && dest_ok && source_ok && sb.path == pc && announced(&all, &pc) >= 1,
        format!(
            "shared={} | a={} | b={} | disk_c={:?} announced_c={} events={}",
            shared(&o),
            a.map(|a| show(&snap(&o.app, a), &o.root)).unwrap_or_default(),
            show(&sb, &o.root),
            disk_text(&pc),
            announced(&all, &pc),
            texts_of(&all)
        ),
    );
    if let Some(a) = &a {
        let sa = snap(&o.app, *a);
        let offered = offers_in(&all, *a);
        check(
            failures,
            &format!("w79a-a-rename-onto-an-open-document-{mode}-offers-the-destination-and-a-rescan-once"),
            offered == 1
                && rescans_in(&all) == 1
                && candidates_in(&all, *a).iter().all(|l| l == &["c.txt".to_string()])
                && sa.prompt == "offered(1)",
            format!(
                "a={} offers={} candidates={:?} rescans={} events={}",
                show(&sa, &o.root),
                offered,
                candidates_in(&all, *a),
                rescans_in(&all),
                texts_of(&all)
            ),
        );
        let save = o.app.save_document(*a).map_err(|e| e.code);
        check(
            failures,
            &format!("w79a-a-rename-onto-an-open-document-{mode}-the-surfaced-source-is-not-savable-without-keepmine"),
            save == Err(ErrorCode::Conflict) && disk_text(&pc) == "A\n",
            format!("save={save:?} disk_c={:?}", disk_text(&pc)),
        );
        let follow = if dirty_dest {
            o.app
                .follow_move(*a, &pc)
                .map_err(|e| (e.code, e.message.clone()))
        } else {
            Ok(())
        };
        if dirty_dest {
            let b_open = seam79::doc_exists(&o.app, b);
            let sa = snap(&o.app, *a);
            check(
                failures,
                "w79a-follow-move-onto-a-dirty-open-destination-is-refused-and-names-the-blocking-document",
                follow.as_ref().map_err(|(code, _)| *code) == Err(ErrorCode::Conflict)
                    && follow
                        .as_ref()
                        .err()
                        .is_some_and(|(_, message)| message.contains("c.txt"))
                    && b_open
                    && sa.path == pa
                    && seam79::shared_paths(&o.app, o.p).is_empty(),
                format!(
                    "follow={:?} b_open={b_open} a={} shared={}",
                    follow
                        .as_ref()
                        .map(|_| ())
                        .map_err(|(code, message)| format!("{code:?} {message}")),
                    show(&sa, &o.root),
                    shared(&o)
                ),
            );
            o.app
                .resolve_conflict(b, ConflictResolution::KeepMine)
                .expect("keep mine");
            o.app.save_document(b).expect("consented save");
            assert_eq!(disk_text(&pc), "USER C\n");
        }
        let before = drain(&o.app, 400);
        let follow = o.app.follow_move(*a, &pc).map_err(|e| e.code);
        let events = drain(&o.app, 700);
        let sa = snap(&o.app, *a);
        let expected_text = if dirty_dest { "USER C\n" } else { "A\n" };
        check(
            failures,
            &format!("w79a-follow-move-onto-the-{mode}-destination-closes-the-clean-document-first-and-lands-on-its-path"),
            follow == Ok(())
                && closed_in(&before, b) == 0
                && closed_in(&events, b) == 1
                && !seam79::doc_exists(&o.app, b)
                && sa.path == pc
                && sa.view == ConflictView::Clean
                && sa.text == expected_text
                && seam79::shared_paths(&o.app, o.p).is_empty()
                && seam79::open_document_count(&o.app, o.p) == 1,
            format!(
                "follow={follow:?} closed_before={} closed_after={} b_open={} a={} docs={} shared={} events={}",
                closed_in(&before, b),
                closed_in(&events, b),
                seam79::doc_exists(&o.app, b),
                show(&sa, &o.root),
                seam79::open_document_count(&o.app, o.p),
                shared(&o),
                texts_of(&events)
            ),
        );
    }
    close(&o);
}

fn follow_onto_open(failures: &mut Vec<String>, dest_dirty: bool) {
    let o = open_project(
        &format!("w79a-follow-onto-open-{dest_dirty}"),
        &[("a.txt", "V\n"), ("c.txt", "C\n")],
    );
    let (pa, pc) = (o.root.join("a.txt"), o.root.join("c.txt"));
    let a = open_doc(&o, "a.txt", None);
    let b = open_doc(&o, "c.txt", dest_dirty.then_some("USER C\n"));
    std::fs::remove_file(&pa).unwrap();
    inject(&o.app, o.p, &[removed(&pa)]);
    std::fs::write(&pc, "V\n").unwrap();
    inject(&o.app, o.p, &[modified(&pc)]);
    let follow = o
        .app
        .follow_move(a, &pc)
        .map_err(|e| (e.code, e.message.clone()));
    let events = drain(&o.app, 700);
    let sa = snap(&o.app, a);
    let ok = if dest_dirty {
        follow.as_ref().map_err(|(code, _)| *code) == Err(ErrorCode::Conflict)
            && follow
                .as_ref()
                .err()
                .is_some_and(|(_, message)| message.contains("c.txt"))
            && seam79::doc_exists(&o.app, b)
            && sa.path == pa
            && closed_in(&events, b) == 0
            && seam79::shared_paths(&o.app, o.p).is_empty()
    } else {
        follow.is_ok()
            && !seam79::doc_exists(&o.app, b)
            && closed_in(&events, b) == 1
            && sa.path == pc
            && sa.view == ConflictView::Clean
            && sa.text == "V\n"
            && seam79::shared_paths(&o.app, o.p).is_empty()
    };
    check(
        failures,
        &format!("w79a-follow-move-onto-an-open-document-closes-it-first-when-it-is-clean-and-refuses-when-it-is-dirty-dirty{dest_dirty}"),
        ok,
        format!(
            "follow={:?} b_open={} closed={} a={} shared={} events={}",
            follow
                .as_ref()
                .map(|_| ())
                .map_err(|(code, message)| format!("{code:?} {message}")),
            seam79::doc_exists(&o.app, b),
            closed_in(&events, b),
            show(&sa, &o.root),
            shared(&o),
            texts_of(&events)
        ),
    );
    close(&o);
}

fn chain_carried_destination(failures: &mut Vec<String>) {
    let o = open_project(
        "w79a-chain-carried-destination",
        &[("d/f.txt", "F\n"), ("d/g.txt", "G\n"), ("x.txt", "X\n")],
    );
    let (d, e, x) = (
        o.root.join("d"),
        o.root.join("e"),
        o.root.join("x.txt"),
    );
    let df = open_doc(&o, "d/f.txt", None);
    let dg = open_doc(&o, "d/g.txt", None);
    let dx = open_doc(&o, "x.txt", None);
    std::fs::rename(&d, &e).unwrap();
    std::fs::rename(&x, e.join("g.txt")).unwrap();
    let out = inject(
        &o.app,
        o.p,
        &[renamed(&d, &e), renamed(&x, &e.join("g.txt"))],
    );
    let (sf, sg, sx) = (
        snap(&o.app, df),
        snap(&o.app, dg),
        snap(&o.app, dx),
    );
    check(
        failures,
        "w79a-a-rename-onto-the-path-a-folder-rename-just-carried-a-document-to-is-not-re-pathed",
        seam79::shared_paths(&o.app, o.p).is_empty()
            && sf.path == e.join("f.txt")
            && sf.view == ConflictView::Clean
            && sf.text == "F\n"
            && sg.path == e.join("g.txt")
            && sg.view == ConflictView::Clean
            && sg.text == "X\n"
            && sx.path == x
            && sx.view == ConflictView::DeletedOnDisk
            && sx.text == "X\n"
            && offers_in(&out, dx) == 1
            && rescans_in(&out) == 1
            && candidates_in(&out, dx) == vec![vec!["g.txt".to_string()]],
        format!(
            "shared={} f={} | g={} | x={} offers={} rescans={} events={}",
            shared(&o),
            show(&sf, &o.root),
            show(&sg, &o.root),
            show(&sx, &o.root),
            offers_in(&out, dx),
            rescans_in(&out),
            texts_of(&out)
        ),
    );
    let healed = o.app.follow_move(dx, &e.join("g.txt")).map_err(|e| e.code);
    let events = drain(&o.app, 700);
    let sx = snap(&o.app, dx);
    check(
        failures,
        "w79a-follow-onto-the-carried-document-heals-with-the-blocking-document-closed",
        healed == Ok(())
            && !seam79::doc_exists(&o.app, dg)
            && closed_in(&events, dg) == 1
            && sx.path == e.join("g.txt")
            && sx.view == ConflictView::Clean
            && sx.text == "X\n",
        format!(
            "follow={healed:?} g_open={} x={} closed_for_g={} shared={} events={}",
            seam79::doc_exists(&o.app, dg),
            show(&sx, &o.root),
            closed_in(&events, dg),
            shared(&o),
            texts_of(&events)
        ),
    );
    close(&o);
}

fn between_chunks_open_at_destination(failures: &mut Vec<String>) {
    let o = open_project("w79a-between-chunks-open-at-dest", &[("d/f.txt", "F\n")]);
    let (d, e, x) = (
        o.root.join("d"),
        o.root.join("e"),
        o.root.join("x.txt"),
    );
    let doc = open_doc(&o, "d/f.txt", None);
    std::fs::rename(&d, &e).unwrap();
    std::fs::rename(e.join("f.txt"), &x).unwrap();
    let mut events = fillers(&o.root, "w79a-f-", 0, 255);
    events.push(renamed(&d, &e));
    events.push(renamed(&e.join("f.txt"), &x));
    queue(&o.app, o.p, &events);
    assert_eq!(seam::pending_len(&o.app, o.p), 257);
    let _ = o.app.poll_events(Duration::from_millis(20));
    assert_eq!(seam::pending_len(&o.app, o.p), 1, "one event waits for chunk 2");
    let mid = snap(&o.app, doc);
    assert_eq!(
        (mid.path.clone(), mid.view),
        (e.join("f.txt"), ConflictView::Clean),
        "fixture: chunk 1 carried the document"
    );
    let other = open_doc(&o, "x.txt", None);
    let mid_shared = seam79::shared_paths(&o.app, o.p).len();
    let (out, polls) = poll_queued(&o.app, o.p);
    let echo = drain(&o.app, 900);
    let s = snap(&o.app, doc);
    let so = snap(&o.app, other);
    let all: Vec<AppEvent> = out.iter().chain(echo.iter()).cloned().collect();
    check(
        failures,
        "w79a-an-open-at-the-destination-between-the-chunks-holds-the-path-and-the-chain-document-is-offered-it",
        polls == 1
            && mid_shared == 0
            && seam79::shared_paths(&o.app, o.p).is_empty()
            && s.path == e.join("f.txt")
            && s.view == ConflictView::DeletedOnDisk
            && s.text == "F\n"
            && offers_in(&all, doc) == 1
            && candidates_in(&all, doc).iter().all(|l| l == &["x.txt".to_string()])
            && so.path == x
            && so.view == ConflictView::Clean
            && so.text == "F\n"
            && !seam78::batch_in_progress(&o.app, o.p),
        format!(
            "polls={polls} mid_shared={mid_shared} doc={} other={} offers={} candidates={:?} shared={} events={}",
            show(&s, &o.root),
            show(&so, &o.root),
            offers_in(&all, doc),
            candidates_in(&all, doc),
            shared(&o),
            texts_of(&all)
        ),
    );
    let healed = o.app.follow_move(doc, &x).map_err(|e| e.code);
    let events = drain(&o.app, 700);
    let s = snap(&o.app, doc);
    check(
        failures,
        "w79a-follow-then-closes-the-document-opened-between-the-chunks-and-lands-on-the-final-file",
        healed == Ok(())
            && !seam79::doc_exists(&o.app, other)
            && closed_in(&events, other) == 1
            && s.path == x
            && s.view == ConflictView::Clean
            && s.text == "F\n"
            && seam79::shared_paths(&o.app, o.p).is_empty(),
        format!(
            "follow={healed:?} other_open={} doc={} closed_for_other={} shared={} events={}",
            seam79::doc_exists(&o.app, other),
            show(&s, &o.root),
            closed_in(&events, other),
            shared(&o),
            texts_of(&events)
        ),
    );
    close(&o);
}

fn consistent_with_disk(o: &Proj, docs: &[DocHandle]) -> Vec<String> {
    let mut bad = Vec::new();
    if !seam79::shared_paths(&o.app, o.p).is_empty() {
        bad.push(format!("shared={}", shared(o)));
    }
    for doc in docs {
        let s = snap(&o.app, *doc);
        if s.path.exists() {
            if !s.dirty && s.view == ConflictView::Clean && s.text != disk_text(&s.path) {
                bad.push(format!(
                    "clean document differs from its file: {}",
                    show(&s, &o.root)
                ));
            }
        } else if s.view != ConflictView::DeletedOnDisk {
            bad.push(format!(
                "missing file not surfaced: {}",
                show(&s, &o.root)
            ));
        }
    }
    bad
}

fn cycles_and_swaps(failures: &mut Vec<String>, real: bool) {
    let mut bad = Vec::new();
    for order in 0..2usize {
        let o = open_project(
            &format!("w79a-swap-{order}-{real}"),
            &[("a.txt", "A\n"), ("b.txt", "B\n")],
        );
        let (a, b, t) = (
            o.root.join("a.txt"),
            o.root.join("b.txt"),
            o.root.join("t"),
        );
        let da = open_doc(&o, "a.txt", None);
        let db = open_doc(&o, "b.txt", None);
        std::fs::rename(&a, &t).unwrap();
        std::fs::rename(&b, &a).unwrap();
        std::fs::rename(&t, &b).unwrap();
        let pair = [renamed(&a, &b), renamed(&b, &a)];
        let events: Vec<Ev> = if order == 0 {
            pair.to_vec()
        } else {
            vec![pair[1].clone(), pair[0].clone()]
        };
        let out = if real {
            drain(&o.app, 1500)
        } else {
            inject(&o.app, o.p, &events)
        };
        let (sa, sb) = (snap(&o.app, da), snap(&o.app, db));
        let mut wrong = consistent_with_disk(&o, &[da, db]);
        if !(sa.path == b && sa.text == "A\n" && sb.path == a && sb.text == "B\n") {
            wrong.push(format!(
                "swap order {order}: not on their own files: a={} b={}",
                show(&sa, &o.root),
                show(&sb, &o.root)
            ));
        }
        if !wrong.is_empty() {
            bad.push(format!(
                "swap order {order}: {wrong:?} events={}",
                texts_of(&out)
            ));
        }
        close(&o);
    }
    for rotation in 0..3usize {
        let o = open_project(
            &format!("w79a-cycle-{rotation}-{real}"),
            &[("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")],
        );
        let (a, b, c, t) = (
            o.root.join("a.txt"),
            o.root.join("b.txt"),
            o.root.join("c.txt"),
            o.root.join("t"),
        );
        let da = open_doc(&o, "a.txt", None);
        let db = open_doc(&o, "b.txt", None);
        let dc = open_doc(&o, "c.txt", None);
        std::fs::rename(&a, &t).unwrap();
        std::fs::rename(&c, &a).unwrap();
        std::fs::rename(&b, &c).unwrap();
        std::fs::rename(&t, &b).unwrap();
        let pairs = [renamed(&c, &a), renamed(&b, &c), renamed(&a, &b)];
        let events: Vec<Ev> = (0..3)
            .map(|i| pairs[(i + rotation) % 3].clone())
            .collect();
        let out = if real {
            drain(&o.app, 1500)
        } else {
            inject(&o.app, o.p, &events)
        };
        let (sa, sb, sc) = (
            snap(&o.app, da),
            snap(&o.app, db),
            snap(&o.app, dc),
        );
        let mut wrong = consistent_with_disk(&o, &[da, db, dc]);
        if !real
            && !(sa.path == b
                && sa.text == "A\n"
                && sb.path == c
                && sb.text == "B\n"
                && sc.path == a
                && sc.text == "C\n")
        {
            wrong.push(format!(
                "cycle rotation {rotation}: not on their own files: a={} b={} c={}",
                show(&sa, &o.root),
                show(&sb, &o.root),
                show(&sc, &o.root)
            ));
        }
        if !wrong.is_empty() {
            bad.push(format!(
                "cycle rotation {rotation}: a={} b={} c={} {wrong:?} events={}",
                show(&sa, &o.root),
                show(&sb, &o.root),
                show(&sc, &o.root),
                texts_of(&out)
            ));
        }
        close(&o);
    }
    check(
        failures,
        &format!(
            "w79a-swap-and-cycle-with-every-document-open-keep-each-document-on-its-own-file{}",
            if real {
                "-real-watcher-one-document-per-path-consistent-with-disk"
            } else {
                ""
            }
        ),
        bad.is_empty(),
        format!("bad={bad:?}"),
    );
}

fn broken_promise(failures: &mut Vec<String>) {
    let o = open_project(
        "w79a-broken-promise",
        &[("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")],
    );
    let (a, b, c) = (
        o.root.join("a.txt"),
        o.root.join("b.txt"),
        o.root.join("c.txt"),
    );
    let da = open_doc(&o, "a.txt", None);
    let db = open_doc(&o, "b.txt", None);
    let dc = open_doc(&o, "c.txt", None);
    std::fs::rename(&c, &a).unwrap();
    std::fs::rename(&a, &b).unwrap();
    let out = inject(&o.app, o.p, &[renamed(&c, &a), renamed(&a, &b)]);
    let (sa, sb, sc) = (
        snap(&o.app, da),
        snap(&o.app, db),
        snap(&o.app, dc),
    );
    let one_each = seam79::docs_per_path(&o.app, o.p).len() == 3
        && seam79::shared_paths(&o.app, o.p).is_empty();
    check(
        failures,
        "w79a-a-carry-a-pending-rename-does-not-complete-ends-with-one-document-per-path",
        one_each
            && sa.path == a
            && sa.view == ConflictView::DeletedOnDisk
            && sb.path == b
            && sb.view == ConflictView::Clean
            && sb.text == "C\n"
            && sc.path == c
            && sc.view == ConflictView::DeletedOnDisk
            && offers_in(&out, dc) == 1
            && candidates_in(&out, dc).iter().all(|l| l == &["b.txt".to_string()])
            && announced(&out, &a) >= 1,
        format!(
            "docs_per_path={:?} a={} | b={} | c={} offers_c={} candidates_c={:?} announced_a={} events={}",
            seam79::docs_per_path(&o.app, o.p)
                .iter()
                .map(|(p, n)| (relp(p, &o.root), *n))
                .collect::<Vec<_>>(),
            show(&sa, &o.root),
            show(&sb, &o.root),
            show(&sc, &o.root),
            offers_in(&out, dc),
            candidates_in(&out, dc),
            announced(&out, &a),
            texts_of(&out)
        ),
    );
    let healed = o.app.follow_move(dc, &b).map_err(|e| e.code);
    let events = drain(&o.app, 700);
    let sc = snap(&o.app, dc);
    check(
        failures,
        "w79a-the-surfaced-document-follows-onto-the-replaced-path-closing-the-document-that-reloaded-it",
        healed == Ok(())
            && !seam79::doc_exists(&o.app, db)
            && sc.path == b
            && sc.view == ConflictView::Clean
            && sc.text == "C\n"
            && seam79::shared_paths(&o.app, o.p).is_empty(),
        format!(
            "follow={healed:?} b_open={} c={} shared={} events={}",
            seam79::doc_exists(&o.app, db),
            show(&sc, &o.root),
            shared(&o),
            texts_of(&events)
        ),
    );
    close(&o);
}

fn rename_file_refused(failures: &mut Vec<String>) {
    let o = open_project(
        "w79a-rename-file-refused",
        &[("a.txt", "A\n"), ("c.txt", "C\n")],
    );
    let (pa, pc) = (o.root.join("a.txt"), o.root.join("c.txt"));
    let da = open_doc(&o, "a.txt", None);
    let db = open_doc(&o, "c.txt", None);
    let refused = o
        .app
        .rename_file(o.p, &pa, &pc)
        .map_err(|e| (e.code, e.message.clone()));
    drain(&o.app, 400);
    let ok = refused.as_ref().map_err(|(code, _)| *code) == Err(ErrorCode::Conflict)
        && refused
            .as_ref()
            .err()
            .is_some_and(|(_, message)| message.contains("c.txt"))
        && (disk_text(&pa), disk_text(&pc)) == ("A\n".to_string(), "C\n".to_string())
        && snap(&o.app, da).path == pa
        && snap(&o.app, db).path == pc
        && seam79::shared_paths(&o.app, o.p).is_empty();
    check(
        failures,
        "w79a-rename-file-onto-an-open-document-is-refused-before-anything-moves",
        ok,
        format!(
            "rename_file={:?} disk_a={:?} disk_c={:?} a={} b={} shared={}",
            refused
                .as_ref()
                .map(|_| ())
                .map_err(|(code, message)| format!("{code:?} {message}")),
            disk_text(&pa),
            disk_text(&pc),
            show(&snap(&o.app, da), &o.root),
            show(&snap(&o.app, db), &o.root),
            shared(&o)
        ),
    );
    close(&o);
}

fn answered_removal_carried(failures: &mut Vec<String>, answer: &str, chain: bool) {
    let o = open_project(
        &format!("w79b-answered-carried-{answer}-{chain}"),
        &[("sub/a.txt", "OLD\n"), ("sub/copy.txt", "OLD\n"), ("b.txt", "B\n")],
    );
    let (sub, sub2) = (o.root.join("sub"), o.root.join("sub2"));
    let a = sub.join("a.txt");
    let doc = open_doc(&o, "sub/a.txt", Some("USER\n"));
    let _b = open_doc(&o, "b.txt", None);
    std::fs::remove_file(&a).unwrap();
    let first = inject(&o.app, o.p, &[removed(&a)]);
    assert_eq!(offers_in(&first, doc), 1, "fixture: the first offer");
    let expected_view = if answer == "keepmine" {
        o.app
            .resolve_conflict(doc, ConflictResolution::KeepMine)
            .expect("keep mine");
        ConflictView::Clean
    } else {
        o.app.dismiss_move_candidates(doc).expect("dismiss");
        ConflictView::DeletedOnDisk
    };
    let answered = snap(&o.app, doc);
    assert_eq!(answered.prompt, "dismissed", "fixture: the prompt is answered");
    std::fs::rename(&sub, &sub2).unwrap();
    let out = if chain {
        let target = sub2.join("moved.txt");
        std::fs::write(&target, "OTHER\n").unwrap();
        inject(
            &o.app,
            o.p,
            &[
                renamed(&sub, &sub2),
                renamed(&sub2.join("a.txt"), &target),
            ],
        )
    } else {
        inject(&o.app, o.p, &[renamed(&sub, &sub2)])
    };
    let after = snap(&o.app, doc);
    let echo = drain(&o.app, 600);
    let reconcile = o.app.reconcile_moves().expect("reconcile");
    let all: Vec<AppEvent> = out.iter().chain(echo.iter()).cloned().collect();
    let save = o
        .app
        .save_document(doc)
        .map(|r| relp(&r.path, &o.root))
        .map_err(|e| e.code);
    let ok = after.path == sub2.join("a.txt")
        && after.view == expected_view
        && after.prompt == "dismissed"
        && after.text == "USER\n"
        && after.deleted
        && after.consented == (answer == "keepmine")
        && offers_in(&all, doc) == 0
        && rescans_in(&all) == 0
        && views_in(&all, doc).iter().all(|v| *v == expected_view)
        && reconcile == 0
        && if answer == "keepmine" {
            save == Ok("sub2/a.txt".to_string()) && disk_text(&sub2.join("a.txt")) == "USER\n"
        } else {
            save == Err(ErrorCode::Conflict) && !sub2.join("a.txt").exists()
        };
    check(
        failures,
        &format!(
            "w79b-an-answered-removal-{answer}-stays-answered-through-the-folder-rename-that-carries-it{}",
            if chain { "-and-the-file-rename-that-names-the-carried-path" } else { "" }
        ),
        ok,
        format!(
            "answered={} | after={} offers={} rescans={} views={:?} reconcile={} save={save:?} disk_a={:?} events={}",
            show(&answered, &o.root),
            show(&after, &o.root),
            offers_in(&all, doc),
            rescans_in(&all),
            views_in(&all, doc),
            reconcile,
            disk_text(&sub2.join("a.txt")),
            texts_of(&all)
        ),
    );
    std::fs::create_dir_all(sub2.join("a.txt").parent().unwrap()).unwrap();
    std::fs::write(sub2.join("a.txt"), "BACK\n").unwrap();
    let back = inject(&o.app, o.p, &[modified(&sub2.join("a.txt"))]);
    let healed = snap(&o.app, doc);
    check(
        failures,
        &format!(
            "w79b-the-answered-prompt-of-a-{answer}-document-is-withdrawn-when-its-file-returns-at-the-carried-path"
        ),
        healed.prompt == "none"
            && healed.view
                == if answer == "keepmine" {
                    ConflictView::Clean
                } else {
                    ConflictView::ChangedOnDisk
                }
            && !healed.deleted
            && offers_in(&back, doc) == 0,
        format!(
            "healed={} offers={} events={}",
            show(&healed, &o.root),
            offers_in(&back, doc),
            texts_of(&back)
        ),
    );
    close(&o);
}

fn live_offer_carried(failures: &mut Vec<String>, changed: bool) {
    let o = open_project(
        &format!("w79b-live-offer-carried-{changed}"),
        &[("sub/a.txt", "OLD\n"), ("copy.txt", "OLD\n"), ("b.txt", "B\n")],
    );
    let (sub, sub2) = (o.root.join("sub"), o.root.join("sub2"));
    let doc = open_doc(&o, "sub/a.txt", None);
    let _b = open_doc(&o, "b.txt", None);
    std::fs::remove_file(sub.join("a.txt")).unwrap();
    let first = inject(&o.app, o.p, &[removed(&sub.join("a.txt"))]);
    assert_eq!(
        candidates_in(&first, doc),
        vec![vec!["copy.txt".to_string()]],
        "fixture: the first offer"
    );
    let offered = snap(&o.app, doc);
    if changed {
        write(&o.root, "again.txt", "OLD\n");
    }
    std::fs::rename(&sub, &sub2).unwrap();
    let out = inject(&o.app, o.p, &[renamed(&sub, &sub2)]);
    let after = snap(&o.app, doc);
    let expected = if changed {
        vec![vec!["again.txt".to_string(), "copy.txt".to_string()]]
    } else {
        Vec::<Vec<String>>::new()
    };
    let ok = offered.prompt == "offered(1)"
        && after.path == sub2.join("a.txt")
        && after.view == ConflictView::DeletedOnDisk
        && after.deleted
        && candidates_in(&out, doc) == expected
        && after.prompt == if changed { "offered(2)" } else { "offered(1)" };
    check(
        failures,
        &format!(
            "w79b-a-live-offer-carried-by-a-folder-rename-is-re-offered-only-when-the-list-changes{changed}",
            changed = if changed { "-list-changed" } else { "-list-unchanged" }
        ),
        ok,
        format!(
            "offered={} | after={} candidates={:?} events={}",
            show(&offered, &o.root),
            show(&after, &o.root),
            candidates_in(&out, doc),
            texts_of(&out)
        ),
    );
    close(&o);
}

fn held_prompt_carried(failures: &mut Vec<String>) {
    let o = open_project(
        "w79b-held-carried",
        &[("sub/a.txt", "OLD\n"), ("sub/a.txt~", "OLD\n"), ("b.txt", "B\n")],
    );
    let (sub, sub2) = (o.root.join("sub"), o.root.join("sub2"));
    let doc = open_doc(&o, "sub/a.txt", None);
    let _b = open_doc(&o, "b.txt", None);
    std::fs::rename(sub.join("a.txt"), sub.join("a.txt~")).unwrap();
    let held = inject(&o.app, o.p, &[renamed(&sub.join("a.txt"), &sub.join("a.txt~"))]);
    let before = snap(&o.app, doc);
    std::fs::rename(&sub, &sub2).unwrap();
    let out = inject(&o.app, o.p, &[renamed(&sub, &sub2)]);
    let after = snap(&o.app, doc);
    check(
        failures,
        "w79b-a-held-prompt-carried-by-a-folder-rename-stays-held-with-one-rescan",
        before.prompt == "held"
            && before.view == ConflictView::DeletedOnDisk
            && after.path == sub2.join("a.txt")
            && after.view == ConflictView::DeletedOnDisk
            && after.prompt == "offered(0)"
            && after.deleted
            && offers_in(&held, doc) == 0
            && offers_in(&out, doc) == 0
            && rescans_in(&out) == 1,
        format!(
            "held_view={:?} held_rescans={} | after={} offers_out={} rescans_out={} events={}",
            before.view,
            rescans_in(&held),
            show(&after, &o.root),
            offers_in(&out, doc),
            rescans_in(&out),
            texts_of(&out)
        ),
    );
    close(&o);
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let o = only.as_deref().unwrap_or("w79");
    let all = o == "w79" || o == "w79all";
    if all || o.contains("w79a") {
        onto_open(failures, "clean");
        onto_open(failures, "dirty");
        onto_open(failures, "real-clean");
        onto_open(failures, "real-dirty");
        onto_open(failures, "docless");
        onto_open(failures, "docless-dirty");
        follow_onto_open(failures, false);
        follow_onto_open(failures, true);
        chain_carried_destination(failures);
        between_chunks_open_at_destination(failures);
        cycles_and_swaps(failures, false);
        cycles_and_swaps(failures, true);
        broken_promise(failures);
        rename_file_refused(failures);
    }
    if all || o.contains("w79b") {
        for answer in ["keepmine", "dismiss"] {
            for chain in [false, true] {
                answered_removal_carried(failures, answer, chain);
            }
        }
        live_offer_carried(failures, false);
        live_offer_carried(failures, true);
        held_prompt_carried(failures);
    }
}
