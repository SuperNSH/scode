use super::*;
use notify::EventKind;
use notify::event::{CreateKind, ModifyKind, RemoveKind, RenameMode};
use notify_debouncer_full::DebouncedEvent;
use scode_workspace::{
    FsEvent, FsEventKind, Watcher as RealWatcher, WatchEvent as RealWatchEvent,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use watch_seam::{
    FsEventKind as SeamKind, WatchEvent as SeamWatchEvent, Watcher as SeamWatcher,
};

#[derive(Clone, Debug)]
struct Snap {
    path: PathBuf,
    view: ConflictView,
    dirty: bool,
    text: String,
}

fn snap(app: &App, doc: DocHandle) -> Snap {
    let info = app.document(doc).expect("info");
    Snap {
        path: info.path.clone(),
        view: info.conflict,
        dirty: info.dirty,
        text: app.document_text(doc).unwrap_or_default(),
    }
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

fn has_rescan(out: &[AppEvent]) -> bool {
    out.iter()
        .any(|e| matches!(e, AppEvent::RescanNeeded { .. }))
}

fn candidates_of(out: &[AppEvent], doc: DocHandle) -> Vec<PathBuf> {
    out.iter()
        .filter_map(|ev| match ev {
            AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => {
                Some(candidates.iter().map(|c| c.path.clone()).collect())
            }
            _ => None,
        })
        .next_back()
        .unwrap_or_default()
}

fn reloads_in(out: &[AppEvent], doc: DocHandle) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc))
        .count()
}

struct Open {
    fx: Fx,
    root: PathBuf,
    app: App,
    p: ProjectHandle,
}

fn open_project(label: &str, files: &[(&str, &str)]) -> Open {
    let fx = fixture(label);
    for (rel, text) in files {
        write(&fx.root, rel, text);
    }
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    super::w66::wait_watcher_installed(&app, p);
    let _ = drain(&app, 250);
    Open {
        root: fx.root.clone(),
        fx,
        app,
        p,
    }
}

fn open_doc(o: &Open, rel: &str, edit: Option<&str>) -> DocHandle {
    let path = o.root.join(rel);
    let doc = o.app.open_document(o.p, &path).expect("open doc");
    if let Some(text) = edit {
        o.app.document_edited(doc, text).unwrap();
    }
    doc
}

fn deb(kind: EventKind, paths: &[&Path]) -> DebouncedEvent {
    let mut event = notify::Event::new(kind);
    for path in paths {
        event = event.add_path(path.to_path_buf());
    }
    DebouncedEvent {
        event,
        time: Instant::now(),
    }
}

fn from_ev(paths: &[&Path]) -> DebouncedEvent {
    deb(
        EventKind::Modify(ModifyKind::Name(RenameMode::From)),
        paths,
    )
}

fn to_ev(paths: &[&Path]) -> DebouncedEvent {
    deb(EventKind::Modify(ModifyKind::Name(RenameMode::To)), paths)
}

