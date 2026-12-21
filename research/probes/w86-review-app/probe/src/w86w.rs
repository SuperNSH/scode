#![allow(dead_code)]
//! W86 (w) — the shape of `crates/scode-app/tests/w46_fix_app.rs::
//! attack_ext_delete_clean_doc_in_renamed_folder_marks_deleted_on_disk` (api rename, external
//! rename, two folder renames, delete, KeepMine, recreate, external rename of the recreated
//! file), driven step by step with every watcher emission the app receives recorded: the
//! workspace test timed out at its "ext rename recreated" step in this audit's first guard run.
//! Compiles on the pre-W85 base too (no detached-document API).
use super::*;
use scode_workspace::FsEventKind;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn relp(p: &Path, root: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

fn text_of(e: &AppEvent) -> String {
    let full = format!("{e:?}");
    full.chars().take(150).collect()
}

fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

/// One turn of the poll loop with the watcher tapped: every emission is taken from the app's
/// watcher, recorded and queued back, so the app's `poll_events` never takes one unrecorded.
fn tap() -> bool {
    static TAP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TAP.get_or_init(|| std::env::var("W86W_TAP").is_ok_and(|v| v != "0"))
}

fn turn(app: &App, p: ProjectHandle, root: &Path, log: &mut Vec<String>, on_event: &mut dyn FnMut(&AppEvent)) {
    while tap() && let Some(taken) = seam86::watcher_take(app, p) {
        match taken {
            Ok(events) => {
                log.push(format!(
                    "watcher -> [{}]",
                    events
                        .iter()
                        .map(|e| {
                            format!(
                                "{:?}:{}{}",
                                e.kind,
                                relp(&e.path, root),
                                e.old_path
                                    .as_ref()
                                    .map(|o| format!(" <- {}", relp(o, root)))
                                    .unwrap_or_default()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                seam86::watcher_give(app, p, events);
            }
            Err(other) => log.push(format!("watcher -> {other}")),
        }
    }
    for ev in app.poll_events(Duration::from_millis(20)) {
        log.push(format!("app -> {}", text_of(&ev)));
        on_event(&ev);
    }
}

fn settle(app: &App, p: ProjectHandle, root: &Path, log: &mut Vec<String>, done: &mut dyn FnMut() -> bool, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        turn(app, p, root, log, &mut |_| {});
        if done() {
            return true;
        }
    }
    false
}

struct Run {
    pause_ms: u64,
    followed: bool,
    log: Vec<String>,
    final_state: String,
    tail: usize,
}

fn one(run: usize, pause_ms: u64) -> Run {
    let started = Instant::now();
    let fx = fixture(&format!("w86w-{run}-{pause_ms}"));
    let a_path = write(&fx.root, "a.txt", "alpha\n");
    let c_path = write(&fx.root, "sub/c.txt", "charlie\n");
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let _a = app.open_document(p, &a_path).expect("open a");
    let doc = app.open_document(p, &c_path).expect("open c");
    let mut log = Vec::new();
    for _ in 0..25 {
        turn(&app, p, &fx.root, &mut log, &mut |_| {});
    }
    let capi1 = fx.root.join("sub/capi1.txt");
    app.rename_file(p, &c_path, &capi1).expect("api rename c");
    std::fs::rename(&capi1, fx.root.join("sub/capi13.txt")).expect("ext rename c");
    let doc_path = fx.root.join("sub/capi13.txt");
    {
        let deadline = Instant::now() + Duration::from_secs(30);
        while app.document(doc).is_ok_and(|i| i.path != doc_path) {
            let mut follows = 0usize;
            turn(&app, p, &fx.root, &mut log, &mut |ev| {
                if let AppEvent::MoveCandidates { doc: d, candidates } = ev
                    && *d == doc
                    && candidates.iter().any(|c| c.path == doc_path)
                {
                    app.follow_move(doc, &doc_path).expect("follow the offered move");
                    follows += 1;
                }
            });
            for _ in 0..follows {
                log.push("test -> follow_move".to_string());
            }
            assert!(Instant::now() < deadline, "api+external rename chain never arrived");
        }
    }
    std::fs::rename(fx.root.join("sub"), fx.root.join("folder6")).expect("folder rename 1");
    let folder6 = fx.root.join("folder6/capi13.txt");
    assert!(settle(&app, p, &fx.root, &mut log, &mut || app.document(doc).is_ok_and(|i| i.path == folder6), 30_000), "folder rename 1");
    std::fs::rename(fx.root.join("folder6"), fx.root.join("folder7")).expect("folder rename 2");
    let folder7 = fx.root.join("folder7/capi13.txt");
    assert!(settle(&app, p, &fx.root, &mut log, &mut || app.document(doc).is_ok_and(|i| i.path == folder7), 30_000), "folder rename 2");
    std::fs::remove_file(&folder7).expect("ext delete episode 1");
    assert!(settle(&app, p, &fx.root, &mut log, &mut || app.document(doc).is_ok_and(|i| i.conflict == ConflictView::DeletedOnDisk), 30_000), "episode 1 delete");
    app.resolve_conflict(doc, ConflictResolution::KeepMine).expect("keep mine episode 1");
    std::fs::write(&folder7, "recreated\n").expect("ext recreate episode 1");
    assert!(
        settle(
            &app,
            p,
            &fx.root,
            &mut log,
            &mut || {
                app.document_text(doc).is_ok_and(|t| t == "recreated\n") && app.document(doc).is_ok_and(|i| i.conflict == ConflictView::Clean)
            },
            30_000
        ),
        "recreate observed"
    );
    if pause_ms > 0 {
        let pause_deadline = Instant::now() + Duration::from_millis(pause_ms);
        while Instant::now() < pause_deadline {
            turn(&app, p, &fx.root, &mut log, &mut |_| {});
        }
    }
    let renamed = fx.root.join("folder7/capi1312.txt");
    let before_rename = app.document(doc).map(|i| (relp(&i.path, &fx.root), i.conflict, i.dirty));
    log.push(format!(
        "test -> state before the last rename: doc={before_rename:?} table={:?} since_open_ms={}",
        app.documents(p).iter().map(|d| (d.handle.as_u64(), relp(&d.path, &fx.root))).collect::<Vec<_>>(),
        started.elapsed().as_millis()
    ));
    std::fs::rename(&folder7, &renamed).expect("ext rename recreated");
    let tail = log.len();
    log.push("test -> rename recreated -> capi1312.txt".to_string());
    let followed = settle(&app, p, &fx.root, &mut log, &mut || app.document(doc).is_ok_and(|i| i.path == renamed), 5_000);
    let info = app.document(doc).expect("info");
    let final_state = format!(
        "path={} conflict={:?} text={:?} dirty={} prompt={:?} offers_after_rename={}",
        relp(&info.path, &fx.root),
        info.conflict,
        app.document_text(doc).unwrap_or_default(),
        info.dirty,
        seam::move_prompt(&app, doc).unwrap_or_default(),
        log[tail..].iter().filter(|l| l.contains("MoveCandidates")).count()
    );
    let _ = app.close_project(p, DirtyPolicy::Discard);
    let _ = std::fs::remove_dir_all(&fx.base);
    Run {
        pause_ms,
        followed,
        log,
        final_state,
        tail,
    }
}

// ---------------------------------------------------------------------------
// real-watcher shapes, repeated: what the app's own watcher delivers and where each
// document lands against the kernel's truth
// ---------------------------------------------------------------------------

struct Shape {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    truth: &'static [(&'static str, &'static str)],
    ops: fn(&Path),
}

fn shape_a(root: &Path) {
    mv(root, "sub", "T");
    mv(root, "other", "sub");
    mv(root, "T", "other");
    mv(root, "other/g.txt", "h.txt");
}

fn shape_b(root: &Path) {
    mv(root, "sub/f.txt", "sub/t.txt");
    mv(root, "sub/g.txt", "sub/f.txt");
    mv(root, "sub/t.txt", "sub/g.txt");
    shape_a(root);
}

fn shape_c(root: &Path) {
    mv(root, "f.txt", "sub/h.txt");
    mv(root, "sub", "lib");
    mv(root, "lib/h.txt", "x");
}

fn shape_d(root: &Path) {
    mv(root, "sub/f.txt", "sub/t.txt");
    mv(root, "sub/g.txt", "sub/f.txt");
    mv(root, "sub/t.txt", "sub/g.txt");
    mv(root, "sub", "T");
    mv(root, "other", "sub");
    mv(root, "T", "other");
}

fn shape_e(root: &Path) {
    mv(root, "a.txt", "t.txt");
    mv(root, "b.txt", "a.txt");
    mv(root, "t.txt", "b.txt");
}

fn shape_f(root: &Path) {
    mv(root, "sub", "T");
    mv(root, "other", "sub");
    mv(root, "T", "other");
}

fn shape_g(root: &Path) {
    mv(root, "f.txt", "sub/h.txt");
    mv(root, "sub", "other/inner");
    mv(root, "other", "sub2");
}

fn mv(root: &Path, from: &str, to: &str) {
    let target = root.join(to);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::rename(root.join(from), &target).unwrap();
}

const SWAP_FILES: [(&str, &str); 4] = [("sub/f.txt", "F1\n"), ("sub/g.txt", "G1\n"), ("other/f.txt", "F2\n"), ("other/g.txt", "G2\n")];

fn watch_log_path() -> PathBuf {
    static PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let path = super::tmp_base().join(format!("w86w-watch-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);
        unsafe { std::env::set_var("W86_WATCH_LOG", &path) };
        path
    })
    .clone()
}

fn one_shape(shape: &Shape, run: usize) -> (bool, usize, usize, Vec<String>, String) {
    let fx = super::fixture(&format!("w86w-shape-{}-{run}", shape.name));
    for (rel, text) in shape.files {
        write(&fx.root, rel, text);
    }
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    super::w66::wait_watcher_installed(&app, p);
    let mut docs = Vec::new();
    for (rel, text) in shape.files {
        let doc = app.open_document(p, &fx.root.join(rel)).expect("open doc");
        docs.push((*rel, text, doc));
    }
    let _ = settle(&app, p, &fx.root, &mut Vec::new(), &mut || false, 300);
    let log = watch_log_path();
    let before = std::fs::metadata(&log).map(|m| m.len()).unwrap_or(0);
    (shape.ops)(&fx.root);
    let deadline = Instant::now() + Duration::from_millis(2000);
    let mut events = Vec::new();
    while Instant::now() < deadline {
        events.extend(app.poll_events(Duration::from_millis(20)));
    }
    let batches: Vec<String> = std::fs::read(&log)
        .unwrap_or_default()
        [before as usize..]
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| String::from_utf8_lossy(l).replace(&format!("{}/", fx.root.display()), ""))
        .filter(|l| l != "[]")
        .collect();
    let mut wrong = Vec::new();
    for (rel, text, doc) in &docs {
        let truth = shape.truth.iter().find(|(r, _)| r == rel).map(|(_, t)| *t).unwrap_or("");
        let info = app.document(*doc).expect("info");
        let disk = std::fs::read_to_string(&info.path).unwrap_or_default();
        if relp(&info.path, &fx.root) != truth || info.conflict != ConflictView::Clean || !disk.is_empty() && disk != **text {
            wrong.push(format!("{rel} => {} {:?} disk={disk:?}", relp(&info.path, &fx.root), info.conflict));
        }
    }
    let offers = events.iter().filter(|e| matches!(e, AppEvent::MoveCandidates { .. })).count();
    let conflicts = events.iter().filter(|e| matches!(e, AppEvent::Conflict { .. })).count();
    let landing = docs
        .iter()
        .map(|(rel, _, doc)| {
            let info = app.document(*doc).expect("info");
            format!("{rel} => {} {:?}", relp(&info.path, &fx.root), info.conflict)
        })
        .collect::<Vec<_>>()
        .join("; ");
    let _ = app.close_project(p, DirtyPolicy::Discard);
    let _ = std::fs::remove_dir_all(&fx.base);
    (wrong.is_empty(), offers, conflicts, batches, landing)
}

fn shapes(failures: &mut Vec<String>) {
    let runs = std::env::var("W86W_SHAPE_RUNS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(5);
    let all = [
        Shape { name: "folder-swap-then-a-file-moved-out", files: &SWAP_FILES, truth: &[("sub/f.txt", "other/f.txt"), ("sub/g.txt", "h.txt"), ("other/f.txt", "sub/f.txt"), ("other/g.txt", "sub/g.txt")], ops: shape_a },
        Shape { name: "inner-file-swap-folder-swap-then-a-file-moved-out", files: &SWAP_FILES, truth: &[("sub/f.txt", "h.txt"), ("sub/g.txt", "other/f.txt"), ("other/f.txt", "sub/f.txt"), ("other/g.txt", "sub/g.txt")], ops: shape_b },
        Shape { name: "file-into-a-folder-folder-renamed-then-the-file-itself", files: &[("f.txt", "F\n"), ("sub/g.txt", "G\n"), ("other/k.txt", "K\n")], truth: &[("f.txt", "x"), ("sub/g.txt", "lib/g.txt"), ("other/k.txt", "other/k.txt")], ops: shape_c },
        Shape { name: "inner-file-swap-then-a-folder-swap", files: &SWAP_FILES, truth: &[("sub/f.txt", "other/g.txt"), ("sub/g.txt", "other/f.txt"), ("other/f.txt", "sub/f.txt"), ("other/g.txt", "sub/g.txt")], ops: shape_d },
        Shape { name: "file-swap", files: &[("a.txt", "A\n"), ("b.txt", "B\n")], truth: &[("a.txt", "b.txt"), ("b.txt", "a.txt")], ops: shape_e },
        Shape { name: "folder-swap", files: &SWAP_FILES, truth: &[("sub/f.txt", "other/f.txt"), ("sub/g.txt", "other/g.txt"), ("other/f.txt", "sub/f.txt"), ("other/g.txt", "sub/g.txt")], ops: shape_f },
        Shape { name: "file-carried-three-times", files: &[("f.txt", "F\n"), ("sub/g.txt", "G\n"), ("other/k.txt", "K\n")], truth: &[("f.txt", "sub2/inner/h.txt"), ("sub/g.txt", "sub2/inner/g.txt"), ("other/k.txt", "sub2/k.txt")], ops: shape_g },
    ];
    for shape in &all {
        let mut landed = 0usize;
        let mut deliveries: BTreeMap<String, usize> = BTreeMap::new();
        let mut landings: BTreeMap<String, usize> = BTreeMap::new();
        let mut offers = 0usize;
        let mut conflicts = 0usize;
        for run in 0..runs {
            let (ok, o, c, batches, landing) = one_shape(shape, run);
            landed += usize::from(ok);
            *deliveries.entry(batches.join(" ")).or_default() += 1;
            *landings.entry(landing).or_default() += 1;
            offers += o;
            conflicts += c;
        }
        let deliveries: Vec<String> = deliveries.iter().map(|(d, n)| format!("{n}x {d}")).collect();
        let landings: Vec<String> = landings.iter().map(|(l, n)| format!("{n}x {l}")).collect();
        info(
            &format!("w86w-real-watcher-deliveries-{}", shape.name),
            format!("runs={runs} app_watcher_deliveries={deliveries:?}",),
        );
        check(
            failures,
            &format!("w86w-with-the-real-watcher-each-document-lands-on-its-own-file-{}", shape.name),
            landed == runs && offers == 0 && conflicts == 0,
            format!("runs={runs} on_own_file={landed} offers={offers} conflicts={conflicts} landings={landings:?}",),
        );
    }
}

// ---------------------------------------------------------------------------
// two shapes of this audit's seeded search (w86b cases 27 and 89), injected through the seam:
// a swap whose second half selects nothing stays pending and later captures a document that a
// rename evaluated after it carried under its source
// ---------------------------------------------------------------------------

type Ev = (FsEventKind, PathBuf, Option<PathBuf>);

fn seam_shape(label: &str, files: &[(&str, &str)], open: &[&str], ops: fn(&Path), events: fn(&Path) -> Vec<Ev>, truth: &[(&str, &str)]) -> (Vec<String>, usize) {
    let fx = super::fixture(&format!("w86w-seam-{label}"));
    for (rel, text) in files {
        write(&fx.root, rel, text);
    }
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    super::w66::wait_watcher_installed(&app, p);
    seam86::take_watcher(&app, p);
    let mut docs = Vec::new();
    for rel in open {
        docs.push((*rel, app.open_document(p, &fx.root.join(rel)).expect("open doc")));
    }
    let _ = settle(&app, p, &fx.root, &mut Vec::new(), &mut || false, 250);
    ops(&fx.root);
    let events: Vec<scode_workspace::FsEvent> = events(&fx.root)
        .into_iter()
        .map(|(kind, path, old_path)| scode_workspace::FsEvent { kind, path, old_path, cookie: None })
        .collect();
    let out = seam::inject_batch(&app, p, &events.iter().map(|e| (e.kind, e.path.clone(), e.old_path.clone())).collect::<Vec<_>>().as_slice());
    let mut wrong = Vec::new();
    for (rel, doc) in &docs {
        let want = truth.iter().find(|(r, _)| r == rel).map(|(_, t)| *t).unwrap_or("");
        let text = files.iter().find(|(r, _)| r == rel).map(|(_, t)| *t).unwrap_or("");
        let info = app.document(*doc).expect("info");
        let disk = std::fs::read_to_string(&info.path).unwrap_or_default();
        if relp(&info.path, &fx.root) != want || info.conflict != ConflictView::Clean || disk != text {
            wrong.push(format!("{rel} => {} {:?} disk={disk:?}", relp(&info.path, &fx.root), info.conflict));
        }
    }
    let offers = out.iter().filter(|e| matches!(e, AppEvent::MoveCandidates { .. })).count();
    let _ = app.close_project(p, DirtyPolicy::Discard);
    let _ = std::fs::remove_dir_all(&fx.base);
    (wrong, offers)
}

fn swap_sub_inner_other(root: &Path) {
    mv(root, "sub/inner", "T");
    mv(root, "other", "sub/inner");
    mv(root, "T", "other");
}

fn events_27(root: &Path) -> Vec<Ev> {
    vec![
        (FsEventKind::Renamed, root.join("other"), Some(root.join("sub/inner"))),
        (FsEventKind::Renamed, root.join("sub/inner"), Some(root.join("other"))),
        (FsEventKind::Renamed, root.join("other/n.txt"), Some(root.join("b.txt"))),
    ]
}

fn ops_27(root: &Path) {
    swap_sub_inner_other(root);
    mv(root, "b.txt", "other/n.txt");
}

fn events_89(root: &Path) -> Vec<Ev> {
    vec![
        (FsEventKind::Renamed, root.join("other"), Some(root.join("sub/inner"))),
        (FsEventKind::Renamed, root.join("sub/inner"), Some(root.join("other"))),
        (FsEventKind::Renamed, root.join("sub/f.txt"), Some(root.join("d.txt"))),
        (FsEventKind::Renamed, root.join("sub/inner/k.txt"), Some(root.join("sub/f.txt"))),
        (FsEventKind::Renamed, root.join("other/m.txt"), Some(root.join("sub/inner/k.txt"))),
    ]
}

fn ops_89(root: &Path) {
    swap_sub_inner_other(root);
    mv(root, "d.txt", "other/m.txt");
    mv(root, "sub/f.txt", "t.txt");
    mv(root, "other/m.txt", "sub/f.txt");
    mv(root, "sub/inner/k.txt", "other/m.txt");
    mv(root, "t.txt", "sub/inner/k.txt");
}

fn seam_shapes(failures: &mut Vec<String>) {
    let files27: [(&str, &str); 4] = [("a.txt", "A\n"), ("b.txt", "B\n"), ("sub/inner/h.txt", "H\n"), ("other/k.txt", "K\n")];
    let (wrong, offers) = seam_shape(
        "swap-then-a-file-moved-into-the-swapped-folder",
        &files27,
        &["a.txt", "b.txt", "sub/inner/h.txt"],
        ops_27,
        events_27,
        &[("a.txt", "a.txt"), ("b.txt", "other/n.txt"), ("sub/inner/h.txt", "other/h.txt"), ("other/k.txt", "sub/inner/k.txt")],
    );
    check(
        failures,
        "w86w-a-folder-swap-whose-second-half-selects-nothing-then-a-file-moved-into-the-swapped-folder-lands-the-file-on-its-own-path",
        wrong.is_empty() && offers == 0,
        format!("open=[a.txt, b.txt, sub/inner/h.txt] events=[Renamed:other <- sub/inner, Renamed:sub/inner <- other, Renamed:other/n.txt <- b.txt] wrong={wrong:?} offers={offers}"),
    );
    let files89: [(&str, &str); 6] = [
        ("a.txt", "A\n"),
        ("b.txt", "B\n"),
        ("sub/f.txt", "F\n"),
        ("sub/inner/h.txt", "H\n"),
        ("other/k.txt", "K\n"),
        ("d.txt", "D\n"),
    ];
    let (wrong, offers) = seam_shape(
        "swap-then-a-file-moved-and-a-rotation-through-the-swapped-folder",
        &files89,
        &["a.txt", "b.txt", "sub/f.txt", "other/k.txt"],
        ops_89,
        events_89,
        &[
            ("a.txt", "a.txt"),
            ("b.txt", "b.txt"),
            ("sub/f.txt", "sub/inner/k.txt"),
            ("sub/inner/h.txt", "other/h.txt"),
            ("other/k.txt", "other/m.txt"),
            ("d.txt", "sub/f.txt"),
        ],
    );
    check(
        failures,
        "w86w-a-folder-swap-whose-second-half-selects-nothing-then-a-rotation-through-the-swapped-folder-lands-each-document-on-its-own-file",
        wrong.is_empty() && offers == 0,
        format!(
            "open=[a.txt, b.txt, sub/f.txt, other/k.txt] events=[Renamed:other <- sub/inner, Renamed:sub/inner <- other, Renamed:sub/f.txt <- d.txt, Renamed:sub/inner/k.txt <- sub/f.txt, Renamed:other/m.txt <- sub/inner/k.txt] wrong={wrong:?} offers={offers}"
        ),
    );
}

pub fn run_all(failures: &mut Vec<String>) {
    let _ = watch_log_path();
    let seam_shapes_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| seam_shapes(failures)));
    if seam_shapes_result.is_err() {
        check(failures, "w86w-seam-shapes-probe-panicked", false, "the probe panicked (see the log)".to_string());
    }
    if std::env::var("W86W_NO_SHAPES").is_err() {
        shapes(failures);
    }
    let runs = std::env::var("W86W_RUNS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(16);
    for pause_ms in [0u64, 150] {
        let mut followed = 0usize;
        let mut first_failure: Option<Run> = None;
        for run in 0..runs {
            let r = one(run, pause_ms);
            if r.followed {
                followed += 1;
            } else if first_failure.is_none() {
                first_failure = Some(r);
            }
        }
        if let Some(r) = first_failure.as_ref() {
            info(
                &format!("w86w-first-failure-pause{pause_ms}ms-log"),
                format!(
                    "final={} | since the rename: {} | whole log: {}",
                    r.final_state,
                    r.log[r.tail..].join(" ; "),
                    r.log.join(" ; ")
                ),
            );
        }
        check(
            failures,
            &format!("w86w-the-w46-shape-a-recreated-file-renamed-away-right-after-the-heal-is-followed-pause{pause_ms}ms"),
            followed == runs,
            format!("runs={runs} followed={followed}{}", first_failure.as_ref().map(|r| format!(" first_failure={}", r.final_state)).unwrap_or_default()),
        );
    }
}
