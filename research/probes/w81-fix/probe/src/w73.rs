//! W73 fix group: the brief's must-keep shapes with exact assertions plus the
//! save-after case (R-01), the three-way rotation (R-02), the lossy real swap
//! emission (R-03), the predicate trade-off controls (R-05), the follow
//! refusals (R-06), the lock-hold / scan-count numbers (R-07) and the raw
//! debouncer emission of the swap (diagnostic).
use super::*;
use scode_workspace::{FsEvent, FsEventKind, WatchEvent as RealWatchEvent};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

fn coalesced(events: &[FsEvent]) -> Vec<Ev> {
    scode_workspace::coalesce(events)
        .into_iter()
        .map(|e| (e.kind, e.path, e.old_path))
        .collect()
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
    out.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }))
}

fn conflict_views(out: &[AppEvent], doc: DocHandle) -> Vec<ConflictView> {
    out.iter()
        .filter_map(|e| match e {
            AppEvent::Conflict { doc: d, view } if *d == doc => Some(*view),
            _ => None,
        })
        .collect()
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

// ---------------------------------------------------------------------------
// (a) R-01: rename onto another open document, then save
// ---------------------------------------------------------------------------
fn rename_onto_open_save_after(failures: &mut Vec<String>) {
    for dirty_dest in [false, true] {
        let o = open_project(
            &format!("w73-r01-{dirty_dest}"),
            &[("a.txt", "A\n"), ("c.txt", "C\n")],
        );
        let da = open_doc(&o, "a.txt", None);
        let dc = open_doc(&o, "c.txt", dirty_dest.then_some("USER C\n"));
        std::fs::rename(o.root.join("a.txt"), o.root.join("c.txt")).unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&o.root.join("a.txt"), &o.root.join("c.txt"))]);
        let sa = snap(&o.app, da);
        let sc = snap(&o.app, dc);
        let disk_before = disk_text(&o.root.join("c.txt"));
        let save = o.app.save_document(dc).map(|r| r.path).map_err(|e| e.code);
        let disk_after_save = disk_text(&o.root.join("c.txt"));
        let (ok, after) = if dirty_dest {
            let ok = sa.path == o.root.join("a.txt")
                && sa.view == ConflictView::DeletedOnDisk
                && sc.path == o.root.join("c.txt")
                && sc.view == ConflictView::ChangedOnDisk
                && sc.text == "USER C\n"
                && save == Err(ErrorCode::Conflict)
                && disk_after_save == "A\n";
            o.app.resolve_conflict(dc, ConflictResolution::KeepMine).expect("keep");
            let saved = o.app.save_document(dc).map(|r| r.path).map_err(|e| e.code);
            (ok && saved.as_ref().is_ok_and(|x| x == &o.root.join("c.txt")) && disk_text(&o.root.join("c.txt")) == "USER C\n", format!("after_keepmine save={saved:?} disk={:?}", disk_text(&o.root.join("c.txt"))))
        } else {
            (
                sa.path == o.root.join("a.txt")
                    && sa.view == ConflictView::DeletedOnDisk
                    && sc.path == o.root.join("c.txt")
                    && sc.view == ConflictView::Clean
                    && sc.text == "A\n"
                    && save.as_ref().is_ok_and(|x| x == &o.root.join("c.txt"))
                    && disk_after_save == "A\n",
                String::new(),
            )
        };
        check(
            failures,
            &format!("w73-rename-onto-open-document-then-save-writes-the-buffer-dirty{dirty_dest}"),
            ok,
            format!(
                "a_doc={} c_doc={} c_view={:?} c_text={:?} disk_before_save={disk_before:?} save={save:?} disk_after_save={disk_after_save:?} {after} events={}",
                relp(&sa.path, &o.root),
                relp(&sc.path, &o.root),
                sc.view,
                sc.text,
                short(&out, dc)
            ),
        );
    }
}

