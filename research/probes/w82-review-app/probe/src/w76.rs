use super::*;
use notify::EventKind;
use notify::event::{ModifyKind, RenameMode};
use notify_debouncer_full::DebouncedEvent;
use scode_workspace::{FsEvent, FsEventKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use watch_seam::{FsEventKind as SeamKind, WatchEvent as SeamWatchEvent, Watcher as SeamWatcher};

#[derive(Clone, Debug)]
struct Snap {
    path: PathBuf,
    view: ConflictView,
    dirty: bool,
    text: String,
    deleted: bool,
    prompt: String,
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
        prompt: seam::move_prompt(app, doc).unwrap_or_default(),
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

fn fs_event(ev: &Ev, cookie: Option<u64>) -> FsEvent {
    FsEvent {
        kind: ev.0,
        path: ev.1.clone(),
        old_path: ev.2.clone(),
        cookie,
    }
}

fn queue_fs(app: &App, p: ProjectHandle, events: &[FsEvent]) {
    seam76::queue_events(app, p, events.to_vec());
}

fn queue(app: &App, p: ProjectHandle, events: &[Ev]) {
    queue_fs(app, p, &events.iter().map(|ev| fs_event(ev, None)).collect::<Vec<_>>());
}

fn coalesced(raw: &[Ev]) -> Vec<FsEvent> {
    let cookie = |index: usize| if raw[index].0 == FsEventKind::Renamed { Some(index as u64 + 1) } else { None };
    scode_workspace::coalesce(&raw.iter().enumerate().map(|(index, ev)| fs_event(ev, cookie(index))).collect::<Vec<_>>())
}

fn shown(events: &[FsEvent], root: &Path) -> String {
    events
        .iter()
        .map(|e| {
            let path = relp(&e.path, root);
            match e.old_path.as_deref() {
                Some(old) => format!("{:?}:{}<-{}", e.kind, path, relp(old, root)),
                None => format!("{:?}:{path}", e.kind),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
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

fn has_rescan(out: &[AppEvent]) -> bool {
    out.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }))
}

fn rescans_in(out: &[AppEvent]) -> usize {
    out.iter().filter(|e| matches!(e, AppEvent::RescanNeeded { .. })).count()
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

fn fillers(root: &Path, from: usize, count: usize) -> Vec<Ev> {
    (from..from + count)
        .map(|i| {
            let path = write(root, &format!("n{i:04}.txt"), "n\n");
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

fn window_ok(hook: &seam76::FsHook76) -> bool {
    hook.fired() == 1 && hook.skipped() == 0
}

fn window_detail(hook: &seam76::FsHook76) -> String {
    format!("fired={} skipped={}", hook.fired(), hook.skipped())
}

fn stamp_window(failures: &mut Vec<String>) {
    {
        let o = open_project("w76a-edit", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let a = open_doc(&o, "a.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        let (pa, pb) = (o.root.join("a.txt"), o.root.join("b.txt"));
        std::fs::write(&pa, "EXT\n").unwrap();
        {
            on(&o, &pb, move |app| {
                app.document_edited(a, "USER\n").expect("edit inside the window");
            });
        }
        queue(&o.app, o.p, &[modified(&pa), modified(&pb)]);
        let out = o.app.poll_events(Duration::from_millis(20));
        let s = snap(&o.app, a);
        let echo = drain(&o.app, 900);
        let s2 = snap(&o.app, a);
        o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep");
        let saved = o.app.save_document(a).expect("save");
        let _ = drain(&o.app, 300);
        check(
            failures,
            "w76a-an-edit-landing-inside-the-unlocked-window-keeps-the-buffer-and-raises-changedondisk",
            window_ok(&o.hook)
                && s.text == "USER\n"
                && s.dirty
                && s.view == ConflictView::ChangedOnDisk
                && reloads_in(&out, a) + reloads_in(&echo, a) == 0
                && s2.text == "USER\n"
                && s2.view == ConflictView::ChangedOnDisk
                && saved.path == pa
                && disk_text(&pa) == "USER\n"
                && snap(&o.app, a).view == ConflictView::Clean,
            format!(
                "{} after_poll text={:?} dirty={} view={:?} | after_echo text={:?} view={:?} reloads={} | after_save disk={:?} view={:?} events={} | {}",
                window_detail(&o.hook),
                s.text,
                s.dirty,
                s.view,
                s2.text,
                s2.view,
                reloads_in(&out, a) + reloads_in(&echo, a),
                disk_text(&pa),
                snap(&o.app, a).view,
                short(&out, a),
                short(&echo, a)
            ),
        );
    }

    {
        let o = open_project("w76a-shared-keystroke", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let pa = o.root.join("a.txt");
        let pb = o.root.join("b.txt");
        let _b = open_doc(&o, "b.txt", None);
        let (fake, source, sink) = shared_pair(7601, "OLD\n");
        let a = o.app.open_document_shared(o.p, &pa, &OpenOpts::default(), source, sink).expect("open shared");
        assert!(doc_is_shared(&o.app, a));
        std::fs::write(&pa, "EXT\n").unwrap();
        {
            let fake = fake.clone();
            on(&o, &pb, move |_app| {
                let at = u32::try_from(fake.text().encode_utf16().count()).unwrap();
                fake.insert_utf16(at, "X").expect("editor keystroke inside the window");
            });
        }
        queue(&o.app, o.p, &[modified(&pa), modified(&pb)]);
        let out = o.app.poll_events(Duration::from_millis(20));
        let mid = snap(&o.app, a);
        let save = o.app.save_document(a).map(|r| r.path).map_err(|e| e.code);
        let after_save = snap(&o.app, a);
        let echo = drain(&o.app, 900);
        let s = snap(&o.app, a);
        check(
            failures,
            "w76a-a-shared-editor-keystroke-inside-the-window-leaves-file-state-consistent-with-the-changedondisk-event-and-refuses-the-save-until-keepmine",
            window_ok(&o.hook)
                && reloads_in(&out, a) + reloads_in(&echo, a) == 0
                && s.text == "OLD\nX"
                && s.dirty
                && mid.view == ConflictView::ChangedOnDisk
                && after_save.view == ConflictView::ChangedOnDisk
                && save.is_err()
                && disk_text(&pa) == "EXT\n",
            format!(
                "{} after_poll text={:?} dirty={} view={:?} | save_without_keepmine={save:?} view_after_save={:?} | after_echo text={:?} view={:?} reloads={} disk={:?} events={} | {}",
                window_detail(&o.hook),
                mid.text,
                mid.dirty,
                mid.view,
                after_save.view,
                s.text,
                s.view,
                reloads_in(&out, a) + reloads_in(&echo, a),
                disk_text(&pa),
                short(&out, a),
                short(&echo, a)
            ),
        );
    }

    {
        let o = open_project("w76a-follow-move", false, &[("a.txt", "X\n"), ("b.txt", "B\n")]);
        let a = open_doc(&o, "a.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        let (pa, pb, y) = (o.root.join("a.txt"), o.root.join("b.txt"), o.root.join("y.txt"));
        std::fs::write(&y, "X\n").unwrap();
        std::fs::create_dir_all(o.base.join("gone")).unwrap();
        std::fs::rename(&pa, o.base.join("gone/a.txt")).unwrap();
        let first = drain(&o.app, 900);
        let before = snap(&o.app, a);
        {
            let target = y.clone();
            on(&o, &pb, move |app| {
                app.follow_move(a, &target).expect("follow inside the window");
            });
        }
        queue(&o.app, o.p, &[removed(&pa), modified(&pb)]);
        let out = o.app.poll_events(Duration::from_millis(20));
        let s = snap(&o.app, a);
        let echo = drain(&o.app, 900);
        let s2 = snap(&o.app, a);
        check(
            failures,
            "w76a-follow-move-landing-inside-the-window-is-not-clobbered-by-the-stale-removal-observation",
            before.view == ConflictView::DeletedOnDisk
                && before.deleted
                && window_ok(&o.hook)
                && s.path == y
                && !s.deleted
                && s.view == ConflictView::Clean
                && s.text == "X\n"
                && offers_in(&out, a) + offers_in(&echo, a) == 0
                && !views_in(&out, a).contains(&ConflictView::DeletedOnDisk)
                && !has_rescan(&echo)
                && s2.path == y
                && s2.view == ConflictView::Clean,
            format!(
                "before view={:?} prompt={} offers_first={} | {} after_poll path={} view={:?} text={:?} prompt={} | after_echo path={} view={:?} events={} | {}",
                before.view,
                before.prompt,
                offers_in(&first, a),
                window_detail(&o.hook),
                relp(&s.path, &o.root),
                s.view,
                s.text,
                s.prompt,
                relp(&s2.path, &o.root),
                s2.view,
                short(&out, a),
                short(&echo, a)
            ),
        );
    }

    {
        let o = open_project("w76a-reopen", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let a = open_doc(&o, "a.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        let (pa, pb) = (o.root.join("a.txt"), o.root.join("b.txt"));
        std::fs::write(&pa, "EXT\n").unwrap();
        let slot = Arc::new(std::sync::Mutex::new(None));
        {
            let slot = slot.clone();
            let p = o.p;
            let path = pa.clone();
            on(&o, &pb, move |app| {
                app.close_document(p, a, DirtyPolicy::Discard).expect("close inside the window");
                *slot.lock().unwrap() = Some(app.open_document(p, &path).expect("reopen inside the window"));
            });
        }
        queue(&o.app, o.p, &[modified(&pa), modified(&pb)]);
        let out = o.app.poll_events(Duration::from_millis(20));
        let echo = drain(&o.app, 900);
        let new = slot.lock().unwrap().take().expect("reopened");
        let gone = o.app.document(a).is_err();
        let s = snap(&o.app, new);
        check(
            failures,
            "w76a-a-document-closed-and-reopened-inside-the-window-gets-fresh-bytes-and-no-stale-events",
            window_ok(&o.hook)
                && gone
                && new != a
                && s.path == pa
                && s.view == ConflictView::Clean
                && s.text == "EXT\n"
                && reloads_in(&out, new) + reloads_in(&echo, new) == 0
                && !out.iter().chain(echo.iter()).any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == a)),
            format!(
                "{} old_gone={gone} same_handle={} new path={} view={:?} text={:?} reloads_new={} events_old=[{}] events_new=[{}]",
                window_detail(&o.hook),
                new == a,
                relp(&s.path, &o.root),
                s.view,
                s.text,
                reloads_in(&out, new) + reloads_in(&echo, new),
                short(&out, a),
                short(&echo, new)
            ),
        );
    }

    {
        let o = open_project("w76a-reload", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let a = open_doc(&o, "a.txt", Some("USER\n"));
        let _b = open_doc(&o, "b.txt", None);
        let (pa, pb) = (o.root.join("a.txt"), o.root.join("b.txt"));
        std::fs::write(&pa, "EXT\n").unwrap();
        queue(&o.app, o.p, &[modified(&pa)]);
        let first = o.app.poll_events(Duration::from_millis(20));
        let mid = snap(&o.app, a);
        let slot = Arc::new(std::sync::Mutex::new(None));
        {
            let slot = slot.clone();
            on(&o, &pb, move |app| {
                *slot.lock().unwrap() = Some(app.resolve_conflict(a, ConflictResolution::Reload).expect("reload inside the window"));
            });
        }
        queue(&o.app, o.p, &[modified(&pa), modified(&pb)]);
        let out = o.app.poll_events(Duration::from_millis(20));
        let echo = drain(&o.app, 900);
        let new = slot.lock().unwrap().take().expect("reloaded");
        let s = snap(&o.app, new);
        check(
            failures,
            "w76a-a-reload-landing-inside-the-window-rebases-on-a-new-handle-and-the-stale-read-touches-nothing",
            mid.view == ConflictView::ChangedOnDisk
                && window_ok(&o.hook)
                && new != a
                && o.app.document(a).is_err()
                && s.path == pa
                && s.view == ConflictView::Clean
                && !s.dirty
                && s.text == "EXT\n"
                && reloads_in(&out, new) + reloads_in(&echo, new) == 0,
            format!(
                "mid view={:?} | {} old_gone={} new view={:?} dirty={} text={:?} reloads_new={} events_old=[{}] events_new=[{}]",
                mid.view,
                window_detail(&o.hook),
                o.app.document(a).is_err(),
                s.view,
                s.dirty,
                s.text,
                reloads_in(&out, new) + reloads_in(&echo, new),
                short(&first, a),
                short(&out, new)
            ),
        );
    }

    for trusted in [false, true] {
        let o = open_project("w76a-trust", trusted, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let a = open_doc(&o, "a.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        let (pa, pb) = (o.root.join("a.txt"), o.root.join("b.txt"));
        std::fs::write(&pa, "EXT\n").unwrap();
        let root = o.root.clone();
        {
            on(&o, &pb, move |app| {
                if trusted {
                    app.revoke_trust(&root).expect("revoke inside the window");
                } else {
                    app.trust(&root, false).expect("trust inside the window");
                }
            });
        }
        queue(&o.app, o.p, &[modified(&pa), modified(&pb)]);
        let out = o.app.poll_events(Duration::from_millis(20));
        let echo = drain(&o.app, 900);
        let s = snap(&o.app, a);
        let now_trusted = matches!(o.app.trust_state(&o.root), sapp::TrustState::Trusted { .. });
        check(
            failures,
            &format!("w76a-a-trust-change-landing-inside-the-window-leaves-the-reload-exact-trusted{trusted}"),
            window_ok(&o.hook)
                && now_trusted == !trusted
                && s.path == pa
                && s.view == ConflictView::Clean
                && s.text == "EXT\n"
                && reloads_in(&out, a) == 1
                && reloads_in(&echo, a) == 0,
            format!(
                "{} trusted_before={trusted} trusted_after={now_trusted} text={:?} view={:?} reloads={} echo_reloads={} events={} | {}",
                window_detail(&o.hook),
                s.text,
                s.view,
                reloads_in(&out, a),
                reloads_in(&echo, a),
                short(&out, a),
                short(&echo, a)
            ),
        );
    }

    {
        let o = open_project("w76a-project-closed", false, &[("a.txt", "OLD\n"), ("b.txt", "B\n")]);
        let a = open_doc(&o, "a.txt", None);
        let _b = open_doc(&o, "b.txt", None);
        let (pa, pb) = (o.root.join("a.txt"), o.root.join("b.txt"));
        std::fs::write(&pa, "EXT\n").unwrap();
        {
            let p = o.p;
            on(&o, &pb, move |app| {
                app.close_project(p, DirtyPolicy::Discard).expect("close project inside the window");
            });
        }
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            queue(&o.app, o.p, &[modified(&pa), modified(&pb)]);
            let out = o.app.poll_events(Duration::from_millis(20));
            (out, drain(&o.app, 600))
        }));
        let (out, echo) = outcome.unwrap_or_else(|_| (Vec::new(), Vec::new()));
        let names_doc = |events: &[AppEvent]| events.iter().filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == a)).count();
        let project_gone = o.app.documents(o.p).is_empty() && o.app.document(a).is_err();
        check(
            failures,
            "w76a-the-project-closed-inside-the-window-apply-touches-nothing",
            window_ok(&o.hook) && project_gone && names_doc(&out) + names_doc(&echo) == 0,
            format!(
                "{} project_gone={project_gone} reloads_for_old_doc={} events={} events_naming_closed_project=[{}]",
                window_detail(&o.hook),
                names_doc(&out) + names_doc(&echo),
                out.len() + echo.len(),
                out.iter().chain(echo.iter()).map(|e| format!("{e:?}")).collect::<Vec<_>>().join(" | ")
            ),
        );
    }
}

fn consent_reobserved(failures: &mut Vec<String>) {
    let o = open_project("w76a-consent-reobserved", false, &[("sub/a.txt", "OLD\n"), ("b.txt", "B\n")]);
    let a = open_doc(&o, "sub/a.txt", Some("USER\n"));
    let _b = open_doc(&o, "b.txt", None);
    let (sub, sub2) = (o.root.join("sub"), o.root.join("sub2"));
    std::fs::remove_file(sub.join("a.txt")).unwrap();
    let first = drain(&o.app, 900);
    let deleted = snap(&o.app, a);
    o.app.resolve_conflict(a, ConflictResolution::KeepMine).expect("keep mine");
    let kept = snap(&o.app, a);
    std::fs::rename(&sub, &sub2).unwrap();
    let out = seam::inject_batch(&o.app, o.p, &[renamed(&sub, &sub2)]);
    let after = snap(&o.app, a);
    let save = o.app.save_document(a).map(|r| r.path).map_err(|e| e.code);
    let final_state = snap(&o.app, a);
    check(
        failures,
        "w76a-a-recorded-keepmine-on-a-deleted-dirty-document-survives-the-reobservation-of-its-removal-by-a-folder-rename",
        deleted.view == ConflictView::DeletedOnDisk
            && kept.view == ConflictView::Clean
            && after.path == sub2.join("a.txt")
            && after.view == ConflictView::Clean
            && save.is_ok()
            && final_state.view == ConflictView::Clean
            && disk_text(&sub2.join("a.txt")) == "USER\n",
        format!(
            "after_delete view={:?} | after_keepmine view={:?} | after_folder_rename path={} view={:?} text={:?} deleted={} | save={save:?} final view={:?} disk={:?} events=[{}][{}]",
            deleted.view,
            kept.view,
            relp(&after.path, &o.root),
            after.view,
            after.text,
            after.deleted,
            final_state.view,
            disk_text(&sub2.join("a.txt")),
            short(&first, a),
            short(&out, a)
        ),
    );
    let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
}

fn between_chunks(failures: &mut Vec<String>, action: &str) {
    let o = open_project(&format!("w76b-between-chunks-{action}"), false, &[("d/f.txt", "F\n"), ("g.txt", "G\n")]);
    let doc = open_doc(&o, "d/f.txt", None);
    let g = open_doc(&o, "g.txt", None);
    let (d, e, x) = (o.root.join("d"), o.root.join("e"), o.root.join("x.txt"));
    let gone = o.base.join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    std::fs::rename(&d, &e).unwrap();
    std::fs::rename(e.join("f.txt"), &x).unwrap();
    std::fs::rename(o.root.join("g.txt"), gone.join("g.txt")).unwrap();
    let mut events = fillers(&o.root, 0, 254);
    events.push(removed(&o.root.join("g.txt")));
    events.push(renamed(&d, &e));
    events.push(renamed(&e.join("f.txt"), &x));
    queue(&o.app, o.p, &events);
    let before = seam::pending_len(&o.app, o.p);
    let first = o.app.poll_events(Duration::from_millis(20));
    let after_chunk1 = seam::pending_len(&o.app, o.p);
    let mid = snap(&o.app, doc);
    let mid_g = snap(&o.app, g);
    let rescan_in_chunk1 = has_rescan(&first);
    let mut new_at_final: Option<DocHandle> = None;
    match action {
        "reconcile" => {
            o.app.reconcile_moves().expect("reconcile between chunks");
        }
        "reopen-at-final-path" => {
            new_at_final = Some(o.app.open_document(o.p, &x).expect("open at the final path between chunks"));
        }
        "close" => {
            o.app.close_document(o.p, doc, DirtyPolicy::Discard).expect("close between chunks");
        }
        "close-project" => {
            o.app.close_project(o.p, DirtyPolicy::Discard).expect("close project between chunks");
        }
        other => panic!("{other}"),
    }
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| poll_queued(&o.app, o.p)));
    let (out, polls) = outcome.unwrap_or_else(|_| (Vec::new(), 0));
    let echo = drain(&o.app, 900);
    let doc_gone = o.app.document(doc).is_err();
    let s = if doc_gone { mid.clone() } else { snap(&o.app, doc) };
    let sg = if o.app.document(g).is_ok() { snap(&o.app, g) } else { mid_g.clone() };
    let ok = before == 257
        && after_chunk1 == 1
        && mid.path == e.join("f.txt")
        && mid.view == ConflictView::Clean
        && mid_g.view == ConflictView::Clean
        && match action {
            "reconcile" => polls == 1 && !doc_gone && s.path == x && s.view == ConflictView::Clean && s.text == "F\n" && rescans_in(&out) == 1 && offers_in(&out, doc) + offers_in(&echo, doc) == 0 && sg.view == ConflictView::DeletedOnDisk,
            "reopen-at-final-path" => polls == 1 && s.path == e.join("f.txt") && s.view == ConflictView::DeletedOnDisk && s.text == "F\n" && offers_full(&out, &o.root).iter().any(|l| l == "[x.txt]") && new_at_final.is_some_and(|new| snap(&o.app, new).path == x && snap(&o.app, new).view == ConflictView::Clean && snap(&o.app, new).text == "F\n") && seam78::docs_at_path(&o.app, o.p, &x).len() == 1 && sg.view == ConflictView::DeletedOnDisk,
            "close" => polls == 1 && doc_gone && sg.view == ConflictView::DeletedOnDisk,
            "close-project" => polls == 0 && doc_gone && o.app.documents(o.p).is_empty(),
            _ => false,
        };
    check(
        failures,
        &format!("w76b-{slug}-between-the-two-chunks-of-a-257-event-batch-leaves-the-chain-document-on-its-final-file", slug = match action { "reconcile" => "a-reconcile-moves-call-landing", "reopen-at-final-path" => "an-open-at-the-final-path-landing", "close" => "a-close-landing", "close-project" => "a-project-close-landing", _ => action }),
        ok,
        format!(
            "queued={before} after_chunk1={after_chunk1} rescan_in_chunk1={rescan_in_chunk1} mid path={} view={:?} g_view={:?} | after path={} view={:?} text={:?} prompt={} doc_gone={doc_gone} candidates={:?} rescan_out={} polls={polls} events=[{}][{}]",
            relp(&mid.path, &o.root),
            mid.view,
            mid_g.view,
            relp(&s.path, &o.root),
            s.view,
            s.text,
            s.prompt,
            offers_full(&out, &o.root),
            has_rescan(&out),
            short(&first, doc),
            short(&out, doc)
        ),
    );
}

fn duplicate_candidates(failures: &mut Vec<String>) {
    let o = open_project("w76b-duplicate-candidates", false, &[("a.txt", "X\n"), ("b.txt", "B\n")]);
    let a = open_doc(&o, "a.txt", None);
    let _b = open_doc(&o, "b.txt", None);
    let (pa, y) = (o.root.join("a.txt"), o.root.join("y.txt"));
    std::fs::write(&y, "X\n").unwrap();
    std::fs::remove_file(&pa).unwrap();
    let first = drain(&o.app, 900);
    let mid = snap(&o.app, a);
    let out = seam::inject_batch(&o.app, o.p, &[removed(&pa), renamed(&pa, &y)]);
    let after = snap(&o.app, a);
    let lists = offers_full(&out, &o.root);
    let deduped = lists.last().is_some_and(|l| !l.contains(", "));
    check(
        failures,
        "w76b-a-deleted-document-that-is-both-touched-and-reoffered-by-one-batch-is-offered-each-candidate-once",
        mid.view == ConflictView::DeletedOnDisk
            && last_candidates(&first, a) == vec!["y.txt".to_string()]
            && after.view == ConflictView::DeletedOnDisk
            && after.path == pa
            && lists.is_empty(),
        format!(
            "mid view={:?} mid_candidates={:?} | after view={:?} path={} move_candidates_events={lists:?} events=[{}]",
            mid.view,
            last_candidates(&first, a),
            after.view,
            relp(&after.path, &o.root),
            short(&out, a)
        ),
    );
    let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
}

fn chunk_sweep(failures: &mut Vec<String>) {
    let mut bad = Vec::new();
    let mut first_detail = String::new();
    for lead in 254..=262usize {
        let o = open_project(&format!("w76b-sweep-{lead}"), false, &[("d1/f.txt", "F1\n"), ("d2/g.txt", "G2\n"), ("a.txt", "A\n"), ("b.txt", "B\n"), ("p/h.txt", "H3\n"), ("p/sub/i.txt", "I4\n")]);
        let da = open_doc(&o, "a.txt", None);
        let db = open_doc(&o, "b.txt", None);
        let df = open_doc(&o, "d1/f.txt", None);
        let dg = open_doc(&o, "d2/g.txt", None);
        let dh = open_doc(&o, "p/h.txt", None);
        let di = open_doc(&o, "p/sub/i.txt", None);
        let (a, b, t) = (o.root.join("a.txt"), o.root.join("b.txt"), o.root.join("t"));
        let (d1, e1) = (o.root.join("d1"), o.root.join("e1"));
        let (x1, x2) = (o.root.join("x1.txt"), o.root.join("x2.txt"));
        let (d2, e2) = (o.root.join("d2"), o.root.join("e2"));
        let (pp, q, s) = (o.root.join("p"), o.root.join("q"), o.root.join("s"));
        std::fs::rename(&a, &t).unwrap();
        std::fs::rename(&b, &a).unwrap();
        std::fs::rename(&t, &b).unwrap();
        std::fs::rename(&d1, &e1).unwrap();
        std::fs::rename(e1.join("f.txt"), &x1).unwrap();
        std::fs::rename(&d2, &e2).unwrap();
        std::fs::rename(e2.join("g.txt"), &x2).unwrap();
        std::fs::rename(&pp, &q).unwrap();
        std::fs::rename(q.join("sub"), &s).unwrap();
        let swap: Vec<Ev> = vec![renamed(&a, &b), renamed(&b, &a)];
        let mut events = fillers(&o.root, 0, lead);
        events.extend(swap.iter().cloned());
        events.push(renamed(&d1, &e1));
        events.push(renamed(&pp, &q));
        events.extend(fillers(&o.root, 1000, 120));
        events.push(renamed(&e1.join("f.txt"), &x1));
        events.push(renamed(&q.join("sub"), &s));
        events.push(renamed(&d2, &e2));
        events.push(renamed(&e2.join("g.txt"), &x2));
        queue(&o.app, o.p, &events);
        let (out, polls) = poll_queued(&o.app, o.p);
        let (sa, sb, sf, sg, sh, si) = (
            snap(&o.app, da),
            snap(&o.app, db),
            snap(&o.app, df),
            snap(&o.app, dg),
            snap(&o.app, dh),
            snap(&o.app, di),
        );
        let clean = ConflictView::Clean;
        let ok = sa.path == b && sa.text == "A\n" && sa.view == clean
            && sb.path == a && sb.text == "B\n" && sb.view == clean
            && sf.path == x1 && sf.text == "F1\n" && sf.view == clean
            && sg.path == x2 && sg.text == "G2\n" && sg.view == clean
            && sh.path == q.join("h.txt") && sh.text == "H3\n" && sh.view == clean
            && si.path == s.join("i.txt") && si.text == "I4\n" && si.view == clean
            && !has_rescan(&out)
            && polls >= 2;
        if !ok {
            bad.push(format!(
                "lead={lead} a={} b={} f={} g={} h={} i={} rescan={}",
                relp(&sa.path, &o.root),
                relp(&sb.path, &o.root),
                relp(&sf.path, &o.root),
                relp(&sg.path, &o.root),
                relp(&sh.path, &o.root),
                relp(&si.path, &o.root),
                has_rescan(&out)
            ));
        }
        if first_detail.is_empty() {
            first_detail = format!(
                "lead={lead} events={} polls={} a={} b={} f={} g={} h={} i={} events_f=[{}]",
                events.len(),
                polls,
                relp(&sa.path, &o.root),
                relp(&sb.path, &o.root),
                relp(&sf.path, &o.root),
                relp(&sg.path, &o.root),
                relp(&sh.path, &o.root),
                relp(&si.path, &o.root),
                short(&out, df)
            );
        }
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }
    check(
        failures,
        "w76b-one-watcher-batch-of-385-events-with-a-swap-and-three-chains-keeps-every-document-on-its-own-file-whatever-chunk-the-boundary-falls-in-lead-254-to-262",
        bad.is_empty(),
        format!("bad={bad:?} first={first_detail}"),
    );

    let o = open_project("w76b-three-chunks", false, &[("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n"), ("d/f.txt", "F\n")]);
    let da = open_doc(&o, "a.txt", None);
    let db = open_doc(&o, "b.txt", None);
    let dc = open_doc(&o, "c.txt", None);
    let df = open_doc(&o, "d/f.txt", None);
    let (a, b, c, t) = (o.root.join("a.txt"), o.root.join("b.txt"), o.root.join("c.txt"), o.root.join("t"));
    let (d, e, y) = (o.root.join("d"), o.root.join("e"), o.root.join("y.txt"));
    std::fs::rename(&a, &t).unwrap();
    std::fs::rename(&b, &a).unwrap();
    std::fs::rename(&c, &b).unwrap();
    std::fs::rename(&t, &c).unwrap();
    std::fs::rename(&d, &e).unwrap();
    std::fs::rename(e.join("f.txt"), &y).unwrap();
    let rotation = coalesced(&[renamed(&a, &t), renamed(&b, &a), renamed(&c, &b), renamed(&t, &c)]);
    let mut rotation: Vec<Ev> = rotation.iter().map(|ev| (ev.kind, ev.path.clone(), ev.old_path.clone())).collect();
    rotation.push(renamed(&d, &e));
    let mut events = fillers(&o.root, 0, 255);
    events.extend(rotation.iter().cloned());
    events.extend(fillers(&o.root, 500, 256));
    events.push(renamed(&e.join("f.txt"), &y));
    events.extend(fillers(&o.root, 900, 2));
    queue(&o.app, o.p, &events);
    let (out, polls) = poll_queued(&o.app, o.p);
    let (sa, sb, sc, sf) = (snap(&o.app, da), snap(&o.app, db), snap(&o.app, dc), snap(&o.app, df));
    check(
        failures,
        "w76b-519-events-over-three-poll-chunks-rotation-plus-folder-then-file-chain-settle-at-the-batch-end",
        polls == 3
            && sa.path == c && sa.text == "A\n" && sa.view == ConflictView::Clean
            && sb.path == a && sb.text == "B\n" && sb.view == ConflictView::Clean
            && sc.path == b && sc.text == "C\n" && sc.view == ConflictView::Clean
            && sf.path == y && sf.text == "F\n" && sf.view == ConflictView::Clean
            && !has_rescan(&out),
        format!(
            "events={} polls={} a={} b={} c={} f={} rescan={} events_f=[{}]",
            events.len(),
            polls,
            relp(&sa.path, &o.root),
            relp(&sb.path, &o.root),
            relp(&sc.path, &o.root),
            relp(&sf.path, &o.root),
            has_rescan(&out),
            short(&out, df)
        ),
    );
    let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
}

fn settle(o: &Proj, evs: &[Ev], docs: &[DocHandle]) -> (Vec<FsEvent>, Vec<AppEvent>, Vec<Snap>) {
    let coalesced = coalesced(evs);
    let events: Vec<Ev> = coalesced.iter().map(|ev| (ev.kind, ev.path.clone(), ev.old_path.clone())).collect();
    let out = seam::inject_batch(&o.app, o.p, &events);
    let snaps = docs.iter().map(|doc| snap(&o.app, *doc)).collect();
    (coalesced, out, snaps)
}

fn fixpoint(failures: &mut Vec<String>) {
    {
        let o = open_project("w76c-long-chain-in-order", false, &[("d/sub/f.txt", "F\n")]);
        let doc = open_doc(&o, "d/sub/f.txt", None);
        let (d, e, g, y, z) = (o.root.join("d"), o.root.join("e"), o.root.join("g"), o.root.join("y.txt"), o.root.join("z.txt"));
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(e.join("sub"), &g).unwrap();
        std::fs::rename(g.join("f.txt"), &y).unwrap();
        std::fs::rename(&y, &z).unwrap();
        let evs = vec![renamed(&d, &e), renamed(&e.join("sub"), &g), renamed(&g.join("f.txt"), &y), renamed(&y, &z)];
        let (coalesced, out, snaps) = settle(&o, &evs, &[doc]);
        let s = &snaps[0];
        check(
            failures,
            "w76c-a-four-step-folder-subfolder-file-file-chain-in-order-settles-to-the-final-path",
            s.path == z && s.view == ConflictView::Clean && s.text == "F\n" && !has_rescan(&out),
            format!(
                "path={} view={:?} text={:?} coalesced=[{}] events=[{}]",
                relp(&s.path, &o.root),
                s.view,
                s.text,
                shown(&coalesced, &o.root),
                short(&out, doc)
            ),
        );
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }

    {
        let o = open_project("w76c-long-chain-reversed", false, &[("d/sub/f.txt", "F\n")]);
        let doc = open_doc(&o, "d/sub/f.txt", None);
        let (d, e, g, y, z) = (o.root.join("d"), o.root.join("e"), o.root.join("g"), o.root.join("y.txt"), o.root.join("z.txt"));
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(e.join("sub"), &g).unwrap();
        std::fs::rename(g.join("f.txt"), &y).unwrap();
        std::fs::rename(&y, &z).unwrap();
        let mut evs = vec![renamed(&d, &e), renamed(&e.join("sub"), &g), renamed(&g.join("f.txt"), &y), renamed(&y, &z)];
        evs.reverse();
        let (coalesced, out, snaps) = settle(&o, &evs, &[doc]);
        let s = &snaps[0];
        let candidates = last_candidates(&out, doc);
        let mut after = s.clone();
        let mut healed = Ok(());
        if s.view == ConflictView::DeletedOnDisk {
            healed = o.app.follow_move(doc, &z).map_err(|e| e.code);
            after = snap(&o.app, doc);
        }
        info(
            "w76c-a-four-step-chain-delivered-in-reverse-order",
            format!(
                "coalesced=[{}] path={} view={:?} prompt={} candidates={:?} follow={healed:?} after path={} view={:?}",
                shown(&coalesced, &o.root),
                relp(&s.path, &o.root),
                s.view,
                s.prompt,
                candidates,
                relp(&after.path, &o.root),
                after.view
            ),
        );
        check(
            failures,
            "w76c-a-four-step-chain-delivered-in-reverse-order-loses-nothing-and-one-follow-heals",
            healed.is_ok() && after.path == z && after.view == ConflictView::Clean && after.text == "F\n",
            format!("before_follow view={:?} candidates={:?} follow={healed:?}", s.view, candidates),
        );
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }

    for both_open in [false, true] {
        let o = open_project(&format!("w76c-chain-meets-swap-{both_open}"), false, &[("d/a.txt", "A\n"), ("d/b.txt", "B\n")]);
        let da = open_doc(&o, "d/a.txt", None);
        let db = both_open.then(|| open_doc(&o, "d/b.txt", None));
        let (d, e) = (o.root.join("d"), o.root.join("e"));
        let (ea, eb, t) = (e.join("a.txt"), e.join("b.txt"), e.join("t"));
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(&ea, &t).unwrap();
        std::fs::rename(&eb, &ea).unwrap();
        std::fs::rename(&t, &eb).unwrap();
        let raw = vec![renamed(&d, &e), renamed(&ea, &t), renamed(&eb, &ea), renamed(&t, &eb)];
        let mut docs = vec![da];
        if let Some(db) = db {
            docs.push(db);
        }
        let (coalesced, out, snaps) = settle(&o, &raw, &docs);
        let sa = &snaps[0];
        let sb = snaps.get(1);
        let ok = sa.path == eb && sa.text == "A\n" && sa.view == ConflictView::Clean
            && sb.as_ref().is_none_or(|sb| sb.path == ea && sb.text == "B\n" && sb.view == ConflictView::Clean)
            && !has_rescan(&out);
        check(
            failures,
            &format!("w76c-a-folder-rename-chain-that-meets-a-swap-of-two-of-its-files-keeps-each-document-on-its-own-file-both-open{both_open}"),
            ok,
            format!(
                "coalesced=[{}] a={} a_text={:?} b={} b_text={:?} rescan={} events=[{}]",
                shown(&coalesced, &o.root),
                relp(&sa.path, &o.root),
                sa.text,
                sb.as_ref().map(|s| relp(&s.path, &o.root)).unwrap_or_default(),
                sb.as_ref().map(|s| s.text.clone()).unwrap_or_default(),
                has_rescan(&out),
                short(&out, da)
            ),
        );
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }

    for folder in [false, true] {
        let files: Vec<(&str, &str)> = if folder {
            vec![("d/x.txt", "D\n"), ("e/x.txt", "E\n"), ("f/x.txt", "F\n")]
        } else {
            vec![("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")]
        };
        let o = open_project(&format!("w76c-cycle-{folder}"), false, &files);
        let docs: Vec<DocHandle> = files.iter().map(|(rel, _)| open_doc(&o, rel, None)).collect();
        let (final_rel, texts): (Vec<&str>, Vec<&str>) = if folder {
            (vec!["e/x.txt", "f/x.txt", "d/x.txt"], vec!["D\n", "E\n", "F\n"])
        } else {
            (vec!["b.txt", "c.txt", "a.txt"], vec!["A\n", "B\n", "C\n"])
        };
        let evs = if folder {
            let (d, e, f, t) = (o.root.join("d"), o.root.join("e"), o.root.join("f"), o.root.join("t"));
            std::fs::rename(&d, &t).unwrap();
            std::fs::rename(&f, &d).unwrap();
            std::fs::rename(&e, &f).unwrap();
            std::fs::rename(&t, &e).unwrap();
            vec![renamed(&d, &t), renamed(&f, &d), renamed(&e, &f), renamed(&t, &e)]
        } else {
            let (a, b, c, t) = (o.root.join("a.txt"), o.root.join("b.txt"), o.root.join("c.txt"), o.root.join("t"));
            std::fs::rename(&a, &t).unwrap();
            std::fs::rename(&c, &a).unwrap();
            std::fs::rename(&b, &c).unwrap();
            std::fs::rename(&t, &b).unwrap();
            vec![renamed(&a, &t), renamed(&c, &a), renamed(&b, &c), renamed(&t, &b)]
        };
        let (coalesced, out, snaps) = settle(&o, &evs, &docs);
        let mut bad = Vec::new();
        for (i, s) in snaps.iter().enumerate() {
            if relp(&s.path, &o.root) != final_rel[i] || s.view != ConflictView::Clean || s.text != texts[i] {
                bad.push(format!("{}: path={} text={:?} view={:?}", final_rel[i], relp(&s.path, &o.root), s.text, s.view));
            }
        }
        check(
            failures,
            &format!("w76c-a-three-way-cycle-of-{kind}s-settles-each-document-on-its-own-file", kind = if folder { "folder" } else { "file" }),
            bad.is_empty() && !has_rescan(&out),
            format!("coalesced=[{}] bad={bad:?} events=[{}]", shown(&coalesced, &o.root), short(&out, docs[0])),
        );
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }

    for folder in [false, true] {
        let files: Vec<(&str, &str)> = if folder {
            vec![("d/f.txt", "F\n"), ("d/g.txt", "G\n")]
        } else {
            vec![("a.txt", "A\n")]
        };
        let o = open_project(&format!("w76c-rename-back-{folder}"), false, &files);
        let docs: Vec<DocHandle> = files.iter().map(|(rel, _)| open_doc(&o, rel, None)).collect();
        let original_rel = if folder { "d/f.txt" } else { "a.txt" };
        let vanished_rel = if folder { "e/f.txt" } else { "b.txt" };
        let evs = if folder {
            let (d, e) = (o.root.join("d"), o.root.join("e"));
            std::fs::rename(&d, &e).unwrap();
            std::fs::rename(&e, &d).unwrap();
            vec![renamed(&d, &e), renamed(&e, &d)]
        } else {
            let (a, b) = (o.root.join("a.txt"), o.root.join("b.txt"));
            std::fs::rename(&a, &b).unwrap();
            std::fs::rename(&b, &a).unwrap();
            vec![renamed(&a, &b), renamed(&b, &a)]
        };
        let (coalesced, out, snaps) = settle(&o, &evs, &docs);
        let candidates: Vec<String> = snaps
            .iter()
            .map(|s| format!("{}:{:?}@{}", relp(&s.path, &o.root), s.view, last_candidates(&out, docs[0]).is_empty() && s.view == ConflictView::Clean))
            .collect();
        let offers: Vec<String> = docs
            .iter()
            .map(|doc| format!("{}=[{}]", relp(&o.app.document(*doc).map(|i| i.path).unwrap_or_default(), &o.root), last_candidates(&out, *doc).iter().map(|c| relp(&o.root.join(c), &o.root)).collect::<Vec<_>>().join(",")))
            .collect();
        let vanished = o.root.join(vanished_rel);
        let mut healed_all = true;
        let mut after = Vec::new();
        for ((rel, _), doc) in files.iter().zip(&docs) {
            let before = snap(&o.app, *doc);
            if before.view == ConflictView::DeletedOnDisk {
                let target = o.root.join(rel);
                healed_all &= o.app.follow_move(*doc, &target).map_err(|e| e.code).is_ok();
            }
            after.push(snap(&o.app, *doc));
        }
        let original = o.root.join(original_rel);
        info(
            &format!("w76c-a-rename-back-to-the-original-path-inside-one-batch-{kind}", kind = if folder { "folder" } else { "file" }),
            format!(
                "coalesced=[{}] after_batch={candidates:?} offers={offers:?} vanished_on_disk={} healed_all={healed_all} after_follow={:?}",
                shown(&coalesced, &o.root),
                vanished.exists(),
                after.iter().map(|s| format!("{}:{:?}", relp(&s.path, &o.root), s.view)).collect::<Vec<_>>()
            ),
        );
        let final_ok = after
            .iter()
            .zip(files.iter())
            .all(|(s, (rel, text))| s.path == o.root.join(rel) && s.view == ConflictView::Clean && s.text == *text);
        check(
            failures,
            &format!("w76c-a-rename-back-to-the-original-path-inside-one-batch-{kind}-loses-nothing-and-one-follow-per-document-heals", kind = if folder { "folder" } else { "file" }),
            healed_all && final_ok && !vanished.exists(),
            format!("after_batch={candidates:?} offers={offers:?} healed_all={healed_all} after_follow={:?}", after.iter().map(|s| format!("{}:{:?}", relp(&s.path, &o.root), s.view)).collect::<Vec<_>>()),
        );
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }

    {
        let o = open_project("w76c-rename-back-cookieless", false, &[("a.txt", "A\n")]);
        let doc = open_doc(&o, "a.txt", None);
        let (a, b) = (o.root.join("a.txt"), o.root.join("b.txt"));
        std::fs::rename(&a, &b).unwrap();
        std::fs::rename(&b, &a).unwrap();
        let coalesced = scode_workspace::coalesce(&[fs_event(&renamed(&a, &b), None), fs_event(&renamed(&b, &a), None)]);
        let out = seam::inject_batch(&o.app, o.p, &coalesced.iter().map(|ev| (ev.kind, ev.path.clone(), ev.old_path.clone())).collect::<Vec<_>>());
        let s = snap(&o.app, doc);
        check(
            failures,
            "w76c-a-cookie-less-rename-back-collapses-to-a-modification-and-the-document-stays-put",
            !coalesced.iter().any(|ev| ev.kind == FsEventKind::Renamed)
                && coalesced.iter().any(|ev| ev.kind == FsEventKind::Modified && ev.path == a)
                && s.path == a
                && s.view == ConflictView::Clean
                && s.text == "A\n",
            format!("coalesced=[{}] path={} view={:?} events=[{}]", shown(&coalesced, &o.root), relp(&s.path, &o.root), s.view, short(&out, doc)),
        );
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }

    {
        let o = open_project("w76c-fixpoint-bound", false, &[("d/f.txt", "F\n"), ("u.txt", "U\n")]);
        let doc = open_doc(&o, "d/f.txt", None);
        let (d, e, x) = (o.root.join("d"), o.root.join("e"), o.root.join("x.txt"));
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(e.join("f.txt"), &x).unwrap();
        let mut evs: Vec<Ev> = (0..400)
            .map(|i| {
                let from = o.root.join(format!("m{i:03}.txt"));
                let to = o.root.join(format!("n{i:03}.txt"));
                std::fs::write(&from, "m\n").unwrap();
                std::fs::rename(&from, &to).unwrap();
                renamed(&from, &to)
            })
        .collect();
        evs.insert(200, renamed(&e.join("f.txt"), &x));
        evs.insert(50, renamed(&d, &e));
        let started = Instant::now();
        let out = seam::inject_batch(&o.app, o.p, &evs);
        let took = started.elapsed();
        let s = snap(&o.app, doc);
        let announced = out.iter().filter(|e| matches!(e, AppEvent::FileChanged { .. })).count();
        info(
            "w76c-402-renames-announcement-count",
            format!("events={} file_changed={announced} took={took:?}", out.len()),
        );
        check(
            failures,
            "w76c-402-renames-with-one-folder-then-file-chain-and-400-doc-less-renames-settle-in-bounded-time",
            s.path == x && s.view == ConflictView::Clean && s.text == "F\n" && !has_rescan(&out) && took < Duration::from_secs(2),
            format!("path={} view={:?} took={took:?} rescan={}", relp(&s.path, &o.root), s.view, has_rescan(&out)),
        );
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }

    {
        let o = open_project("w76c-docless-rename", false, &[("u.txt", "U\n"), ("d/v.txt", "V\n"), ("d/w.txt", "W\n")]);
        let _doc = open_doc(&o, "u.txt", None);
        let (from, to) = (o.root.join("d/v.txt"), o.root.join("d/z.txt"));
        std::fs::rename(&from, &to).unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&from, &to)]);
        let announced_file = out.iter().any(|e| matches!(e, AppEvent::FileChanged { path, .. } if *path == to));
        let (fd, fe) = (o.root.join("d"), o.root.join("e"));
        std::fs::rename(&fd, &fe).unwrap();
        let out2 = seam::inject_batch(&o.app, o.p, &[renamed(&fd, &fe)]);
        let announced_dir = out2.iter().any(|e| matches!(e, AppEvent::FileChanged { path, .. } if *path == fe));
        check(
            failures,
            "w76c-a-watcher-rename-naming-no-open-document-announces-filechanged-for-the-destination-file-and-folder",
            announced_file && announced_dir,
            format!("file_rename_events=[{out:?}] folder_rename_events=[{out2:?}]"),
        );
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }

    {
        let o = open_project("w76c-docless-rename-real", false, &[("u.txt", "U\n"), ("d/v.txt", "V\n")]);
        let _doc = open_doc(&o, "u.txt", None);
        let (from, to) = (o.root.join("d/v.txt"), o.root.join("d/z.txt"));
        let probe_created = write(&o.root, "d/created.txt", "c\n");
        std::fs::rename(&from, &to).unwrap();
        let before = Instant::now();
        let out = drain(&o.app, 1500);
        let created_announced = out.iter().any(|e| matches!(e, AppEvent::FileChanged { path, .. } if *path == probe_created));
        let batch_renamed = created_announced;
        let announced_to = out.iter().any(|e| matches!(e, AppEvent::FileChanged { path, .. } if *path == to));
        info(
            "w76c-docless-rename-real-watcher-timeline",
            format!("elapsed_before_drain={:?} events={}", before.elapsed(), out.iter().map(|e| format!("{e:?}")).collect::<Vec<_>>().join(" | ")),
        );
        check(
            failures,
            "w76c-a-real-watcher-rename-of-an-unopened-file-announces-filechanged-for-its-new-path-while-a-created-sibling-is-announced",
            batch_renamed && announced_to,
            format!("events=[{}]", out.iter().map(|e| format!("{e:?}")).collect::<Vec<_>>().join(" | ")),
        );
        let _ = o.app.close_project(o.p, DirtyPolicy::Discard);
    }
}

fn cookieless(failures: &mut Vec<String>) {
    fn deb(kind: EventKind, paths: &[&Path]) -> DebouncedEvent {
        let mut event = notify::Event::new(kind);
        for path in paths {
            event = event.add_path(path.to_path_buf());
        }
        DebouncedEvent { event, time: Instant::now() }
    }
    fn from_ev(paths: &[&Path]) -> DebouncedEvent {
        deb(EventKind::Modify(ModifyKind::Name(RenameMode::From)), paths)
    }
    fn to_ev(paths: &[&Path]) -> DebouncedEvent {
        deb(EventKind::Modify(ModifyKind::Name(RenameMode::To)), paths)
    }
    let fx = fixture("w76d-cookieless-table");
    let root = fx.root.clone();
    for name in ["a", "b", "c", "d", "x", "y"] {
        write(&root, &format!("{name}.txt"), "z\n");
    }
    let (a, b, c, d, x, y) = (root.join("a.txt"), root.join("b.txt"), root.join("c.txt"), root.join("d.txt"), root.join("x.txt"), root.join("y.txt"));
    let cases: Vec<(&str, Vec<DebouncedEvent>, usize, usize, usize)> = vec![
        ("1from-1to", vec![from_ev(&[&a]), to_ev(&[&b])], 0, 1, 1),
        ("2from-2to", vec![from_ev(&[&a]), from_ev(&[&c]), to_ev(&[&b]), to_ev(&[&d])], 0, 2, 2),
        ("2from-1to", vec![from_ev(&[&a]), from_ev(&[&c]), to_ev(&[&b])], 0, 2, 1),
        ("1from-2to", vec![from_ev(&[&a]), to_ev(&[&b]), to_ev(&[&d])], 0, 1, 2),
        (
            "mixed-cookie-and-cookieless",
            vec![
                {
                    let mut e = from_ev(&[&a]);
                    e.event = e.event.set_tracker(11);
                    e
                },
                {
                    let mut e = to_ev(&[&b]);
                    e.event = e.event.set_tracker(11);
                    e
                },
                from_ev(&[&x]),
                to_ev(&[&y]),
            ],
            1,
            1,
            1,
        ),
    ];
    let mut bad = Vec::new();
    let mut details = Vec::new();
    for (name, events, renamed_want, removed_want, created_want) in cases {
        let mut w = SeamWatcher::new(&root, &[]).expect("watcher");
        let _ = w.poll();
        let ev = w.convert_probe(events);
        let SeamWatchEvent::Batch(batch) = &ev else {
            bad.push(format!("{name}: {ev:?}"));
            continue;
        };
        let renamed_n = batch.iter().filter(|e| e.kind == SeamKind::Renamed).count();
        let removed_n = batch.iter().filter(|e| e.kind == SeamKind::Removed).count();
        let created_n = batch.iter().filter(|e| e.kind == SeamKind::Created).count();
        let joined = batch.iter().filter(|e| e.kind == SeamKind::Renamed).map(|e| format!("{}<-{}", relp(&e.path, &root), relp(e.old_path.as_deref().unwrap_or(&e.path), &root))).collect::<Vec<_>>();
        details.push(format!("{name}: renamed={renamed_n} [{joined:?}] removed={removed_n} created={created_n}"));
        if renamed_n != renamed_want || removed_n != removed_want || created_n != created_want {
            bad.push(name.to_string());
        }
    }
    check(
        failures,
        "w76d-cookie-less-halves-are-surfaced-as-removed-plus-created-and-never-joined-table",
        bad.is_empty(),
        format!("bad={bad:?} {}", details.join(" | ")),
    );

    let o = open_project("w76d-cookieless-e2e", false, &[("a.txt", "A\n"), ("b.txt", "B\n")]);
    let da = open_doc(&o, "a.txt", None);
    let db = open_doc(&o, "b.txt", None);
    let (a, b, m) = (o.root.join("a.txt"), o.root.join("b.txt"), o.root.join("moved.txt"));
    std::fs::rename(&a, o.base.join("gone.txt")).unwrap();
    std::fs::rename(&b, &m).unwrap();
    let mut w = SeamWatcher::new(&o.root, &[]).expect("watcher");
    let _ = w.poll();
    let ev = w.convert_probe(vec![from_ev(&[&a]), from_ev(&[&b]), to_ev(&[&m])]);
    let shape = match &ev {
        SeamWatchEvent::Batch(batch) => format!("Batch[{}]", batch.iter().map(|e| format!("{:?}:{}", e.kind, relp(&e.path, &o.root))).collect::<Vec<_>>().join(", ")),
        other => format!("{other:?}"),
    };
    let SeamWatchEvent::Batch(batch) = ev else { panic!("batch") };
    let converted: Vec<FsEvent> = batch
        .iter()
        .map(|e| FsEvent {
            kind: match e.kind {
                SeamKind::Created => FsEventKind::Created,
                SeamKind::Modified => FsEventKind::Modified,
                SeamKind::Removed => FsEventKind::Removed,
                SeamKind::Renamed => FsEventKind::Renamed,
            },
            path: e.path.clone(),
            old_path: e.old_path.clone(),
            cookie: e.cookie,
        })
        .collect();
    queue_fs(&o.app, o.p, &converted);
    let out = o.app.poll_events(Duration::from_millis(20));
    let echo = drain(&o.app, 900);
    let (sa, sb) = (snap(&o.app, da), snap(&o.app, db));
    let follow = o.app.follow_move(db, &m).map(|_| ()).map_err(|e| e.code);
    let sb2 = snap(&o.app, db);
    check(
        failures,
        "w76d-on-a-cookie-less-backend-a-moved-document-is-deletedondisk-with-the-destination-offered-and-follow-move-heals",
        shape.contains("Renamed") == false
            && sa.path == a
            && sa.view == ConflictView::DeletedOnDisk
            && sb.path == b
            && sb.view == ConflictView::DeletedOnDisk
            && last_candidates(&out, db).contains(&"moved.txt".to_string())
            && follow.is_ok()
            && sb2.path == m
            && sb2.view == ConflictView::Clean
            && sb2.text == "B\n"
            && !b.exists(),
        format!(
            "seam={shape} | a={} a_view={:?} b={} b_view={:?} b_candidates={:?} rescan={} follow={follow:?} after path={} view={:?} text={:?} disk_b={:?} events=[{}]",
            relp(&sa.path, &o.root),
            sa.view,
            relp(&sb.path, &o.root),
            sb.view,
            last_candidates(&out, db),
            has_rescan(&out),
            relp(&sb2.path, &o.root),
            sb2.view,
            sb2.text,
            b.exists(),
            short(&echo, db)
        ),
    );
}

fn jetbrains(failures: &mut Vec<String>) {
    {
        let o = open_project("w76e-jb-depth3", false, &[("a/b/c/f.txt", "V1\n")]);
        let f = o.root.join("a/b/c/f.txt");
        let doc = open_doc(&o, "a/b/c/f.txt", None);
        let (old, tmp) = (o.root.join("a/b/c/f.txt___jb_old___"), o.root.join("a/b/c/f.txt___jb_tmp___"));
        std::fs::rename(&f, &old).unwrap();
        std::fs::write(&tmp, "V2\n").unwrap();
        std::fs::rename(&tmp, &f).unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&f, &old), renamed(&tmp, &f)]);
        std::fs::remove_file(&old).unwrap();
        let out2 = seam::inject_batch(&o.app, o.p, &[removed(&old)]);
        let s = snap(&o.app, doc);
        check(
            failures,
            "w76e-jetbrains-safe-write-three-levels-deep-keeps-the-document-on-the-real-file",
            s.path == f && s.view == ConflictView::Clean && s.text == "V2\n" && reloads_in(&out, doc) == 1 && snap(&o.app, doc).view == ConflictView::Clean,
            format!("path={} view={:?} text={:?} old_exists={} events=[{}][{}]", relp(&s.path, &o.root), s.view, s.text, old.exists(), short(&out, doc), short(&out2, doc)),
        );
    }

    for (dir_shape, rel_dir) in [("d___jb_old___", "d___jb_old___"), (".jb_old___d", ".jb_old___d"), (".jb_oldd", ".jb_oldd")] {
        let o = open_project(&format!("w76e-jb-dir-{dir_shape}"), false, &[("d/f.txt", "V1\n")]);
        let f = o.root.join("d/f.txt");
        let doc = open_doc(&o, "d/f.txt", None);
        let held_dir = o.root.join(rel_dir);
        std::fs::rename(o.root.join("d"), &held_dir).unwrap();
        std::fs::create_dir_all(o.root.join("d")).unwrap();
        std::fs::write(&f, "V2\n").unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&o.root.join("d"), &held_dir), modified(&f)]);
        let s = snap(&o.app, doc);
        check(
            failures,
            &format!("w76e-a-directory-renamed-to-{dir_shape}-with-a-replacement-written-at-the-original-keeps-the-document-on-the-real-file"),
            s.path == f && s.view == ConflictView::Clean && s.text == "V2\n" && s.prompt == "none",
            format!("path={} view={:?} text={:?} prompt={} events=[{}]", relp(&s.path, &o.root), s.view, s.text, s.prompt, short(&out, doc)),
        );
    }

    {
        let o = open_project("w76e-jb-bare-dir", false, &[("f.txt", "V1\n")]);
        let f = o.root.join("f.txt");
        let doc = open_doc(&o, "f.txt", None);
        std::fs::create_dir_all(o.root.join(".jb_old")).unwrap();
        std::fs::rename(&f, o.root.join(".jb_old/f.txt")).unwrap();
        std::fs::write(&f, "V2\n").unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&f, &o.root.join(".jb_old/f.txt")), modified(&f)]);
        let s = snap(&o.app, doc);
        check(
            failures,
            "w76e-a-safe-write-through-a-bare-jb_old-directory-keeps-the-document-on-the-real-file",
            s.path == f && s.view == ConflictView::Clean && s.text == "V2\n",
            format!("path={} view={:?} text={:?} disk_f={:?} old_copy={:?} events=[{}]", relp(&s.path, &o.root), s.view, s.text, disk_text(&f), disk_text(&o.root.join(".jb_old/f.txt")), short(&out, doc)),
        );
    }

    {
        let o = open_project("w76e-false-positive-user-file", false, &[("notes___jb_tmp___", "N1\n")]);
        let from = o.root.join("notes___jb_tmp___");
        let to = o.root.join("notes.txt");
        let doc = open_doc(&o, "notes___jb_tmp___", None);
        std::fs::rename(&from, &to).unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&from, &to)]);
        let s = snap(&o.app, doc);
        check(
            failures,
            "w76e-a-user-file-literally-named-notes-jb-tmp-renamed-by-the-user-to-notes-txt-follows-its-rename",
            s.path == to && s.view == ConflictView::Clean && s.text == "N1\n",
            format!("path={} view={:?} text={:?} events=[{}]", relp(&s.path, &o.root), s.view, s.text, short(&out, doc)),
        );
    }

    {
        let o = open_project("w76e-false-positive-leftover-open", false, &[("f.txt", "V1\n"), ("f.txt___jb_old___", "V0\n")]);
        let f = o.root.join("f.txt");
        let stale = o.root.join("f.txt___jb_old___");
        let live = open_doc(&o, "f.txt", None);
        let old = open_doc(&o, "f.txt___jb_old___", None);
        let newer = o.root.join(format!("{}___jb_old___", "f.txt___jb_old___"));
        std::fs::rename(&stale, &newer).unwrap();
        std::fs::write(&stale, "V0b\n").unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&stale, &newer), modified(&stale)]);
        let (sl, so) = (snap(&o.app, live), snap(&o.app, old));
        check(
            failures,
            "w76e-a-safe-write-of-an-open-leftover-jb-old-file-keeps-it-on-the-real-leftover-and-the-live-document-untouched",
            so.path == stale && so.view == ConflictView::Clean && so.text == "V0b\n" && sl.path == f && sl.view == ConflictView::Clean && sl.text == "V1\n",
            format!("live path={} text={:?} view={:?} | old path={} text={:?} view={:?} events=[{}]", relp(&sl.path, &o.root), sl.text, sl.view, relp(&so.path, &o.root), so.text, so.view, short(&out, old)),
        );
    }

    {
        let o = open_project("w76e-jb-old-never-a-candidate", false, &[("f.txt", "V1\n"), ("f.txt___jb_old___", "V1\n")]);
        let f = o.root.join("f.txt");
        let doc = open_doc(&o, "f.txt", None);
        std::fs::remove_file(&f).unwrap();
        let out = drain(&o.app, 900);
        let s = snap(&o.app, doc);
        let follow = o.app.follow_move(doc, &o.root.join("f.txt___jb_old___")).map_err(|e| e.code);
        info(
            "w76e-jetbrains-old-never-a-candidate",
            format!("view={:?} prompt={} candidates={:?} follow={follow:?}", s.view, s.prompt, last_candidates(&out, doc)),
        );
        check(
            failures,
            "w76e-a-jetbrains-old-copy-is-never-offered-as-a-move-candidate-and-follow-refuses-it",
            s.view == ConflictView::DeletedOnDisk && !last_candidates(&out, doc).contains(&"f.txt___jb_old___".to_string()) && follow.is_err(),
            format!("view={:?} candidates={:?} follow={follow:?}", s.view, last_candidates(&out, doc)),
        );
    }
}

