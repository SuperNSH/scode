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
    deleted: bool,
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
        deleted: fs.deleted,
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

fn offers_full(out: &[AppEvent], root: &Path) -> Vec<String> {
    out.iter()
        .filter_map(|ev| match ev {
            AppEvent::MoveCandidates { candidates, .. } => Some(format!("[{}]", candidates.iter().map(|c| relp(&c.path, root)).collect::<Vec<_>>().join(", "))),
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

fn keystroke_window(failures: &mut Vec<String>, removal: bool) {
    let label = if removal { "w77a-shared-keystroke-removal" } else { "w77a-shared-keystroke" };
    let o = open_project(label, false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
    let (pa, pb) = (o.root.join("a.txt"), o.root.join("b.txt"));
    let _b = open_doc(&o, "b.txt", None);
    let (fake, source, sink) = shared_pair(7700 + u32::from(removal), "OLD\n");
    let a = o.app.open_document_shared(o.p, &pa, &OpenOpts::default(), source, sink).expect("open shared");
    if removal {
        std::fs::remove_file(&pa).unwrap();
    } else {
        std::fs::write(&pa, "EXT\n").unwrap();
    }
    {
        let fake = fake.clone();
        on(&o, &pb, move |_app| {
            let at = u32::try_from(fake.text().encode_utf16().count()).unwrap();
            fake.insert_utf16(at, "X").expect("editor keystroke inside the window");
        });
    }
    let touch = if removal { removed(&pa) } else { modified(&pa) };
    queue(&o.app, o.p, &[touch, modified(&pb)]);
    let out = o.app.poll_events(Duration::from_millis(20));
    let fs = raw_file_state(&o.app, a);
    let info = o.app.document(a).expect("info");
    let save = o.app.save_document(a).map(|r| r.path).map_err(|e| e.code);
    let after_save = raw_file_state(&o.app, a);
    let echo = drain(&o.app, 900);
    let s = snap(&o.app, a);
    let want_view = if removal { ConflictView::DeletedOnDisk } else { ConflictView::ChangedOnDisk };
    check(
        failures,
        &format!("w77a-a-shared-editor-keystroke-inside-the-window-{}-records-a-dirty-buffer-so-the-event-and-the-file-state-agree-and-the-save-needs-keepmine", if removal { "then-a-removal" } else { "before-an-external-write" }),
        o.hook.fired() == 1
            && o.hook.skipped() == 0
            && s.text == "OLD\nX"
            && s.dirty
            && fs.mirror_rev == 1
            && fs.saved_rev == 0
            && fs.dirty
            && fs.conflict
            && !fs.consented
            && fs.deleted == removal
            && info.conflict == want_view
            && views_in(&out, a) == vec![want_view]
            && save == Err(ErrorCode::Conflict)
            && after_save.conflict
            && reloads_in(&out, a) + reloads_in(&echo, a) == 0
            && s.view == want_view
            && (if removal { !pa.exists() } else { disk_text(&pa) == "EXT\n" }),
        format!(
            "{} after_poll text={:?} dirty={} view={:?} file_state=(mirror={} saved={} dirty={} conflict={} consented={} deleted={}) | save_without_keepmine={save:?} conflict_after_save={} | after_echo view={:?} reloads={} disk={:?} events={} | {}",
            window_detail(&o.hook),
            s.text,
            s.dirty,
            info.conflict,
            fs.mirror_rev,
            fs.saved_rev,
            fs.dirty,
            fs.conflict,
            fs.consented,
            fs.deleted,
            after_save.conflict,
            s.view,
            reloads_in(&out, a) + reloads_in(&echo, a),
            if removal { None } else { Some(disk_text(&pa)) },
            short(&out, a),
            short(&echo, a)
        ),
    );
    if !removal {
        o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep");
        let saved = o.app.save_document(a).expect("consented save");
        check(
            failures,
            "w77a-after-keepmine-the-consented-save-writes-the-keystroke-over-the-external-bytes",
            saved.path == pa && disk_text(&pa) == "OLD\nX" && snap(&o.app, a).view == ConflictView::Clean,
            format!("disk={:?} view={:?}", disk_text(&pa), snap(&o.app, a).view),
        );
    } else {
        o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep");
        let saved = o.app.save_document(a).expect("consented save");
        check(
            failures,
            "w77a-after-keepmine-the-consented-save-recreates-the-removed-file-with-the-keystroke",
            saved.path == pa && disk_text(&pa) == "OLD\nX",
            format!("disk={:?}", disk_text(&pa)),
        );
    }
}

fn shared_keystroke(failures: &mut Vec<String>) {
    keystroke_window(failures, false);
    keystroke_window(failures, true);
}

fn docless_renames(failures: &mut Vec<String>) {
    {
        let o = open_project("w77b-docless-batch", false, &[("u.txt", "U\n"), ("d/v.txt", "V\n"), ("d/w.txt", "W\n"), ("k.txt", "K\n")]);
        let _doc = open_doc(&o, "u.txt", None);
        let (v, z, k, l, d, e) = (o.root.join("d/v.txt"), o.root.join("d/z.txt"), o.root.join("k.txt"), o.root.join("l.txt"), o.root.join("d"), o.root.join("e"));
        std::fs::rename(&v, &z).unwrap();
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(&k, &l).unwrap();
        std::fs::rename(&l, &k).unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&v, &z), renamed(&d, &e), renamed(&k, &l), renamed(&l, &k)]);
        let ok = announced(&out, &z) == 1 && announced(&out, &e) == 1 && announced(&out, &l) == 1 && announced(&out, &k) == 1 && announced(&out, &v) == 0 && announced(&out, &d) == 0;
        check(
            failures,
            "w77b-every-doc-less-rename-of-one-batch-announces-its-destination-once-files-a-folder-and-a-rename-back",
            ok,
            format!("z={} e={} l={} k={} v={} d={} events=[{}]", announced(&out, &z), announced(&out, &e), announced(&out, &l), announced(&out, &k), announced(&out, &v), announced(&out, &d), out.iter().map(|e| format!("{e:?}")).collect::<Vec<_>>().join(" | ")),
        );
    }
    {
        let o = open_project("w77b-docless-real", false, &[("u.txt", "U\n"), ("d/v.txt", "V\n")]);
        let _doc = open_doc(&o, "u.txt", None);
        let (d, e, v, z) = (o.root.join("d"), o.root.join("e"), o.root.join("d/v.txt"), o.root.join("d/z.txt"));
        std::fs::rename(&v, &z).unwrap();
        std::fs::rename(&d, &e).unwrap();
        let out = drain(&o.app, 2000);
        let final_path = e.join("z.txt");
        check(
            failures,
            "w77b-a-real-watcher-rename-of-an-unopened-file-and-folder-announces-both-destinations",
            final_path.exists() && announced(&out, &z) >= 1 && announced(&out, &e) >= 1,
            format!("z={} e={} exists={} events=[{}]", announced(&out, &z), announced(&out, &e), final_path.exists(), out.iter().map(|e| format!("{e:?}")).collect::<Vec<_>>().join(" | ")),
        );
    }
}

fn between_chunks_fixture(prefix: &str) -> (Proj, DocHandle, DocHandle, PathBuf, PathBuf, PathBuf) {
    let o = open_project(&format!("w77c-between-chunks-{prefix}"), false, &[("d/f.txt", "F\n"), ("g.txt", "G\n")]);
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
    let mid = snap(&o.app, doc);
    assert_eq!((mid.path.clone(), mid.view), (e.join("f.txt"), ConflictView::Clean), "fixture: chunk 1 carried the document");
    let g_path = o.root.join("g.txt");
    (o, doc, g, e, x, g_path)
}

fn between_chunks(failures: &mut Vec<String>, action: &str) {
    let (o, doc, g, e, x, g_path) = between_chunks_fixture(action);
    let mid_g = snap(&o.app, g);
    let mut surfaced: Vec<AppEvent> = Vec::new();
    let mut changed = 0usize;
    match action {
        "reconcile" => changed = o.app.reconcile_moves().expect("reconcile between chunks"),
        "surface" => surfaced = seam77::surface_missing(&o.app, o.p),
        other => panic!("{other}"),
    }
    let queued = seam77::queued_events_len(&o.app);
    let after_call = snap(&o.app, doc);
    let after_call_g = snap(&o.app, g);
    let (out, polls) = poll_queued(&o.app, o.p);
    let echo = drain(&o.app, 900);
    let s = snap(&o.app, doc);
    let sg = snap(&o.app, g);
    let name = match action {
        "reconcile" => "w77c-a-reconcile-moves-call-between-the-chunks-emits-nothing-and-chunk-2-still-carries-the-chain-document",
        _ => "w77c-surface-missing-docs-between-the-chunks-emits-nothing-and-chunk-2-still-carries-the-chain-document",
    };
    check(
        failures,
        name,
        mid_g.view == ConflictView::Clean
            && changed == 0
            && surfaced.is_empty()
            && queued == 0
            && after_call.path == e.join("f.txt")
            && after_call.view == ConflictView::Clean
            && after_call_g.view == ConflictView::Clean
            && polls == 1
            && s.path == x
            && s.view == ConflictView::Clean
            && s.text == "F\n"
            && offers_in(&out, doc) + offers_in(&echo, doc) == 0
            && !views_in(&out, doc).contains(&ConflictView::DeletedOnDisk)
            && rescans_in(&out) == 1
            && offers_full(&out, &o.root) == vec!["[]".to_string()]
            && sg.view == ConflictView::DeletedOnDisk
            && !g_path.exists(),
        format!(
            "changed={changed} surfaced={} queued_events={queued} | after_call path={} view={:?} g_view={:?} | after_chunk2 path={} view={:?} text={:?} g_view={:?} polls={polls} rescans={} offers={:?} events=[{}][{}]",
            surfaced.len(),
            relp(&after_call.path, &o.root),
            after_call.view,
            after_call_g.view,
            relp(&s.path, &o.root),
            s.view,
            s.text,
            sg.view,
            rescans_in(&out),
            offers_full(&out, &o.root),
            short(&out, doc),
            short(&echo, doc)
        ),
    );
}

fn duplicate_candidates(failures: &mut Vec<String>) {
    {
        let o = open_project("w77d-duplicate-changed-list", false, &[("a.txt", "X\n"), ("b.txt", "B\n")]);
        let a = open_doc(&o, "a.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        let (pa, y, z, w) = (o.root.join("a.txt"), o.root.join("y.txt"), o.root.join("z.txt"), o.root.join("w.txt"));
        std::fs::write(&y, "X\n").unwrap();
        std::fs::write(&z, "X\n").unwrap();
        std::fs::remove_file(&pa).unwrap();
        let first = drain(&o.app, 900);
        std::fs::write(&w, "X\n").unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[removed(&pa), renamed(&pa, &y)]);
        let after = snap(&o.app, a);
        check(
            failures,
            "w77d-a-deleted-document-both-touched-and-reoffered-by-one-batch-offers-each-candidate-once-when-the-list-changes",
            last_candidates(&first, a) == vec!["y.txt".to_string(), "z.txt".to_string()]
                && after.view == ConflictView::DeletedOnDisk
                && after.path == pa
                && offers_full(&out, &o.root) == vec!["[w.txt, y.txt, z.txt]".to_string()],
            format!(
                "first={:?} | after view={:?} path={} move_candidates_events={:?} events=[{}]",
                last_candidates(&first, a),
                after.view,
                relp(&after.path, &o.root),
                offers_full(&out, &o.root),
                short(&out, a)
            ),
        );
    }
    {
        let o = open_project("w77d-duplicate-unchanged-list", false, &[("a.txt", "X\n"), ("b.txt", "B\n")]);
        let a = open_doc(&o, "a.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        let (pa, y) = (o.root.join("a.txt"), o.root.join("y.txt"));
        std::fs::write(&y, "X\n").unwrap();
        std::fs::remove_file(&pa).unwrap();
        let first = drain(&o.app, 900);
        let out = seam::inject_batch(&o.app, o.p, &[removed(&pa), renamed(&pa, &y)]);
        let after = snap(&o.app, a);
        let echo = drain(&o.app, 600);
        check(
            failures,
            "w77d-a-duplicate-removal-and-a-rename-of-the-deleted-path-re-offer-an-unchanged-list-with-no-event",
            last_candidates(&first, a) == vec!["y.txt".to_string()]
                && after.view == ConflictView::DeletedOnDisk
                && after.path == pa
                && offers_full(&out, &o.root).is_empty()
                && offers_in(&echo, a) == 0
                && !offers_full(&out, &o.root).iter().any(|l| l.contains(", ")),
            format!(
                "first={:?} | after view={:?} path={} move_candidates_events={:?} echo_offers={} events=[{}]",
                last_candidates(&first, a),
                after.view,
                relp(&after.path, &o.root),
                offers_full(&out, &o.root),
                offers_in(&echo, a),
                short(&out, a)
            ),
        );
    }
}

fn bare_jetbrains(failures: &mut Vec<String>) {
    let mut bad = Vec::new();
    let mut held = Vec::new();
    for marker in [".jb_old", ".jb_tmp", "___jb_old___", "___jb_tmp___"] {
        let o = open_project(&format!("w77e-bare-{marker}"), false, &[("f.txt", "V1\n"), ("b.txt", "B\n")]);
        let f = o.root.join("f.txt");
        let doc = open_doc(&o, "f.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        let stale = o.root.join(marker).join("f.txt");
        std::fs::create_dir_all(o.root.join(marker)).unwrap();
        std::fs::rename(&f, &stale).unwrap();
        std::fs::write(&f, "V2\n").unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&f, &stale), modified(&f)]);
        let s = snap(&o.app, doc);
        if s.path == f && s.view == ConflictView::Clean && s.text == "V2\n" && reloads_in(&out, doc) == 1 && std::fs::read_to_string(&stale).unwrap() == "V1\n" {
            held.push(marker);
        } else {
            bad.push(format!("{marker}: path={} view={:?} text={:?}", relp(&s.path, &o.root), s.view, s.text));
        }
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }
    check(
        failures,
        "w77e-a-safe-write-through-a-bare-jb_old-jb_tmp-or-underscored-directory-keeps-the-document-on-the-real-file",
        bad.is_empty(),
        format!("held={held:?} bad={bad:?}"),
    );
    let mut followed = Vec::new();
    for marker in [".jb_oldx", "jb_old", "x.jb_old"] {
        let o = open_project(&format!("w77e-near-miss-{marker}"), false, &[("f.txt", "V1\n"), ("b.txt", "B\n")]);
        let f = o.root.join("f.txt");
        let doc = open_doc(&o, "f.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        let moved = o.root.join(marker).join("f.txt");
        std::fs::create_dir_all(o.root.join(marker)).unwrap();
        std::fs::rename(&f, &moved).unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&f, &moved)]);
        let s = snap(&o.app, doc);
        if s.path == moved && s.view == ConflictView::Clean && s.text == "V1\n" {
            followed.push(marker);
        }
        let _ = out;
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }
    check(
        failures,
        "w77e-near-miss-directory-names-follow-their-rename",
        followed.len() == 3,
        format!("followed={followed:?}"),
    );
}