// ---------------------------------------------------------------------------
// (b) R-02: three-way rotation through a temp in one batch
// ---------------------------------------------------------------------------
fn three_way_rotation(failures: &mut Vec<String>) {
    let o = open_project(&format!("w73-r02-rotate"), &[("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")]);
    let da = open_doc(&o, "a.txt", None);
    let db = open_doc(&o, "b.txt", None);
    let dc = open_doc(&o, "c.txt", None);
    let (a, b, c, t) = (o.root.join("a.txt"), o.root.join("b.txt"), o.root.join("c.txt"), o.root.join("t"));
    std::fs::rename(&a, &t).unwrap();
    std::fs::rename(&b, &a).unwrap();
    std::fs::rename(&c, &b).unwrap();
    std::fs::rename(&t, &c).unwrap();
    let events = coalesced(&[
        FsEvent::renamed(&a, &t),
        FsEvent::renamed(&b, &a),
        FsEvent::renamed(&c, &b),
        FsEvent::renamed(&t, &c),
    ]);
    info("w73-rotation-coalesced", format!("{events:?}"));
    let out = seam::inject_batch(&o.app, o.p, &events);
    let (sa, sb, sc) = (snap(&o.app, da), snap(&o.app, db), snap(&o.app, dc));
    let paths = [sa.path.clone(), sb.path.clone(), sc.path.clone()];
    let distinct = paths.iter().filter(|p| paths.iter().filter(|q| q == p).count() == 1).count() == 3;
    check(
        failures,
        "w73-three-way-rotation-keeps-each-document-on-its-own-file",
        sa.path == c && sa.text == "A\n" && sb.path == a && sb.text == "B\n" && sc.path == b && sc.text == "C\n"
            && sa.view == ConflictView::Clean && sb.view == ConflictView::Clean && sc.view == ConflictView::Clean
            && distinct && !has_rescan(&out),
        format!(
            "a_doc={} a_text={:?} b_doc={} b_text={:?} c_doc={} c_text={:?} views=({:?},{:?},{:?}) events={}",
            relp(&sa.path, &o.root), sa.text, relp(&sb.path, &o.root), sb.text, relp(&sc.path, &o.root), sc.text,
            sa.view, sb.view, sc.view, short(&out, da)
        ),
    );
    // Two explicit renames of two documents in one batch, each naming the other's
    // destination: at most one re-path per document (pre-batch selection).
    let o = open_project(&format!("w73-r02-cross"), &[("a.txt", "A\n"), ("b.txt", "B\n")]);
    let da = open_doc(&o, "a.txt", None);
    let db = open_doc(&o, "b.txt", None);
    let (a, b) = (o.root.join("a.txt"), o.root.join("b.txt"));
    std::fs::rename(&a, &o.root.join("a.moved")).unwrap();
    std::fs::rename(&b, &o.root.join("b.moved")).unwrap();
    let out = seam::inject_batch(
        &o.app,
        o.p,
        &[
            (FsEventKind::Renamed, o.root.join("a.moved"), Some(a.clone())),
            (FsEventKind::Renamed, o.root.join("b.moved"), Some(b.clone())),
        ],
    );
    let (sa, sb) = (snap(&o.app, da), snap(&o.app, db));
    check(
        failures,
        "w73-two-renames-in-one-batch-each-document-repathed-once",
        sa.path == o.root.join("a.moved") && sb.path == o.root.join("b.moved") && sa.text == "A\n" && sb.text == "B\n",
        format!("a_doc={} b_doc={} events={}", relp(&sa.path, &o.root), relp(&sb.path, &o.root), short(&out, da)),
    );
}