fn evs(events: &[SeamWatchEvent]) -> String {
    match events {
        [SeamWatchEvent::RescanNeeded] => "RescanNeeded".to_string(),
        [SeamWatchEvent::Batch(batch)] => format!(
            "Batch({})",
            batch
                .iter()
                .map(|e| format!("{:?}:{}", e.kind, e.path.file_name().unwrap_or_default().to_string_lossy()))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => format!("{events:?}"),
    }
}

fn kind_of(kind: SeamKind) -> FsEventKind {
    match kind {
        SeamKind::Created => FsEventKind::Created,
        SeamKind::Modified => FsEventKind::Modified,
        SeamKind::Removed => FsEventKind::Removed,
        SeamKind::Renamed => FsEventKind::Renamed,
    }
}

fn inject_seam_watch(app: &App, p: ProjectHandle, ev: &SeamWatchEvent) -> Vec<AppEvent> {
    match ev {
        SeamWatchEvent::Batch(batch) => seam::inject_batch(
            app,
            p,
            &batch
                .iter()
                .map(|e| (kind_of(e.kind), e.path.clone(), e.old_path.clone()))
                .collect::<Vec<_>>(),
        ),
        SeamWatchEvent::RescanNeeded => Vec::new(),
    }
}

fn real_events(events: &[RealWatchEvent]) -> String {
    events
        .iter()
        .map(|e| match e {
            RealWatchEvent::RescanNeeded => "RescanNeeded".to_string(),
            RealWatchEvent::Batch(batch) => format!(
                "Batch({})",
                batch
                    .iter()
                    .map(|e| format!("{:?}:{}", e.kind, e.path.file_name().unwrap_or_default().to_string_lossy()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

fn real_watch(root: &Path, ops: impl FnOnce()) -> Vec<RealWatchEvent> {
    let mut w = RealWatcher::new(root, &[]).expect("watcher");
    let _ = w.poll();
    let _ = w.recv_timeout(Duration::from_millis(250));
    ops();
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut events = Vec::new();
    while Instant::now() < deadline {
        if let Ok(Some(ev)) = w.recv_timeout(Duration::from_millis(150)) {
            events.push(ev);
        }
    }
    events
}

fn swap_threads(a: &Path, b: &Path, c: &Path, d: &Path) {
    std::thread::scope(|scope| {
        let (x1, y1) = (a.to_path_buf(), b.to_path_buf());
        let (x2, y2) = (c.to_path_buf(), d.to_path_buf());
        scope.spawn(move || std::fs::rename(&x1, &y1).unwrap());
        scope.spawn(move || std::fs::rename(&x2, &y2).unwrap());
    });
}

fn cookie_pairing(failures: &mut Vec<String>) {
    let mut bad = Vec::new();
    let mut last_events = String::new();
    for round in 0..6 {
        let o = open_project(
            &format!("w74a-interleave-{round}"),
            &[("d1/a.txt", "A\n"), ("d2/c.txt", "C\n")],
        );
        let (a, c) = (o.root.join("d1/a.txt"), o.root.join("d2/c.txt"));
        let (b, d) = (o.root.join("d2/b.txt"), o.root.join("d1/d.txt"));
        let da = open_doc(&o, "d1/a.txt", None);
        let dc = open_doc(&o, "d2/c.txt", None);
        swap_threads(&a, &b, &c, &d);
        let out = drain(&o.app, 1500);
        let (sa, sc) = (snap(&o.app, da), snap(&o.app, dc));
        last_events = format!(
            "{} | {}",
            short(&out, da),
            short(&out, dc)
        );
        let ok = sa.path == b
            && sa.text == "A\n"
            && sa.view == ConflictView::Clean
            && sc.path == d
            && sc.text == "C\n"
            && sc.view == ConflictView::Clean;
        if !ok {
            bad.push(format!(
                "round {round}: a_doc={} a_text={:?} a_view={:?} c_doc={} c_text={:?} c_view={:?}",
                relp(&sa.path, &o.root),
                sa.text,
                sa.view,
                relp(&sc.path, &o.root),
                sc.text,
                sc.view
            ));
        }
    }
    let fx = fixture("w74a-interleave-raw");
    write(&fx.root, "d1/a.txt", "A\n");
    write(&fx.root, "d2/c.txt", "C\n");
    let (a, c) = (fx.root.join("d1/a.txt"), fx.root.join("d2/c.txt"));
    let (b, d) = (fx.root.join("d2/b.txt"), fx.root.join("d1/d.txt"));
    let raw = real_events(&real_watch(&fx.root, || swap_threads(&a, &b, &c, &d)));
    check(
        failures,
        "w74a-interleaved-cross-directory-renames-from-two-threads-pair-by-kernel-cookie",
        bad.is_empty(),
        format!("bad={bad:?} app_events={last_events} raw={raw}"),
    );

    let fx = fixture("w74a-fallback");
    let root = fx.root.clone();
    let (x, y) = (root.join("x.txt"), root.join("y.txt"));
    std::fs::write(&x, "X\n").unwrap();
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &root);
    super::w66::wait_watcher_installed(&app, p);
    let doc = app.open_document(p, &x).expect("open doc");
    let _ = drain(&app, 250);
    std::fs::create_dir_all(fx.base.join("elsewhere")).unwrap();
    std::fs::rename(&x, fx.base.join("elsewhere/x.txt")).unwrap();
    std::fs::write(&y, "Y\n").unwrap();
    let mut w = SeamWatcher::new(&root, &[]).unwrap();
    let _ = w.poll();
    let ev = w.convert_probe(vec![from_ev(&[&x]), to_ev(&[&y])]);
    let detail = evs(std::slice::from_ref(&ev));
    let out = inject_seam_watch(&app, p, &ev);
    let s = snap(&app, doc);
    check(
        failures,
        "w74a-cookieless-single-candidate-fallback-never-joins-a-move-out-with-a-move-in",
        s.path == x && s.view == ConflictView::DeletedOnDisk && s.text == "X\n",
        format!(
            "seam={detail} | doc={} view={:?} text={:?} disk_y={:?} events={}",
            relp(&s.path, &root),
            s.view,
            s.text,
            disk_text(&y),
            short(&out, doc)
        ),
    );

    let o = open_project(
        "w74a-swap-split",
        &[("a.txt", "A\n"), ("b.txt", "B\n")],
    );
    let da = open_doc(&o, "a.txt", None);
    let db = open_doc(&o, "b.txt", None);
    let (a, b, t) = (o.root.join("a.txt"), o.root.join("b.txt"), o.root.join("t"));
    std::fs::rename(&a, &t).unwrap();
    let out1 = seam::inject_batch(&o.app, o.p, &[renamed(&a, &t)]);
    let mid = snap(&o.app, da);
    std::fs::rename(&b, &a).unwrap();
    std::fs::rename(&t, &b).unwrap();
    let out2 = seam::inject_batch(
        &o.app,
        o.p,
        &[renamed(&b, &a), renamed(&t, &b)],
    );
    let (sa, sb) = (snap(&o.app, da), snap(&o.app, db));
    check(
        failures,
        "w74a-swap-emitted-across-two-watcher-batches-keeps-each-document-on-its-own-file",
        sa.path == b && sa.text == "A\n" && sb.path == a && sb.text == "B\n",
        format!(
            "after_batch1 a_doc={} a_view={:?} | a_doc={} a_text={:?} b_doc={} b_text={:?} events=[{}][{}]",
            relp(&mid.path, &o.root),
            mid.view,
            relp(&sa.path, &o.root),
            sa.text,
            relp(&sb.path, &o.root),
            sb.text,
            short(&out1, da),
            short(&out2, db)
        ),
    );
}

fn batch_units(failures: &mut Vec<String>) {
    for open_dest in [false, true] {
        let files: Vec<(&str, &str)> = if open_dest {
            vec![("a.txt", "A\n"), ("c.txt", "C\n")]
        } else {
            vec![("a.txt", "A\n")]
        };
        let o = open_project(
            &format!("w74b-rm-dest-{open_dest}"),
            &files,
        );
        let da = open_doc(&o, "a.txt", None);
        let dc = open_dest.then(|| open_doc(&o, "c.txt", None));
        let (a, c) = (o.root.join("a.txt"), o.root.join("c.txt"));
        std::fs::rename(&a, &c).unwrap();
        std::fs::remove_file(&c).unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&a, &c), removed(&c)]);
        let sa = snap(&o.app, da);
        let mut ok = sa.view == ConflictView::DeletedOnDisk
            && sa.text == "A\n"
            && has_rescan(&out)
            && offers_in(&out, da) == 1;
        let mut detail = format!(
            "a_doc={} a_view={:?} a_text={:?} offers={} rescan={}",
            relp(&sa.path, &o.root),
            sa.view,
            sa.text,
            offers_in(&out, da),
            has_rescan(&out)
        );
        if let Some(dc) = dc {
            let sc = snap(&o.app, dc);
            ok &= sc.view == ConflictView::DeletedOnDisk && sc.text == "C\n";
            detail.push_str(&format!(
                " | c_doc={} c_view={:?} c_text={:?}",
                relp(&sc.path, &o.root),
                sc.view,
                sc.text
            ));
        }
        check(
            failures,
            &format!(
                "w74b-repath-then-destination-removed-in-the-same-batch-is-surfaced-open-dest-{open_dest}"
            ),
            ok,
            format!("{detail} events={}", short(&out, da)),
        );
    }

    let o = open_project("w74b-replaced", &[("a.txt", "A\n")]);
    let da = open_doc(&o, "a.txt", None);
    let (a, b) = (o.root.join("a.txt"), o.root.join("b.txt"));
    std::fs::rename(&a, &b).unwrap();
    std::fs::remove_file(&b).unwrap();
    std::fs::write(&b, "NEW\n").unwrap();
    let out = seam::inject_batch(
        &o.app,
        o.p,
        &[renamed(&a, &b), removed(&b), created(&b)],
    );
    let sa = snap(&o.app, da);
    check(
        failures,
        "w74b-repath-then-destination-replaced-in-the-same-batch-observes-the-final-bytes-once",
        sa.path == b
            && sa.view == ConflictView::Clean
            && sa.text == "NEW\n"
            && reloads_in(&out, da) == 1
            && !has_rescan(&out),
        format!(
            "a_doc={} a_view={:?} a_text={:?} reloads={} events={}",
            relp(&sa.path, &o.root),
            sa.view,
            sa.text,
            reloads_in(&out, da),
            short(&out, da)
        ),
    );

    for lead in [0usize, 255, 256] {
        let o = open_project(
            &format!("w74b-straddle-{lead}"),
            &[("a.txt", "A\n"), ("b.txt", "B\n")],
        );
        let da = open_doc(&o, "a.txt", None);
        let db = open_doc(&o, "b.txt", None);
        let (a, b, t) = (o.root.join("a.txt"), o.root.join("b.txt"), o.root.join("t"));
        std::fs::rename(&a, &t).unwrap();
        std::fs::rename(&b, &a).unwrap();
        std::fs::rename(&t, &b).unwrap();
        let mut queued: Vec<Ev> = Vec::new();
        for i in 0..lead {
            let filler = write(&o.root, &format!("n{i:03}.txt"), "n\n");
            queued.push(created(&filler));
        }
        queued.push(renamed(&a, &b));
        queued.push(renamed(&b, &a));
        seam::queue_batch(&o.app, o.p, &queued);
        let polls = AtomicUsize::new(0);
        let mut out = Vec::new();
        while seam::pending_len(&o.app, o.p) > 0 {
            polls.fetch_add(1, Ordering::SeqCst);
            out.extend(o.app.poll_events(Duration::from_millis(20)));
        }
        let (sa, sb) = (snap(&o.app, da), snap(&o.app, db));
        let distinct = sa.path != sb.path;
        check(
            failures,
            &format!(
                "w74b-swap-renames-straddling-the-256-event-poll-chunk-keep-each-document-on-its-own-file-lead-{lead}"
            ),
            sa.path == b
                && sa.text == "A\n"
                && sb.path == a
                && sb.text == "B\n"
                && distinct
                && sa.view == ConflictView::Clean
                && sb.view == ConflictView::Clean,
            format!(
                "events={} polls={} a_doc={} a_text={:?} a_view={:?} b_doc={} b_text={:?} b_view={:?} same_path={}",
                queued.len(),
                polls.load(Ordering::SeqCst),
                relp(&sa.path, &o.root),
                sa.text,
                sa.view,
                relp(&sb.path, &o.root),
                sb.text,
                sb.view,
                !distinct
            ),
        );
    }

    for coalesced in [false, true] {
        let o = open_project(
            &format!("w74b-folder-then-file-{coalesced}"),
            &[("d/f.txt", "F\n")],
        );
        let da = open_doc(&o, "d/f.txt", None);
        let (d, e, x) = (o.root.join("d"), o.root.join("e"), o.root.join("x.txt"));
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(e.join("f.txt"), &x).unwrap();
        let raw = vec![
            FsEvent::renamed(&d, &e),
            FsEvent::renamed(e.join("f.txt"), &x),
        ];
        let events: Vec<Ev> = if coalesced {
            scode_workspace::coalesce(&raw)
                .into_iter()
                .map(|ev| (ev.kind, ev.path, ev.old_path))
                .collect()
        } else {
            raw.iter()
                .map(|ev| (ev.kind, ev.path.clone(), ev.old_path.clone()))
                .collect()
        };
        let out = seam::inject_batch(&o.app, o.p, &events);
        let sa = snap(&o.app, da);
        check(
            failures,
            &format!(
                "w74b-folder-then-file-rename-in-one-batch-lands-the-document-on-its-final-file-coalesced-{coalesced}"
            ),
            sa.path == x && sa.view == ConflictView::Clean && sa.text == "F\n",
            format!(
                "events={events:?} a_doc={} a_view={:?} a_text={:?} offers={} events_out={}",
                relp(&sa.path, &o.root),
                sa.view,
                sa.text,
                offers_in(&out, da),
                short(&out, da)
            ),
        );
    }

    let o = open_project("w74b-chain-out", &[("a.txt", "A\n")]);
    let da = open_doc(&o, "a.txt", None);
    let a = o.root.join("a.txt");
    let mid = o.root.join("sub/b.txt");
    std::fs::create_dir_all(o.root.join("sub")).unwrap();
    let out_dir = o.fx.base.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::rename(&a, &mid).unwrap();
    std::fs::rename(&mid, out_dir.join("b.txt")).unwrap();
    let out = drain(&o.app, 1500);
    let sa = snap(&o.app, da);
    check(
        failures,
        "w74b-rename-chain-ending-outside-the-root-is-surfaced-as-an-unexplained-removal",
        sa.view == ConflictView::DeletedOnDisk
            && sa.text == "A\n"
            && has_rescan(&out)
            && (sa.path == a || sa.path == mid),
        format!(
            "a_doc={} a_view={:?} a_text={:?} offers={} outside_exists={} events={}",
            relp(&sa.path, &o.root),
            sa.view,
            sa.text,
            offers_in(&out, da),
            out_dir.join("b.txt").exists(),
            short(&out, da)
        ),
    );
}

fn jetbrains_safe_write(failures: &mut Vec<String>) {
    for real in [false, true] {
        let o = open_project("w74c-jetbrains", &[("f.txt", "V1\n")]);
        let doc = open_doc(&o, "f.txt", None);
        let f = o.root.join("f.txt");
        let old = o.root.join("f.txt___jb_old___");
        let tmp = o.root.join("f.txt___jb_tmp___");
        std::fs::rename(&f, &old).unwrap();
        std::fs::write(&tmp, "V2\n").unwrap();
        std::fs::rename(&tmp, &f).unwrap();
        let (out1, out2) = if real {
            (drain(&o.app, 900), {
                std::fs::remove_file(&old).unwrap();
                drain(&o.app, 900)
            })
        } else {
            let out1 = seam::inject_batch(
                &o.app,
                o.p,
                &[renamed(&f, &old), renamed(&tmp, &f)],
            );
            std::fs::remove_file(&old).unwrap();
            (out1, seam::inject_batch(&o.app, o.p, &[removed(&old)]))
        };
        let s = snap(&o.app, doc);
        check(
            failures,
            &format!("w74c-jetbrains-safe-write-keeps-the-document-on-the-real-file-real-{real}"),
            s.path == f && s.view == ConflictView::Clean && s.text == "V2\n",
            format!(
                "path={} view={:?} text={:?} disk_f={:?} old_exists={} events=[{}][{}]",
                relp(&s.path, &o.root),
                s.view,
                s.text,
                disk_text(&f),
                old.exists(),
                short(&out1, doc),
                short(&out2, doc)
            ),
        );
    }
}

fn predicate_shapes(failures: &mut Vec<String>) {
    let kelvin = "\u{212A}";
    let dotted_i = "\u{0130}";
    let dotless_i = "\u{0131}";
    let cases: Vec<(String, String, bool)> = vec![
        ("f.txt".into(), "f.txt.~7~".into(), true),
        ("f.txt".into(), "f.txt.2026-12-19T10:00:00Z".into(), true),
        ("f.txt".into(), "f.txt.bak.2026-12-19".into(), true),
        ("f.txt".into(), "f.txt_2026-12-19".into(), true),
        ("report.md".into(), "report.md.2024".into(), false),
        ("x.py".into(), "x.py.1.2.3".into(), false),
        ("x.py".into(), "x.py.bak.old".into(), false),
        ("f.txt".into(), "F.TXT".into(), false),
        ("k.txt".into(), format!("{kelvin}.TXT~"), true),
        ("i.txt".into(), format!("{dotted_i}.TXT~"), false),
        (format!("{dotless_i}.txt"), "I.TXT~".into(), false),
    ];
    let mut bad = Vec::new();
    for (src, dest, hold) in &cases {
        let o = open_project("w74c-pred", &[(src, "v1\n")]);
        let doc = open_doc(&o, src, None);
        let from = o.root.join(src);
        let to = o.root.join(dest);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::rename(&from, &to).unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&from, &to)]);
        let s = snap(&o.app, doc);
        let held = s.path == from && s.view == ConflictView::DeletedOnDisk;
        let followed = s.path == to && s.view == ConflictView::Clean;
        if (*hold && !held) || (!hold && !followed) {
            bad.push(format!(
                "{src}->{dest}: expect_hold={hold} path={} view={:?}",
                relp(&s.path, &o.root),
                s.view
            ));
        }
    }
    check(
        failures,
        "w74c-backup-predicate-numbered-timestamped-and-unicode-folded-shapes",
        bad.is_empty(),
        format!("bad={bad:?} (Kelvin K folds to k; I and dotless i, dotted İ and i are distinct names under Unicode default folding)"),
    );

    let info_cases: Vec<(&str, &str)> = vec![
        ("x.txt", "x.txt.123456"),
        ("x.txt", "x_20240101"),
        ("x.txt", "x-100000"),
        ("x.txt", "x.txt.12345"),
        ("straße.txt", "STRASSE.TXT~"),
        ("Makefile", "Makefile.orig"),
        ("config.json", "config.json.2024-01-01"),
    ];
    let mut held_list = Vec::new();
    let mut followed_list = Vec::new();
    for (src, dest) in &info_cases {
        let o = open_project("w74c-pred-info", &[(src, "v1\n")]);
        let doc = open_doc(&o, src, None);
        let from = o.root.join(src);
        let to = o.root.join(dest);
        std::fs::rename(&from, &to).unwrap();
        let _ = seam::inject_batch(&o.app, o.p, &[renamed(&from, &to)]);
        let s = snap(&o.app, doc);
        if s.path == from {
            held_list.push(format!("{src}->{dest}"));
        } else {
            followed_list.push(format!("{src}->{dest}"));
        }
    }
    info(
        "w74c-predicate-false-positive-candidates",
        format!("held={held_list:?} followed={followed_list:?}"),
    );
}