fn emacs_backups(failures: &mut Vec<String>) {
    let shapes = ["!root!proj!f.txt~", "!root!proj!f.txt.~1~", "!root!proj!sub!f.txt~", "!f.txt~"];
    let mut offered_bad = Vec::new();
    let mut details = Vec::new();
    for (index, shape) in shapes.iter().enumerate() {
        let o = open_project(&format!("w77f-emacs-{index}"), false, &[("f.txt", "v1\n"), ("b.txt", "B\n")]);
        let f = o.root.join("f.txt");
        let doc = open_doc(&o, "f.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        let emacs = write(&o.root, &format!(".cache/backups/{shape}"), "v1\n");
        let moved = write(&o.root, "moved.txt", "v1\n");
        std::fs::remove_file(&f).unwrap();
        let out = drain(&o.app, 900);
        let s = snap(&o.app, doc);
        let candidates = last_candidates(&out, doc);
        let follow = o.app.follow_move(doc, &emacs).map_err(|e| e.code);
        let s2 = snap(&o.app, doc);
        details.push(format!("{shape}: view={:?} candidates={candidates:?} follow={follow:?} after_path={}", s.view, relp(&s2.path, &o.root)));
        if candidates.iter().any(|c| c.contains(shape)) || follow != Err(ErrorCode::Parse) || s2.path != f || candidates != vec!["moved.txt".to_string()] {
            offered_bad.push(shape.to_string());
        }
        let _ = moved;
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }
    check(
        failures,
        "w77f-emacs-backup-directory-shapes-are-never-move-candidates-and-follow-refuses-them",
        offered_bad.is_empty(),
        format!("bad={offered_bad:?} {}", details.join(" | ")),
    );
}

fn keep_mine_reobserved(failures: &mut Vec<String>) {
    for shape in ["duplicate-removed", "modified-at-the-deleted-path", "folder-rename"] {
        let files: Vec<(&str, &str)> = if shape == "folder-rename" { vec![("sub/a.txt", "OLD\n"), ("b.txt", "B\n")] } else { vec![("a.txt", "OLD\n"), ("b.txt", "B\n")] };
        let o = open_project(&format!("w77g-keepmine-{shape}"), false, &files);
        let rel_a = if shape == "folder-rename" { "sub/a.txt" } else { "a.txt" };
        let pa = o.root.join(rel_a);
        let a = open_doc(&o, rel_a, Some("USER\n"));
        let _b = open_doc(&o, "b.txt", None);
        std::fs::remove_file(&pa).unwrap();
        let _first = drain(&o.app, 900);
        let deleted = snap(&o.app, a);
        o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep mine");
        let kept = snap(&o.app, a);
        let expected_path = if shape == "folder-rename" {
            let (sub, sub2) = (o.root.join("sub"), o.root.join("sub2"));
            std::fs::rename(&sub, &sub2).unwrap();
            sub2.join("a.txt")
        } else {
            pa.clone()
        };
        let out = match shape {
            "duplicate-removed" => seam::inject_batch(&o.app, o.p, &[removed(&pa)]),
            "modified-at-the-deleted-path" => seam::inject_batch(&o.app, o.p, &[modified(&pa)]),
            _ => seam::inject_batch(&o.app, o.p, &[renamed(&o.root.join("sub"), &o.root.join("sub2"))]),
        };
        let _ = o.app.reconcile_moves().expect("rescan reconcile");
        let echo = drain(&o.app, 600);
        let after = snap(&o.app, a);
        let save = o.app.save_document(a).map(|r| r.path).map_err(|e| e.code);
        let final_state = snap(&o.app, a);
        check(
            failures,
            &format!("w77g-a-recorded-keepmine-on-a-deleted-dirty-document-survives-{}", shape),
            deleted.view == ConflictView::DeletedOnDisk
                && kept.view == ConflictView::Clean
                && after.path == expected_path
                && after.view == ConflictView::Clean
                && after.fs.consented
                && !after.fs.conflict
                && after.fs.deleted
                && save == Ok(expected_path.clone())
                && final_state.view == ConflictView::Clean
                && !final_state.fs.deleted
                && disk_text(&expected_path) == "USER\n"
                && !views_in(&out, a).contains(&ConflictView::DeletedOnDisk)
                && !views_in(&echo, a).contains(&ConflictView::DeletedOnDisk),
            format!(
                "after_delete view={:?} | after_keepmine view={:?} | after_{shape} path={} view={:?} consented={} conflict={} deleted={} | save={save:?} final view={:?} disk={:?} events=[{}][{}]",
                deleted.view,
                kept.view,
                relp(&after.path, &o.root),
                after.view,
                after.fs.consented,
                after.fs.conflict,
                after.fs.deleted,
                final_state.view,
                disk_text(&expected_path),
                short(&out, a),
                short(&echo, a)
            ),
        );
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let o = only.as_deref().unwrap_or("w77");
    let all = o == "w77" || o == "w77all";
    if all || o.contains("w77a") {
        shared_keystroke(failures);
    }
    if all || o.contains("w77b") {
        docless_renames(failures);
    }
    if all || o.contains("w77c") {
        between_chunks(failures, "reconcile");
        between_chunks(failures, "surface");
    }
    if all || o.contains("w77d") {
        duplicate_candidates(failures);
    }
    if all || o.contains("w77e") {
        bare_jetbrains(failures);
    }
    if all || o.contains("w77f") {
        emacs_backups(failures);
    }
    if all || o.contains("w77g") {
        keep_mine_reobserved(failures);
    }
}