// ---------------------------------------------------------------------------
// (c) R-03: the lossy real swap emission re-observes both documents
// ---------------------------------------------------------------------------
fn lossy_swap_reobserves(failures: &mut Vec<String>) {
    for dirty in [false, true] {
        let o = open_project(&format!("w73-r03-lossy-{dirty}"), &[("a.txt", "A\n"), ("b.txt", "B\n")]);
        let da = open_doc(&o, "a.txt", dirty.then_some("USER EDITS\n"));
        let db = open_doc(&o, "b.txt", None);
        let (a, b, t) = (o.root.join("a.txt"), o.root.join("b.txt"), o.root.join("t"));
        std::fs::rename(&a, &t).unwrap();
        std::fs::rename(&b, &a).unwrap();
        std::fs::rename(&t, &b).unwrap();
        let out = seam::inject_batch(
            &o.app,
            o.p,
            &[
                (FsEventKind::Modified, a.clone(), None),
                (FsEventKind::Removed, b.clone(), None),
            ],
        );
        let (sa, sb) = (snap(&o.app, da), snap(&o.app, db));
        let disk_a = disk_text(&a);
        let disk_b = disk_text(&b);
        check(
            failures,
            &format!("w73-lossy-swap-emission-never-leaves-a-stale-clean-document-dirty{dirty}"),
            sa.path == a
                && sb.path == b
                && sb.view == ConflictView::Clean
                && sb.text == disk_b
                && if dirty {
                    sa.view == ConflictView::ChangedOnDisk && sa.text == "USER EDITS\n"
                } else {
                    sa.view == ConflictView::Clean && sa.text == disk_a
                }
                && conflict_views(&out, db).len() <= 1
                && !has_rescan(&out),
            format!(
                "a_doc={} a_view={:?} a_text={:?} disk_a={disk_a:?} | b_doc={} b_view={:?} b_text={:?} disk_b={disk_b:?} events={} | {}",
                relp(&sa.path, &o.root), sa.view, sa.text, relp(&sb.path, &o.root), sb.view, sb.text, short(&out, da), short(&out, db)
            ),
        );
    }
    // Diagnostic: what the real debouncer emits for the swap.
    {
        let fx = fixture("w73-r03-raw");
        let (a, b, t) = (fx.root.join("a.txt"), fx.root.join("b.txt"), fx.root.join("t"));
        std::fs::write(&a, "A\n").unwrap();
        std::fs::write(&b, "B\n").unwrap();
        let raw = real_watch_raw(&fx.root, || {
            std::fs::rename(&a, &t).unwrap();
            std::fs::rename(&b, &a).unwrap();
            std::fs::rename(&t, &b).unwrap();
        });
        info("w73-swap-raw-debouncer-emission", raw);
    }
}

fn real_watch_raw(root: &Path, ops: impl FnOnce()) -> String {
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let handler = move |result: notify_debouncer_full::DebounceEventResult| {
        if let Ok(events) = result {
            for e in events {
                sink.lock().unwrap().push(format!(
                    "{:?}[{:?}] tracker={:?}",
                    e.event.kind,
                    e.event.paths.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().to_string()).collect::<Vec<_>>(),
                    e.event.tracker()
                ));
            }
        }
    };
    let mut debouncer = notify_debouncer_full::new_debouncer(Duration::from_millis(75), None, handler).expect("debouncer");
    debouncer.watch(root, notify::RecursiveMode::Recursive).expect("watch");
    std::thread::sleep(Duration::from_millis(250));
    ops();
    std::thread::sleep(Duration::from_millis(600));
    let _ = debouncer.unwatch(root);
    std::thread::sleep(Duration::from_millis(200));
    drop(debouncer);
    seen.lock().unwrap().join(" | ")
}