fn scan_and_races(failures: &mut Vec<String>) {
    {
        let fx = fixture("w74d-decoys");
        let size = 64 * 1024 * 1024;
        let mut body = vec![0u8; size];
        for (i, b) in body.iter_mut().enumerate() {
            *b = if i % 64 == 63 {
                b'\n'
            } else {
                b'a' + ((i * 31 + (i >> 8)) % 26) as u8
            };
        }
        let doc_path = fx.root.join("big.txt");
        std::fs::write(&doc_path, &body).unwrap();
        let moved = fx.root.join("moved.txt");
        std::fs::write(&moved, &body).unwrap();
        let mut decoy = body.clone();
        for b in &mut decoy[scode_workspace::IDENTITY_EDGE_BYTES..size - scode_workspace::IDENTITY_EDGE_BYTES] {
            *b = b'z';
        }
        for i in 0..4 {
            std::fs::write(fx.root.join(format!("decoy{i}.txt")), &decoy).unwrap();
        }
        drop(decoy);
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        super::w66::wait_watcher_installed(&app, p);
        let doc = app.open_document(p, &doc_path).expect("open");
        let _ = drain(&app, 400);
        std::fs::remove_file(&doc_path).unwrap();
        let (listings, reads) = seam::install_listing_counter(&app);
        seam::queue_batch(&app, p, &[removed(&doc_path)]);
        let mut out = Vec::new();
        let started = Instant::now();
        let lock_ms = seam::max_lock_wait_ms(&app, || {
            out = app.poll_events(Duration::from_millis(20));
        });
        let took = started.elapsed();
        let s = snap(&app, doc);
        let found_moved = candidates_of(&out, doc).iter().any(|c| c == &moved);
        check(
            failures,
            "w74d-decoys-sharing-head-and-tail-are-read-under-the-deadline-outside-the-lock",
            s.view == ConflictView::DeletedOnDisk
                && took <= Duration::from_millis(150)
                && lock_ms <= 20.0,
            format!(
                "scan_took={took:?} max_lock_wait={lock_ms:.3}ms listings={} reads={} found_moved={found_moved} candidates={} (4 x 64 MiB same-head-tail decoys + the moved file)",
                listings.load(Ordering::SeqCst),
                reads.load(Ordering::SeqCst),
                candidates_of(&out, doc).len()
            ),
        );
    }

    {
        let o = open_project("w74d-save-race", &[("f.txt", "OLD\n")]);
        let doc = open_doc(&o, "f.txt", Some("USER\n"));
        let f = o.root.join("f.txt");
        std::fs::write(&f, "EXT\n").unwrap();
        let hook = seam74::install_fs_hook(&o.app);
        seam74::before_read_save(&hook, &o.app, &f, doc);
        seam::queue_batch(&o.app, o.p, &[modified(&f)]);
        let out = o.app.poll_events(Duration::from_millis(20));
        let s = snap(&o.app, doc);
        let disk = disk_text(&f);
        let echo = drain(&o.app, 1500);
        let s2 = snap(&o.app, doc);
        check(
            failures,
            "w74d-a-save-landing-during-the-unlocked-batch-read-is-never-reverted-by-a-stale-observation",
            s.text == disk && s.view == ConflictView::Clean && s2.text == disk_text(&f),
            format!(
                "after_poll text={:?} disk={disk:?} view={:?} dirty={} | after_echo text={:?} view={:?} events={} | {}",
                s.text,
                s.view,
                s.dirty,
                s2.text,
                s2.view,
                short(&out, doc),
                short(&echo, doc)
            ),
        );
    }

    {
        let o = open_project("w74d-vanish", &[("a.txt", "v1\n")]);
        let da = open_doc(&o, "a.txt", None);
        let a = o.root.join("a.txt");
        let b = write(&o.root, "b.txt", "v1\n");
        let hook = seam74::install_fs_hook(&o.app);
        hook.fail_range_once(&b);
        std::fs::remove_file(&a).unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[removed(&a)]);
        let first = candidates_of(&out, da);
        let echo = drain(&o.app, 900);
        std::thread::sleep(Duration::from_millis(100));
        let changed = o.app.reconcile_moves().expect("reconcile");
        let last = candidates_of(&echo, da);
        check(
            failures,
            "w74d-a-candidate-unreadable-during-the-scan-is-listed-by-the-next-tree-revision",
            first.is_empty() && last.iter().any(|c| c == &b) && changed == 0,
            format!(
                "first_candidates={first:?} echo_candidates={last:?} reconcile_changed={changed} events={}",
                short(&echo, da)
            ),
        );
    }

    {
        let o = open_project("w74d-follow-race", &[("f.txt", "v1\n")]);
        let da = open_doc(&o, "f.txt", None);
        let f = o.root.join("f.txt");
        let g = write(&o.root, "g.txt", "v1\n");
        std::fs::remove_file(&f).unwrap();
        let _ = seam::inject_batch(&o.app, o.p, &[removed(&f)]);
        let _ = drain(&o.app, 500);
        std::fs::write(&f, "v1\n").unwrap();
        let hook = seam74::install_fs_hook(&o.app);
        let (tx_in, rx_in) = mpsc::channel();
        let (tx_go, rx_go) = mpsc::channel();
        hook.before_read(&f, move || {
            let _ = tx_in.send(());
            let _ = rx_go.recv_timeout(Duration::from_secs(5));
        });
        let app = &o.app;
        let mut follow: ScodeResult<()> = Ok(());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let rx_in = rx_in;
                let _ = rx_in.recv_timeout(Duration::from_secs(5));
                follow = app.follow_move(da, &g);
                let _ = tx_go.send(());
            });
            let _ = app.reconcile_moves();
        });
        let s = snap(&o.app, da);
        let echo = drain(&o.app, 900);
        let s2 = snap(&o.app, da);
        check(
            failures,
            "w74d-follow-move-during-the-unlocked-reconcile-read-is-not-clobbered-by-the-heal",
            follow.is_ok()
                && s.path == g
                && s.view == ConflictView::Clean
                && s2.path == g
                && s2.text == "v1\n",
            format!(
                "follow={follow:?} after={} view={:?} | after_echo path={} view={:?} text={:?} events={}",
                relp(&s.path, &o.root),
                s.view,
                relp(&s2.path, &o.root),
                s2.view,
                s2.text,
                short(&echo, da)
            ),
        );
    }
}