fn predicate_table(failures: &mut Vec<String>) {
    let held_want: Vec<(&str, &str, bool)> = vec![
        ("f.txt", "f.txt~", true),
        ("a/b/c/f.txt", "a/b/c/f.txt~", true),
        ("a/b/c/f.txt", "a/b/c/f.txt.swp", true),
        ("f.txt", ".f.txt.swp", true),
        ("f.txt", ".f.txt.swo", true),
        ("f.txt", ".f.txt.swx", true),
        ("f.txt", "#f.txt#", true),
        ("f.txt", ".#f.txt#", true),
        ("f.txt", "f.txt.bak", true),
        ("f.txt", "f.txt.bak~", true),
        ("f.txt", "f.txt.orig", true),
        ("f.txt", "f.txt.bak.1234567", true),
        ("f.txt", "f.txt.bak_2026-12-19T10:00:00+00:00", true),
        ("f.txt", "f.txt.~1~", true),
        ("f.txt", "f.txt.2026-12-19", true),
        ("f.txt", "f.txt___jb_old___", true),
        ("f.txt", "f.txt___jb_tmp___", true),
        ("f.txt", "x_20240101.txt", false),
        ("f.txt", "g.txt~", false),
        ("f.txt", "f.txt.tmp", false),
        ("f.txt", "f.txt.1", false),
        ("f.txt", "notes___jb_tmp___", false),
        ("f.txt", "f.txt.lock", false),
        ("f.txt", ".~lock.f.txt#", false),
        ("f.txt", ".f.txt.kate-swp", false),
        ("f.txt", ".v1.f.txt.swp", false),
        ("f.txt", "f.txt.2024", false),
    ];
    let mut held = Vec::new();
    let mut followed = Vec::new();
    let mut wrong = Vec::new();
    for (src, dest, want_held) in &held_want {
        let o = open_project(&format!("w76f-pred-{}-{}", src.replace('/', "_"), dest.replace('/', "_")), false, &[(src, "v1\n")]);
        let doc = open_doc(&o, src, None);
        let from = o.root.join(src);
        let to = o.root.join(dest);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::rename(&from, &to).unwrap();
        let out = seam::inject_batch(&o.app, o.p, &[renamed(&from, &to)]);
        let s = snap(&o.app, doc);
        let is_held = s.path == from;
        (if is_held { &mut held } else { &mut followed }).push(format!("{src}->{dest}"));
        if is_held != *want_held {
            wrong.push(format!("{src}->{dest}: held={is_held} view={:?} prompt={}", s.view, s.prompt));
        }
        let _ = out;
    }
    info("w76f-backup-predicate-rename-table", format!("held={held:?} followed={followed:?}"));
    check(
        failures,
        "w76f-backup-predicate-editor-backup-shapes-are-held-and-unrelated-names-follow",
        wrong.is_empty(),
        format!("wrong={wrong:?}"),
    );

    let dated: Vec<(&str, &str)> = vec![
        ("notes", "notes_20240101.md"),
        ("README", "README-2024-12-19.txt"),
        ("Dockerfile", "Dockerfile_20250101"),
        ("data", "data_1.json"),
        ("CHANGELOG", "CHANGELOG_2024.md"),
    ];
    let mut held_list = Vec::new();
    let mut followed_list = Vec::new();
    for (src, dest) in &dated {
        let o = open_project(&format!("w76f-dated-{}-{}", src, dest), false, &[(src, "v1\n")]);
        let doc = open_doc(&o, src, None);
        let from = o.root.join(src);
        let to = o.root.join(dest);
        std::fs::rename(&from, &to).unwrap();
        let _ = seam::inject_batch(&o.app, o.p, &[renamed(&from, &to)]);
        let s = snap(&o.app, doc);
        (if s.path == from { &mut held_list } else { &mut followed_list }).push(format!("{src}->{dest}"));
    }
    info("w76f-dated-renames-of-extension-less-files", format!("held={held_list:?} followed={followed_list:?}"));

    let copy_only: Vec<(&str, &str)> = vec![("f.txt~", "v0\n"), ("#f.txt#", "partial\n"), (".f.txt.swp", "swp\n"), ("f.txt.bak", "v0\n")];
    let o = open_project("w76f-copy-only-backups", false, &[("f.txt", "v1\n")]);
    let doc = open_doc(&o, "f.txt", None);
    let f = o.root.join("f.txt");
    let mut evs = Vec::new();
    for (rel, text) in &copy_only {
        let path = write(&o.root, rel, text);
        evs.push(created(&path));
    }
    std::fs::write(&f, "v2\n").unwrap();
    evs.push(modified(&f));
    for (rel, _) in &copy_only {
        if *rel != "f.txt.bak" {
            let path = o.root.join(rel);
            std::fs::remove_file(&path).unwrap();
            evs.push(removed(&path));
        }
    }
    let out = seam::inject_batch(&o.app, o.p, &evs);
    let s = snap(&o.app, doc);
    check(
        failures,
        "w76f-copy-style-editor-backups-swap-auto-save-and-bak-without-a-rename-reload-the-clean-document-and-offer-nothing",
        s.path == f && s.view == ConflictView::Clean && s.text == "v2\n" && offers_in(&out, doc) == 0 && !has_rescan(&out),
        format!("path={} view={:?} text={:?} events=[{}]", relp(&s.path, &o.root), s.view, s.text, short(&out, doc)),
    );

    {
        let o = open_project("w76f-emacs-backup-dir-candidate", false, &[("f.txt", "v1\n")]);
        let doc = open_doc(&o, "f.txt", None);
        let backup = write(&o.root, ".cache/backups/!root!proj!f.txt~", "v1\n");
        std::fs::remove_file(o.root.join("f.txt")).unwrap();
        let out = drain(&o.app, 900);
        let s = snap(&o.app, doc);
        info(
            "w76f-emacs-backup-directory-file-with-identical-bytes",
            format!("view={:?} candidates={:?}", s.view, last_candidates(&out, doc)),
        );
        let offered = last_candidates(&out, doc).iter().any(|c| c.ends_with("f.txt~"));
        let _ = backup;
        check(
            failures,
            "w76f-an-emacs-backup-directory-file-is-not-a-move-candidate",
            !offered,
            format!("view={:?} candidates={:?}", s.view, last_candidates(&out, doc)),
        );
    }
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let o = only.as_deref().unwrap_or("w76");
    let all = o == "w76" || o == "w76all";
    if all || o.contains("w76a") {
        stamp_window(failures);
        consent_reobserved(failures);
    }
    if all || o.contains("w76b") {
        between_chunks(failures, "reconcile");
        between_chunks(failures, "reopen-at-final-path");
        between_chunks(failures, "close");
        between_chunks(failures, "close-project");
        duplicate_candidates(failures);
        chunk_sweep(failures);
    }
    if all || o.contains("w76c") {
        fixpoint(failures);
    }
    if all || o.contains("w76d") {
        cookieless(failures);
    }
    if all || o.contains("w76e") {
        jetbrains(failures);
    }
    if all || o.contains("w76f") {
        predicate_table(failures);
    }
}