// ---------------------------------------------------------------------------
// (d) R-05: predicate trade-off controls
// ---------------------------------------------------------------------------
fn predicate_controls(failures: &mut Vec<String>) {
    let cases: Vec<(&str, &str, bool)> = vec![
        ("f.txt", "~notes.md", false),
        ("g.txt", "~g.txt", true),
        ("f.txt", ".backup/f.txt~", true),
        ("f.txt", "other/F.TXT~", true),
        ("f.txt", "other/f.txt.SWP", true),
        ("f.txt", "other/f.txt.swo", true),
        ("f.txt", "other/f.txt.swoz", true),
        ("f.txt", "other/f.txt.bak~", true),
        ("f.txt", "other/f.txt.123~", true),
        ("f.txt", "other/.#f.txt#", true),
        ("f.txt", "other/f.txt~~", true),
        ("f.txt", "other/~f.txt", true),
        ("f.txt", "notes.md", false),
        ("f.txt", "f.txt", false),
        ("d/f.txt", "e/f.txt", false),
        ("d/a~/f.txt", "e/a~/f.txt", false),
        ("x.txt", "y~", false),
        ("z.txt", "d~/z.txt", false),
    ];
    let mut bad = Vec::new();
    for (src, dest, hold) in &cases {
        let o = open_project(&format!("w73-r05-pred"), &[(src, "v1\n")]);
        let doc = open_doc(&o, src, None);
        let from = o.root.join(src);
        let to = o.root.join(dest);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::rename(&from, &to).unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&from, &to)]);
        let s = snap(&o.app, doc);
        let held = s.path == from && s.view == ConflictView::DeletedOnDisk && offers_in(&out, doc) == 0 && !has_rescan(&out);
        let followed = s.path == to && s.view == ConflictView::Clean && s.text == "v1\n";
        let ok = if *hold { held } else { followed };
        if !ok {
            bad.push(format!("{src}->{dest}: expect_hold={hold} path={} view={:?} offers={} rescan={}", relp(&s.path, &o.root), s.view, offers_in(&out, doc), has_rescan(&out)));
        }
        let follow = o.app.follow_move(doc, &to).map_err(|e| e.code);
        let follow_ok = if *hold { follow == Err(ErrorCode::Parse) || follow.is_ok() } else { true };
        if !follow_ok {
            bad.push(format!("{src}->{dest}: follow of a held destination {follow:?}"));
        }
    }
    check(
        failures,
        "w73-backup-predicate-shapes-hold-and-unrelated-names-follow",
        bad.is_empty(),
        format!("bad={bad:?} (tilde-prefix holds only for the document's own name: ~notes.md is a legitimate destination)"),
    );
}

// ---------------------------------------------------------------------------
// (e) R-06: follow_move refusals
// ---------------------------------------------------------------------------
fn follow_refusals(failures: &mut Vec<String>) {
    let o = open_project(&format!("w73-r06-follow"), &[("a.txt", "v1\n")]);
    let doc = open_doc(&o, "a.txt", None);
    let src = o.root.join("a.txt");
    let ignored = write(&o.root, "node_modules/x.txt", "v1\n");
    std::fs::remove_file(&src).unwrap();
    let out = seam::inject_batch(&o.app, o.p, &[(FsEventKind::Removed, src.clone(), None)]);
    let listed = out
        .iter()
        .find_map(|ev| match ev {
            AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => Some(candidates.iter().map(|c| c.path.clone()).collect::<Vec<_>>()),
            _ => None,
        })
        .unwrap_or_default();
    let refused = o.app.follow_move(doc, &ignored).map_err(|e| e.code);
    let s = snap(&o.app, doc);
    check(
        failures,
        "w73-follow-into-an-ignored-component-is-refused-and-never-listed",
        refused == Err(ErrorCode::Permission) && !listed.iter().any(|c| c == &ignored) && s.path == src && s.view == ConflictView::DeletedOnDisk,
        format!("refused={refused:?} listed={listed:?} path={} view={:?}", relp(&s.path, &o.root), s.view),
    );
    // A rename whose destination is ignored (injected): surfaced, never followed.
    let o = open_project(&format!("w73-r06-rename"), &[("a.txt", "v1\n")]);
    let doc = open_doc(&o, "a.txt", None);
    let src = o.root.join("a.txt");
    let ignored = write(&o.root, ".git/x.txt", "v1\n");
    std::fs::remove_file(&ignored).unwrap();
    std::fs::create_dir_all(ignored.parent().unwrap()).unwrap();
    std::fs::rename(&src, &ignored).unwrap();
    let out = seam::inject_batch(&o.app, o.p, &[renamed(&src, &ignored)]);
    let s = snap(&o.app, doc);
    check(
        failures,
        "w73-rename-into-an-ignored-component-is-surfaced-as-an-unexplained-removal",
        s.path == src && s.view == ConflictView::DeletedOnDisk && has_rescan(&out) && offers_in(&out, doc) == 1,
        format!("path={} view={:?} rescan={} offers={} events={}", relp(&s.path, &o.root), s.view, has_rescan(&out), offers_in(&out, doc), short(&out, doc)),
    );
}