fn retarget_end_to_end(failures: &mut Vec<String>) {
    let fx = fixture("w74e-retarget");
    let f = write(&fx.root, "a.txt", "v1\n");
    let app = new_app(&fx.storage);
    let doc = app.open_document_read_only(&f).expect("open read-only");
    let p = seam::doc_project(&app, doc).expect("project");
    super::w66::wait_watcher_installed(&app, p);
    let _ = drain(&app, 300);
    let single_file = seam::watcher_only(&app, p).is_some();
    std::fs::remove_file(&f).unwrap();
    let out = poll_until(&app, Duration::from_secs(3), |ev| {
        matches!(ev, AppEvent::Conflict { doc: d, view: ConflictView::DeletedOnDisk } if *d == doc)
    });
    let mut rescan_storm = 0;
    let storm_started = Instant::now();
    while storm_started.elapsed() < Duration::from_millis(1000) {
        rescan_storm += app
            .poll_events(Duration::from_millis(20))
            .iter()
            .filter(|ev| matches!(ev, AppEvent::RescanNeeded { .. }))
            .count();
    }
    info(
        "w74e-single-file-deleted-document-rescan-storm",
        format!("rescan_needed_events_in_1s={rescan_storm}"),
    );
    let g = write(&fx.root, "sub/a.txt", "v1\n");
    let followed = app.follow_move(doc, &g);
    let only = seam::watcher_only(&app, p);
    let watch_root = seam::watcher_root(&app, p);
    std::fs::write(&g, "v2\n").unwrap();
    let echo = poll_until(&app, Duration::from_secs(3), |ev| {
        matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)
    });
    let s = snap(&app, doc);
    check(
        failures,
        "w74e-single-file-retarget-then-external-write-at-the-new-path-is-observed",
        single_file
            && followed.is_ok()
            && only.as_ref().and_then(|o| o.as_deref()) == Some(g.as_path())
            && watch_root.as_deref() == Some(fx.root.join("sub").as_path())
            && s.path == g
            && s.text == "v2\n"
            && s.view == ConflictView::Clean,
        format!(
            "single_file={single_file} followed={followed:?} only={} watch_root={} path={} view={:?} text={:?} events=[{}][{}]",
            only.as_ref().and_then(|o| o.as_deref()).map(|p| relp(p, &fx.root)).unwrap_or_default(),
            watch_root.as_ref().map(|p| relp(p, &fx.root)).unwrap_or_default(),
            relp(&s.path, &fx.root),
            s.view,
            s.text,
            short(&out, doc),
            short(&echo, doc)
        ),
    );
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let o = only.as_deref().unwrap_or("w74");
    let all = o == "w74" || o == "w74all";
    if all || o.contains("w74a") {
        cookie_pairing(failures);
    }
    if all || o.contains("w74b") {
        batch_units(failures);
    }
    if all || o.contains("w74c") {
        jetbrains_safe_write(failures);
        predicate_shapes(failures);
    }
    if all || o.contains("w74d") {
        scan_and_races(failures);
    }
    if all || o.contains("w74e") {
        retarget_end_to_end(failures);
    }
}