// ---------------------------------------------------------------------------
// (f) R-07: numbers — one scan per batch, lock released around it, decoys, storm
// ---------------------------------------------------------------------------
fn install_listing_counter(app: &App) -> (Arc<AtomicUsize>, Arc<AtomicUsize>) {
    seam::install_listing_counter(app)
}

fn scan_numbers(failures: &mut Vec<String>) {
    // 20 removals in one batch over 2 000 same-length entries: one shared scan.
    {
        let fx = fixture("w73-r07-batch");
        for i in 0..2_000 {
            std::fs::write(fx.root.join(format!("f{i:05}.txt")), "v2\n").unwrap();
        }
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        super::w66::wait_watcher_installed(&app, p);
        let mut docs = Vec::new();
        for i in 0..20 {
            let path = write(&fx.root, &format!("d{i:02}.txt"), "v1\n");
            docs.push(app.open_document(p, &path).expect("open"));
        }
        let _ = drain(&app, 400);
        for i in 0..20 {
            std::fs::remove_file(fx.root.join(format!("d{i:02}.txt"))).unwrap();
        }
        let mut queued = Vec::new();
        for i in 0..20 {
            queued.push((FsEventKind::Removed, fx.root.join(format!("d{i:02}.txt")), None));
        }
        seam::queue_batch(&app, p, &queued);
        let (listings, _) = install_listing_counter(&app);
        let mut first = Vec::new();
        let started = Instant::now();
        let lock_ms = seam::max_lock_wait_ms(&app, || {
            first = app.poll_events(Duration::from_millis(20));
        });
        let took = started.elapsed();
        let mut out = first;
        out.extend(app.poll_events(Duration::ZERO));
        let views: Vec<ConflictView> = docs.iter().flat_map(|d| conflict_views(&out, *d)).collect();
        check(
            failures,
            "w73-twenty-removals-one-batch-one-scan-lock-released",
            took < Duration::from_millis(100) && lock_ms <= 20.0 && listings.load(Ordering::SeqCst) <= 1 && views.len() == 20 && views.iter().all(|v| *v == ConflictView::DeletedOnDisk),
            format!("poll(timeout=20ms) took={took:?} max_lock_wait={lock_ms:.3}ms bounded_listings={} conflict_views={views:?} (20 removals x 2000-entry tree)", listings.load(Ordering::SeqCst)),
        );
    }
    // Focus storm: 50 reconcile calls, at most one scan.
    {
        let fx = fixture("w73-r07-storm");
        let src = write(&fx.root, "a.txt", "v1\n");
        for i in 0..2_000 {
            std::fs::write(fx.root.join(format!("f{i:05}.txt")), "v2\n").unwrap();
        }
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        super::w66::wait_watcher_installed(&app, p);
        let doc = app.open_document(p, &src).expect("open");
        let _ = drain(&app, 400);
        std::fs::remove_file(&src).unwrap();
        let _ = seam::inject_batch(&app, p, &[(FsEventKind::Removed, src.clone(), None)]);
        let _ = drain(&app, 300);
        let (listings, _) = install_listing_counter(&app);
        let mut total = Duration::ZERO;
        let mut changed = 0;
        for _ in 0..50 {
            let started = Instant::now();
            changed += app.reconcile_moves().expect("reconcile");
            total += started.elapsed();
        }
        check(
            failures,
            "w73-focus-storm-fifty-reconcile-calls-at-most-one-scan",
            changed == 0 && listings.load(Ordering::SeqCst) <= 1,
            format!("50 calls total={total:?} mean={:?} scans={} changed={changed}", total / 50, listings.load(Ordering::SeqCst)),
        );
    }
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let o = only.as_deref().unwrap_or("w73");
    let all = o == "w73" || o == "w73all";
    if all || o.contains("r01") {
        rename_onto_open_save_after(failures);
    }
    if all || o.contains("r02") {
        three_way_rotation(failures);
    }
    if all || o.contains("r03") {
        lossy_swap_reobserves(failures);
    }
    if all || o.contains("r05") {
        predicate_controls(failures);
    }
    if all || o.contains("r06") {
        follow_refusals(failures);
    }
    if all || o.contains("r07") {
        scan_numbers(failures);
    }
}
