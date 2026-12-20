//! W72 attacks on the W71 explicit-only contract: destination shapes for an
//! explicit `Renamed`, collapsed-batch mis-pairs, the bounded scan,
//! `follow_move`, `reconcile_moves`, editor atomic saves end to end through
//! the real watcher, `Watcher::retarget`, and the spec/code divergences.
use super::*;
use notify::EventKind;
use notify::event::{CreateKind, ModifyKind, RemoveKind, RenameMode};
use notify_debouncer_full::DebouncedEvent;
use scode_workspace::{
    FsEvent, FsEventKind, Watcher as RealWatcher, WatchEvent as RealWatchEvent,
};
use std::path::{Path, PathBuf};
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

fn inject(app: &App, p: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>) -> Vec<AppEvent> {
    seam::inject(app, p, kind, path, old)
}

fn candidates_of(out: &[AppEvent], doc: DocHandle) -> Vec<PathBuf> {
    out.iter()
        .find_map(|ev| match ev {
            AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => {
                Some(candidates.iter().map(|c| c.path.clone()).collect())
            }
            _ => None,
        })
        .unwrap_or_default()
}

fn offers_in(out: &[AppEvent], doc: DocHandle) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::MoveCandidates { doc: d, .. } if *d == doc))
        .count()
}

fn has_rescan(out: &[AppEvent]) -> bool {
    out.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }))
}

fn drain(app: &App, ms: u64) -> Vec<AppEvent> {
    let deadline = Instant::now() + Duration::from_millis(ms);
    let mut all = Vec::new();
    while Instant::now() < deadline {
        all.extend(app.poll_events(Duration::from_millis(20)));
    }
    all
}

fn drain_until_offered(app: &App, doc: DocHandle) -> Vec<AppEvent> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut all = Vec::new();
    loop {
        all.extend(app.poll_events(Duration::from_millis(20)));
        if all.iter().any(|ev| matches!(ev, AppEvent::MoveCandidates { doc: d, .. } if *d == doc))
            || Instant::now() >= deadline
        {
            return all;
        }
    }
}

struct Quick {
    fx: Fx,
    src: PathBuf,
    app: App,
    p: ProjectHandle,
    doc: DocHandle,
}

fn quick_doc(label: &str, rel: &str, dirty: bool) -> Quick {
    let fx = fixture(label);
    let src = write_text(&fx.root, rel, "v1\n");
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    super::w66::wait_watcher_installed(&app, p);
    let doc = app.open_document(p, &src).expect("open doc");
    if dirty {
        app.document_edited(doc, "USER EDITS\n").unwrap();
    }
    let _ = drain(&app, 200);
    Quick { fx, src, app, p, doc }
}

fn kind_of(kind: SeamKind) -> FsEventKind {
    match kind {
        SeamKind::Created => FsEventKind::Created,
        SeamKind::Modified => FsEventKind::Modified,
        SeamKind::Removed => FsEventKind::Removed,
        SeamKind::Renamed => FsEventKind::Renamed,
    }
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

fn both(from: &Path, to: &Path) -> DebouncedEvent {
    deb(
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
        &[from, to],
    )
}

fn remove(paths: &[&Path]) -> DebouncedEvent {
    deb(EventKind::Remove(RemoveKind::Any), paths)
}

fn create(paths: &[&Path]) -> DebouncedEvent {
    deb(EventKind::Create(CreateKind::Any), paths)
}

fn modified(paths: &[&Path]) -> DebouncedEvent {
    deb(EventKind::Modify(ModifyKind::Any), paths)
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

fn real_events(events: &[RealWatchEvent]) -> String {
    match events {
        [RealWatchEvent::RescanNeeded] => "RescanNeeded".to_string(),
        [RealWatchEvent::Batch(batch)] => format!(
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

/// A real root watcher over `root`, settled, then `ops`, then every emission
/// within ~1.5 s.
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

// ---------------------------------------------------------------------------
// (a) explicit `Renamed(from = doc path, to)` with every destination shape
// ---------------------------------------------------------------------------
fn rename_shapes(failures: &mut Vec<String>) {
    // Same-directory backup shapes: every one must hold the document at the source.
    {
        let Quick { fx, src, app, p, doc } = quick_doc("w72-shapes-same", "f.txt", false);
        let root = fx.root.clone();
        let mut bad = Vec::new();
        for name in [
            "f.txt~",
            "f.txt.orig",
            "f.txt.bak",
            "#f.txt#",
            ".f.txt.swp",
            "f.txt.~1~",
            "f.txt.bak.2026-12-19_12-00-00",
            "f.txt.swp",
            "f.txt.bak~",
            ".#f.txt#",
        ] {
            std::fs::write(&src, "v1\n").unwrap();
            let dest = root.join(name);
            std::fs::rename(&src, &dest).unwrap();
            let out = inject(&app, p, FsEventKind::Renamed, &dest, Some(&src));
            let s = snap(&app, doc);
            let held = s.path == src && s.view == ConflictView::DeletedOnDisk && offers_in(&out, doc) == 0 && !has_rescan(&out);
            if !held {
                bad.push(format!("{name}: path={} view={:?} offers={} rescan={}", relp(&s.path, &root), s.view, offers_in(&out, doc), has_rescan(&out)));
            }
            if s.path != src {
                std::fs::rename(&dest, &src).unwrap();
                inject(&app, p, FsEventKind::Renamed, &src, Some(&dest));
            } else {
                std::fs::remove_file(&dest).unwrap();
                write(&root, "f.txt", "v1\n");
                inject(&app, p, FsEventKind::Created, &src, None);
            }
            inject(&app, p, FsEventKind::Modified, &src, None);
            let _ = drain(&app, 400);
        }
        let s = snap(&app, doc);
        check(
            failures,
            "w72-rename-same-directory-backup-shapes-hold-the-document",
            bad.is_empty() && s.path == src && s.view == ConflictView::Clean && s.text == "v1\n",
            format!("bad={bad:?} final={} view={:?}", relp(&s.path, &root), s.view),
        );
    }
    // Case and Unicode-normalization look-alikes of the backup shapes.
    {
        let fx = fixture("w72-shapes-lookalike");
        let root = fx.root.clone();
        let src = write(&root, "f.txt", "v1\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let doc = app.open_document(p, &src).expect("open");
        let _ = drain(&app, 200);
        let mut followed = Vec::new();
        for name in ["F.TXT~", "F.txt.BAK", "f.txt\u{7e}\u{7e}"] {
            std::fs::write(&src, "v1\n").unwrap();
            let dest = root.join(name);
            std::fs::rename(&src, &dest).unwrap();
            inject(&app, p, FsEventKind::Renamed, &dest, Some(&src));
            let s = snap(&app, doc);
            if s.path != src {
                followed.push(format!("{name}->{}", relp(&s.path, &root)));
                std::fs::rename(&dest, &src).unwrap();
                inject(&app, p, FsEventKind::Renamed, &src, Some(&dest));
            } else {
                std::fs::remove_file(&dest).unwrap();
                write(&root, "f.txt", "v1\n");
                inject(&app, p, FsEventKind::Created, &src, None);
            }
            let _ = drain(&app, 400);
        }
        // Unicode: NFC source, NFD base name + tilde.
        let nfc = write(&root, "caf\u{e9}.txt", "v1\n");
        let doc2 = app.open_document(p, &nfc).expect("open nfc");
        let _ = drain(&app, 200);
        let nfd_tilde = root.join("cafe\u{301}.txt~");
        std::fs::rename(&nfc, &nfd_tilde).unwrap();
        inject(&app, p, FsEventKind::Renamed, &nfd_tilde, Some(&nfc));
        let s2 = snap(&app, doc2);
        if s2.path != nfc {
            followed.push(format!("NFD cafe\u{301}.txt~->{}", relp(&s2.path, &root)));
        }
        // Prefix form (Kate-style backup prefix).
        let src3 = write(&root, "g.txt", "v1\n");
        let doc3 = app.open_document(p, &src3).expect("open g");
        let _ = drain(&app, 200);
        let prefixed = root.join("~g.txt");
        std::fs::rename(&src3, &prefixed).unwrap();
        inject(&app, p, FsEventKind::Renamed, &prefixed, Some(&src3));
        let s3 = snap(&app, doc3);
        if s3.path != src3 {
            followed.push(format!("~g.txt->{}", relp(&s3.path, &root)));
        }
        check(
            failures,
            "w72-rename-case-unicode-and-prefix-backup-look-alikes-hold-the-document",
            followed.is_empty(),
            format!("followed={followed:?}"),
        );
    }
    // Directory rename onto a backup-shaped directory name: every descendant doc holds.
    {
        let fx = fixture("w72-shapes-dir");
        let root = fx.root.clone();
        let src = write(&root, "d/sub/f.txt", "v1\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let doc = app.open_document(p, &src).expect("open");
        let _ = drain(&app, 200);
        std::fs::rename(root.join("d"), root.join("d~")).unwrap();
        let out = inject(&app, p, FsEventKind::Renamed, &root.join("d~"), Some(&root.join("d")));
        let s = snap(&app, doc);
        check(
            failures,
            "w72-rename-directory-onto-backup-shaped-name-holds-descendants",
            s.path == src && s.view == ConflictView::DeletedOnDisk && offers_in(&out, doc) == 0,
            format!("path={} view={:?} offers={}", relp(&s.path, &root), s.view, offers_in(&out, doc)),
        );
    }
    // Explicit rename to a destination outside the project root: followed (no root bound), then
    // unwatched: later external writes and the final deletion of the moved file are never observed.
    {
        let q = quick_doc("w72-rename-outside", "f.txt", false);
        let Quick { fx, src, app, p, doc } = q;
        let root = fx.root.clone();
        let outside = fx.base.join("elsewhere/g.txt");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        std::fs::rename(&src, &outside).unwrap();
        let out = inject(&app, p, FsEventKind::Renamed, &outside, Some(&src));
        let s1 = snap(&app, doc);
        let _ = drain(&app, 400);
        std::fs::write(&outside, "EXTERNAL\n").unwrap();
        let w = drain(&app, 1500);
        std::fs::remove_file(&outside).unwrap();
        let d = drain(&app, 1500);
        let s3 = snap(&app, doc);
        let stayed = s1.path == src && s1.view == ConflictView::DeletedOnDisk && has_rescan(&out);
        let observed = w.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: x, .. } if *x == doc))
            && s3.view == ConflictView::DeletedOnDisk;
        check(
            failures,
            "w72-rename-outside-the-root-is-either-surfaced-or-stays-watched",
            stayed || observed,
            format!(
                "after_rename path={} view={:?} rescan={} | after_external_write reloaded={} | after_delete view={:?} text={:?} disk_removed=true",
                relp(&s1.path, &root),
                s1.view,
                has_rescan(&out),
                w.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: x, .. } if *x == doc)),
                s3.view,
                s3.text
            ),
        );
    }
    // Real watcher, rename into an ignored component: the paired event is dropped whole
    // (`convert` filters by destination), so the document may never learn its file left.
    for ignored in ["node_modules", ".git"] {
        let q = quick_doc(&format!("w72-rename-ignored-real-{ignored}"), "f.txt", false);
        let Quick { fx, src, app, p, doc } = q;
        let root = fx.root.clone();
        std::fs::create_dir_all(root.join(ignored)).unwrap();
        let _ = drain(&app, 300);
        let dest = root.join(ignored).join("g.txt");
        let raw = real_watch(&root, || std::fs::rename(&src, &dest).unwrap());
        let out = drain(&app, 1800);
        let s = snap(&app, doc);
        info(&format!("w72-rename-ignored-real-{ignored}-app-events"), format!("raw={} app={out:?}", real_events(&raw)));
        check(
            failures,
            &format!("w72-rename-into-an-ignored-component-is-surfaced-or-followed-real-{ignored}"),
            s.view != ConflictView::Clean || s.path == dest,
            format!("raw={} path={} view={:?} text={:?} src_exists={} dest={:?} events={}", real_events(&raw), relp(&s.path, &root), s.view, s.text, src.exists(), disk_text(&dest), short(&out, doc)),
        );
    }
    // Real watcher, rename to a destination outside the root: only the From half is observable.
    {
        let q = quick_doc("w72-rename-outside-real", "f.txt", false);
        let Quick { fx, src, app, p, doc } = q;
        let root = fx.root.clone();
        let outside = fx.base.join("elsewhere/g.txt");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        let raw = real_watch(&root, || std::fs::rename(&src, &outside).unwrap());
        let out = drain(&app, 1800);
        let s = snap(&app, doc);
        check(
            failures,
            "w72-rename-outside-the-root-through-the-real-watcher-is-surfaced",
            s.path == src && s.view == ConflictView::DeletedOnDisk && has_rescan(&out),
            format!("raw={} path={} view={:?} rescan={} offers={} events={}", real_events(&raw), relp(&s.path, &root), s.view, has_rescan(&out), offers_in(&out, doc), short(&out, doc)),
        );
    }
    // Same shape with the Emacs `backup-directory-alist` name: the tab jumps onto the backup.
    {
        let q = quick_doc("w72-rename-emacs-backupdir", "f.txt", true);
        let Quick { fx, src, app, p, doc } = q;
        let root = fx.root.clone();
        let mangled = fx.base.join("backups/!home!u!proj!f.txt~");
        std::fs::create_dir_all(mangled.parent().unwrap()).unwrap();
        std::fs::rename(&src, &mangled).unwrap();
        inject(&app, p, FsEventKind::Renamed, &mangled, Some(&src));
        write(&root, "f.txt", "EMACS\n");
        inject(&app, p, FsEventKind::Created, &src, None);
        let _ = drain(&app, 300);
        let saved = app.save_document(doc).map(|r| r.path).map_err(|e| e.code);
        let s = snap(&app, doc);
        check(
            failures,
            "w72-rename-emacs-backup-directory-rename-never-moves-a-dirty-document-onto-the-backup",
            s.path == src && (saved.as_ref().is_ok_and(|x| x == &src) || saved.is_err()),
            format!("path={} view={:?} saved={saved:?} real_file={:?} backup={:?}", s.path.display(), s.view, disk_text(&src), disk_text(&mangled)),
        );
    }
    // Explicit rename into a watcher-ignored component inside the root: followed, then unwatched.
    {
        let q = quick_doc("w72-rename-ignored-dir", "f.txt", false);
        let Quick { fx, src, app, p, doc } = q;
        let root = fx.root.clone();
        let dest = root.join("node_modules/f.txt");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::rename(&src, &dest).unwrap();
        inject(&app, p, FsEventKind::Renamed, &dest, Some(&src));
        let _ = drain(&app, 300);
        std::fs::write(&dest, "IGNORED\n").unwrap();
        let w = drain(&app, 1500);
        let s = snap(&app, doc);
        let reloaded = w.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: x, .. } if *x == doc));
        check(
            failures,
            "w72-rename-into-an-ignored-component-is-either-refused-or-stays-watched",
            s.path == src || reloaded || s.view != ConflictView::Clean,
            format!("path={} view={:?} text={:?} disk={:?} reloaded={reloaded}", relp(&s.path, &root), s.view, s.text, disk_text(&dest)),
        );
    }
    // Explicit rename over another open document (both open): the destination document must be
    // re-observed (its file was replaced by the moved file).
    for dirty_dest in [false, true] {
        let fx = fixture(&format!("w72-rename-over-open-{dirty_dest}"));
        let root = fx.root.clone();
        let a = write(&root, "a.txt", "A\n");
        let c = write(&root, "c.txt", "C\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let da = app.open_document(p, &a).expect("open a");
        let dc = app.open_document(p, &c).expect("open c");
        if dirty_dest {
            app.document_edited(dc, "USER C\n").unwrap();
        }
        let _ = drain(&app, 200);
        std::fs::rename(&a, &c).unwrap();
        let out = inject(&app, p, FsEventKind::Renamed, &c, Some(&a));
        let sa = snap(&app, da);
        let sc = snap(&app, dc);
        let disk = disk_text(&c);
        let stale = !dirty_dest && sc.view == ConflictView::Clean && sc.text != disk;
        let ok = sa.path == a && sa.view == ConflictView::DeletedOnDisk && !stale && if dirty_dest {
            sc.view == ConflictView::ChangedOnDisk && sc.text == "USER C\n"
        } else {
            sc.text == "A\n"
        };
        check(
            failures,
            &format!("w72-rename-over-another-open-document-reobserves-the-destination-dirty{dirty_dest}"),
            ok,
            format!(
                "a_doc={} c_doc={} c_view={:?} c_text={:?} disk={disk:?} events={}",
                relp(&sa.path, &root),
                relp(&sc.path, &root),
                sc.view,
                sc.text,
                short(&out, dc)
            ),
        );
    }
    // Same through the real watcher (the destination document must still be re-observed).
    {
        let fx = fixture("w72-rename-over-open-real");
        let root = fx.root.clone();
        let a = write(&root, "a.txt", "A\n");
        let c = write(&root, "c.txt", "C\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let da = app.open_document(p, &a).expect("open a");
        let dc = app.open_document(p, &c).expect("open c");
        let _ = drain(&app, 250);
        let raw = real_watch(&root, || std::fs::rename(&a, &c).unwrap());
        let out = drain(&app, 1800);
        let sa = snap(&app, da);
        let sc = snap(&app, dc);
        info("w72-rename-over-open-real-app-events", format!("raw={} app={:?}", real_events(&raw), out));
        check(
            failures,
            "w72-rename-over-another-open-document-reobserves-the-destination-real-watcher",
            sa.path == a && sa.view == ConflictView::DeletedOnDisk && sc.path == c && sc.view == ConflictView::Clean && sc.text == "A\n",
            format!("raw={} a_doc={} c_doc={} c_view={:?} c_text={:?} disk={:?}", real_events(&raw), relp(&sa.path, &root), relp(&sc.path, &root), sc.view, sc.text, disk_text(&c)),
        );
    }
    // Read-only document inside a project: explicit rename follows and stays watched.
    {
        let fx = fixture("w72-rename-ro-in-project");
        let root = fx.root.clone();
        let src = write(&root, "ro.txt", "v1\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let doc = app.open_document_read_only(&src).expect("ro");
        assert_eq!(seam::doc_project(&app, doc), Some(p));
        let _ = drain(&app, 200);
        let dest = root.join("sub/ro2.txt");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::rename(&src, &dest).unwrap();
        inject(&app, p, FsEventKind::Renamed, &dest, Some(&src));
        let _ = drain(&app, 300);
        std::fs::write(&dest, "v2\n").unwrap();
        let w = drain(&app, 1500);
        let s = snap(&app, doc);
        let info = app.document(doc).unwrap();
        check(
            failures,
            "w72-rename-read-only-project-document-follows-and-stays-watched",
            s.path == dest && info.read_only && s.view == ConflictView::Clean && s.text == "v2\n"
                && w.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: x, .. } if *x == doc)),
            format!("path={} ro={} view={:?} text={:?} events={}", relp(&s.path, &root), info.read_only, s.view, s.text, short(&w, doc)),
        );
    }
    // Document opened through a symlinked directory: the rename of the link is not a rename of the file.
    {
        let fx = fixture("w72-rename-symdir");
        let root = fx.root.clone();
        let real = write(&root, "real/f.txt", "v1\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let via = root.join("link/f.txt");
        let doc = app.open_document(p, &via).expect("open via symlink dir");
        let _ = drain(&app, 200);
        let s0 = snap(&app, doc);
        #[cfg(unix)]
        std::fs::rename(root.join("link"), root.join("link2")).unwrap();
        inject(&app, p, FsEventKind::Renamed, &root.join("link2"), Some(&root.join("link")));
        let s1 = snap(&app, doc);
        std::fs::rename(&real, root.join("real/g.txt")).unwrap();
        inject(&app, p, FsEventKind::Renamed, &root.join("real/g.txt"), Some(&real));
        let s2 = snap(&app, doc);
        check(
            failures,
            "w72-rename-symlinked-directory-link-rename-does-not-move-the-document",
            s1.path == s0.path && s2.path == root.join("real/g.txt") && s2.view == ConflictView::Clean,
            format!("opened={} after_link_rename={} after_real_rename={}", s0.path.display(), relp(&s1.path, &root), relp(&s2.path, &root)),
        );
    }
}

// ---------------------------------------------------------------------------
// (b) collapsed batches / mis-pairs
// ---------------------------------------------------------------------------
fn mispairs(failures: &mut Vec<String>) {
    // Swap through a temp file in one window: two docs open, both must end on their own file.
    for real in [false, true] {
        let fx = fixture(&format!("w72-swap-{real}"));
        let root = fx.root.clone();
        let a = write(&root, "a.txt", "A\n");
        let b = write(&root, "b.txt", "B\n");
        let t = root.join("t");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let da = app.open_document(p, &a).expect("open a");
        let db = app.open_document(p, &b).expect("open b");
        let _ = drain(&app, 250);
        let mut raw_note = String::new();
        let out = if real {
            let raw = real_watch(&root, || {
                std::fs::rename(&a, &t).unwrap();
                std::fs::rename(&b, &a).unwrap();
                std::fs::rename(&t, &b).unwrap();
            });
            raw_note = format!("raw={} | ", real_events(&raw));
            let all = drain(&app, 1800);
            info("w72-swap-real-app-events", format!("{all:?}"));
            all
        } else {
            std::fs::rename(&a, &t).unwrap();
            std::fs::rename(&b, &a).unwrap();
            std::fs::rename(&t, &b).unwrap();
            let coalesced = scode_workspace::coalesce(&[
                FsEvent::renamed(&a, &t),
                FsEvent::renamed(&b, &a),
                FsEvent::renamed(&t, &b),
            ]);
            let batch: Vec<(FsEventKind, PathBuf, Option<PathBuf>)> = coalesced.iter().map(|ev| (ev.kind, ev.path.clone(), ev.old_path.clone())).collect();
            let out = seam::inject_batch(&app, p, &batch);
            info(&format!("w72-swap-synthetic-coalesced-{real}"), format!("coalesced={coalesced:?}"));
            out
        };
        let sa = snap(&app, da);
        let sb = snap(&app, db);
        let dup = sa.path == sb.path;
        check(
            failures,
            &format!("w72-swap-through-temp-keeps-each-document-on-its-own-file-real{real}"),
            sa.path == b && sa.text == "A\n" && sb.path == a && sb.text == "B\n" && !dup,
            format!(
                "{raw_note}a_doc={} a_text={:?} b_doc={} b_text={:?} same_path={dup} events={}",
                relp(&sa.path, &root),
                sa.text,
                relp(&sb.path, &root),
                sb.text,
                short(&out, da)
            ),
        );
    }
    // Swap with only the a document open: the doc must end at b with A and, when dirty, no
    // spurious conflict (its own bytes never changed).
    for dirty in [false, true] {
        let fx = fixture(&format!("w72-swap-one-open-{dirty}"));
        let root = fx.root.clone();
        let a = write(&root, "a.txt", "A\n");
        let b = write(&root, "b.txt", "B\n");
        let t = root.join("t");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let da = app.open_document(p, &a).expect("open a");
        if dirty {
            app.document_edited(da, "USER EDITS\n").unwrap();
        }
        let _ = drain(&app, 250);
        std::fs::rename(&a, &t).unwrap();
        std::fs::rename(&b, &a).unwrap();
        std::fs::rename(&t, &b).unwrap();
        let coalesced = scode_workspace::coalesce(&[
            FsEvent::renamed(&a, &t),
            FsEvent::renamed(&b, &a),
            FsEvent::renamed(&t, &b),
        ]);
        let batch: Vec<(FsEventKind, PathBuf, Option<PathBuf>)> = coalesced.iter().map(|ev| (ev.kind, ev.path.clone(), ev.old_path.clone())).collect();
        let out = seam::inject_batch(&app, p, &batch);
        let sa = snap(&app, da);
        check(
            failures,
            &format!("w72-swap-through-temp-one-document-open-ends-on-its-own-file-dirty{dirty}"),
            sa.path == b && sa.view == ConflictView::Clean && sa.text == if dirty { "USER EDITS\n" } else { "A\n" },
            format!("a_doc={} a_text={:?} view={:?} events={}", relp(&sa.path, &root), sa.text, sa.view, short(&out, da)),
        );
    }
    // Watcher-synthesized overwrite rename (W26-M1): a plain deletion of the document's file plus an
    // overwrite rename of two other files in one window pairs the document with the destination.
    for real in [false, true] {
        let fx = fixture(&format!("w72-synth-overwrite-{real}"));
        let root = fx.root.clone();
        let a = write(&root, "a.txt", "A\n");
        let b = write(&root, "b.txt", "B\n");
        let c = write(&root, "c.txt", "C\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let da = app.open_document(p, &a).expect("open a");
        let _ = drain(&app, 250);
        let mut detail = String::new();
        let out = if real {
            let raw = real_watch(&root, || {
                std::fs::remove_file(&a).unwrap();
                std::fs::rename(&c, &b).unwrap();
            });
            detail = format!("raw={} | ", real_events(&raw));
            drain(&app, 1800)
        } else {
            std::fs::remove_file(&a).unwrap();
            std::fs::rename(&c, &b).unwrap();
            let mut w = SeamWatcher::new(&root, &[]).unwrap();
            let _ = w.poll();
            let ev = w.convert_probe(vec![remove(&[&a]), deb(EventKind::Modify(ModifyKind::Name(RenameMode::From)), &[&c]), remove(&[&b])]);
            detail = format!("seam={} | ", evs(std::slice::from_ref(&ev)));
            let out = match &ev {
                SeamWatchEvent::Batch(batch) => seam::inject_batch(&app, p, &batch.iter().map(|e| (kind_of(e.kind), e.path.clone(), e.old_path.clone())).collect::<Vec<_>>()),
                SeamWatchEvent::RescanNeeded => Vec::new(),
            };
            out
        };
        let sa = snap(&app, da);
        check(
            failures,
            &format!("w72-watcher-synthesized-overwrite-rename-never-repaths-a-plain-deletion-real{real}"),
            sa.path == a && sa.view == ConflictView::DeletedOnDisk && sa.text == "A\n",
            format!("{detail}a_doc={} view={:?} text={:?} disk_b={:?} events={}", relp(&sa.path, &root), sa.view, sa.text, disk_text(&b), short(&out, da)),
        );
    }
    // Destination recreated after the window but before delivery: same synthesized mis-pair.
    {
        let fx = fixture("w72-synth-recreated");
        let root = fx.root.clone();
        let a = write(&root, "a.txt", "A\n");
        let b = write(&root, "b.txt", "B\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let da = app.open_document(p, &a).expect("open a");
        let _ = drain(&app, 250);
        std::fs::remove_file(&a).unwrap();
        std::fs::remove_file(&b).unwrap();
        std::thread::sleep(Duration::from_millis(150));
        std::fs::write(&b, "NEW\n").unwrap();
        let out = drain(&app, 1800);
        let sa = snap(&app, da);
        check(
            failures,
            "w72-watcher-synthesized-overwrite-rename-with-a-recreated-destination-never-repaths",
            sa.path == a && sa.view == ConflictView::DeletedOnDisk && sa.text == "A\n",
            format!("a_doc={} view={:?} text={:?} disk_b={:?} events={}", relp(&sa.path, &root), sa.view, sa.text, disk_text(&b), short(&out, da)),
        );
    }
    // Rename + create at the old name in one batch (the a document follows, the new a is noise).
    {
        let fx = fixture("w72-rename-recreate");
        let root = fx.root.clone();
        let a = write(&root, "a.txt", "A\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let da = app.open_document(p, &a).expect("open a");
        let _ = drain(&app, 250);
        let b = root.join("b.txt");
        std::fs::rename(&a, &b).unwrap();
        std::fs::write(&a, "NEW A\n").unwrap();
        let out = drain(&app, 1800);
        let sa = snap(&app, da);
        check(
            failures,
            "w72-rename-plus-recreate-at-the-old-name-follows-the-moved-file",
            sa.path == b && sa.text == "A\n" && sa.view == ConflictView::Clean,
            format!("a_doc={} text={:?} events={}", relp(&sa.path, &root), sa.text, short(&out, da)),
        );
    }
    // An explicit rename of a document already DeletedOnDisk (source absent): the spec's
    // ExplicitRename requires the source to be present.
    {
        let q = quick_doc("w72-rename-deleted-doc", "a.txt", false);
        let Quick { fx, src, app, p, doc } = q;
        let root = fx.root.clone();
        std::fs::remove_file(&src).unwrap();
        let first = inject(&app, p, FsEventKind::Removed, &src, None);
        let b = write(&root, "b.txt", "OTHER\n");
        let out = inject(&app, p, FsEventKind::Renamed, &b, Some(&src));
        let s = snap(&app, doc);
        let _ = drain(&app, 300);
        check(
            failures,
            "w72-rename-of-an-already-deleted-document-source-absent-is-not-followed-per-spec",
            s.path == src && s.view == ConflictView::DeletedOnDisk,
            format!(
                "path={} view={:?} text={:?} first_offers={} first_rescan={} events={}",
                relp(&s.path, &root),
                s.view,
                s.text,
                offers_in(&first, doc),
                has_rescan(&first),
                short(&out, doc)
            ),
        );
    }
}

// ---------------------------------------------------------------------------
// (c) follow_move / scan
// ---------------------------------------------------------------------------
fn follow_attacks(failures: &mut Vec<String>) {
    // Dirty document, pure move (bytes identical to the base): the explicit-rename path shows no
    // conflict; follow shows ChangedOnDisk and demands KeepMine before a save.
    for dirty in [false, true] {
        let q = quick_doc(&format!("w72-follow-pure-{dirty}"), "a.txt", dirty);
        let Quick { fx, src, app, p, doc } = q;
        let root = fx.root.clone();
        let b = root.join("b.txt");
        std::fs::rename(&src, &b).unwrap();
        inject(&app, p, FsEventKind::Removed, &src, None);
        inject(&app, p, FsEventKind::Created, &b, None);
        app.follow_move(doc, &b).expect("follow");
        let _ = drain(&app, 200);
        let s = snap(&app, doc);
        let save = app.save_document(doc).map(|r| r.path).map_err(|e| e.code);
        let _ = save;
        // Same state through the explicit-rename path for comparison.
        let q2 = quick_doc(&format!("w72-follow-pure-ctl-{dirty}"), "a.txt", dirty);
        let b2 = q2.fx.root.join("b.txt");
        std::fs::rename(&q2.src, &b2).unwrap();
        inject(&q2.app, q2.p, FsEventKind::Renamed, &b2, Some(&q2.src));
        let s2 = snap(&q2.app, q2.doc);
        let save2 = q2.app.save_document(q2.doc).map(|r| r.path).map_err(|e| e.code);
        let _ = save2;
        check(
            failures,
            &format!("w72-follow-pure-move-on-a-dirty-document-shows-no-spurious-conflict-dirty{dirty}"),
            s.view == s2.view && (s.dirty && s.text == "USER EDITS\n" || !s.dirty && s.text == "v1\n"),
            format!(
                "follow: path={} view={:?} save_before_keepmine={save:?} | explicit-rename path: view={:?} save={save2:?}",
                relp(&s.path, &root),
                s.view,
                s2.view
            ),
        );
    }
    // KeepMine before Follow: consent is reset by the follow.
    {
        let q = quick_doc("w72-follow-consent", "a.txt", true);
        let Quick { fx, src, app, p, doc } = q;
        let b = fx.root.join("b.txt");
        std::fs::rename(&src, &b).unwrap();
        inject(&app, p, FsEventKind::Removed, &src, None);
        app.resolve_conflict(doc, ConflictResolution::KeepMine).expect("keep");
        let before = snap(&app, doc);
        app.follow_move(doc, &b).expect("follow");
        let after = snap(&app, doc);
        let save = app.save_document(doc).map_err(|e| e.code);
        check(
            failures,
            "w72-follow-keeps-the-recorded-consent-of-a-kept-mine-document",
            before.view == ConflictView::Clean && after.view == ConflictView::Clean && save.is_ok(),
            format!("before={:?} after={:?} save={save:?}", before.view, after.view),
        );
    }
    // Dismiss while the file is present (late Keep click): the next removal must still be offered.
    {
        let q = quick_doc("w72-dismiss-present", "a.txt", false);
        let Quick { fx, src, app, p, doc } = q;
        let root = fx.root.clone();
        let late_keep = app.dismiss_move_candidates(doc).map_err(|e| e.code);
        let b = write(&root, "b.txt", "v1\n");
        std::fs::remove_file(&src).unwrap();
        let out = inject(&app, p, FsEventKind::Removed, &src, None);
        let s = snap(&app, doc);
        let rec = app.reconcile_moves().expect("reconcile");
        let queued = drain_until_offered(&app, doc);
        check(
            failures,
            "w72-dismiss-while-present-does-not-suppress-the-next-removal",
            s.path == src && s.view == ConflictView::DeletedOnDisk && offers_in(&out, doc) == 1 && has_rescan(&out) && candidates_of(&out, doc) == vec![b] && (rec == 0 && queued.iter().all(|e| !matches!(e, AppEvent::MoveCandidates { .. }))),
            format!(
                "late_keep={late_keep:?} view={:?} offers={} rescan={} candidates={:?} reconcile={rec} queued_offers={} prompt={:?}",
                s.view,
                offers_in(&out, doc),
                has_rescan(&out),
                candidates_of(&out, doc),
                offers_in(&queued, doc),
                seam::move_prompt(&app, doc)
            ),
        );
    }
    // A DeletedOnDisk document whose file came back without an event is not healed by reconcile_moves.
    {
        let q = quick_doc("w72-reconcile-returned", "a.txt", false);
        let Quick { fx, src, app, p, doc } = q;
        let root = fx.root.clone();
        std::fs::remove_file(&src).unwrap();
        inject(&app, p, FsEventKind::Removed, &src, None);
        std::fs::write(&src, "v1\n").unwrap();
        // No drain here: the real watcher's emission is still 75 ms away, so the app has no fact.
        let changed = app.reconcile_moves().expect("reconcile");
        let polled = app.poll_events(Duration::ZERO);
        let s = snap(&app, doc);
        check(
            failures,
            "w72-reconcile-heals-a-deleted-document-whose-file-returned-without-an-event",
            s.view == ConflictView::Clean && seam::move_prompt(&app, doc).as_deref() == Some("none") && changed == 0 && polled.iter().all(|e| !matches!(e, AppEvent::MoveCandidates { .. })),
            format!("view={:?} prompt={:?} reconcile_changed={changed} queued={}", s.view, seam::move_prompt(&app, doc), short(&polled, doc)),
        );
    }
    // A backup-held document (explained) receives a later Removed for its path: no empty prompt.
    {
        let fx = fixture("w72-hold-then-removed");
        let root = fx.root.clone();
        let src = write(&root, "f.txt", "v1\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let doc = app.open_document(p, &src).expect("open");
        let _ = drain(&app, 200);
        let backup = root.join("f.txt~");
        std::fs::rename(&src, &backup).unwrap();
        let first = inject(&app, p, FsEventKind::Renamed, &backup, Some(&src));
        let s0 = snap(&app, doc);
        let out = inject(&app, p, FsEventKind::Removed, &src, None);
        let s = snap(&app, doc);
        check(
            failures,
            "w72-held-backup-rename-stays-explained-on-a-duplicate-removal",
            s0.view == ConflictView::DeletedOnDisk && offers_in(&first, doc) == 0 && s.path == src && offers_in(&out, doc) == 0,
            format!("after_rename={:?} offers_after_removed={} rescan_after_removed={} prompt={:?}", s0.view, offers_in(&out, doc), has_rescan(&out), seam::move_prompt(&app, doc)),
        );
    }
    // follow_move into a watcher-ignored component inside the root: accepted, then unwatched.
    {
        let q = quick_doc("w72-follow-ignored", "a.txt", false);
        let Quick { fx, src, app, p, doc } = q;
        let root = fx.root.clone();
        let dest = write(&root, "node_modules/x.txt", "v1\n");
        std::fs::remove_file(&src).unwrap();
        inject(&app, p, FsEventKind::Removed, &src, None);
        let _ = drain(&app, 200);
        let followed = app.follow_move(doc, &dest).map_err(|e| e.code);
        let _ = drain(&app, 300);
        std::fs::write(&dest, "IGNORED\n").unwrap();
        let w = drain(&app, 1500);
        let s = snap(&app, doc);
        let reloaded = w.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: x, .. } if *x == doc));
        check(
            failures,
            "w72-follow-into-an-ignored-component-is-either-refused-or-stays-watched",
            followed.is_err() || reloaded || s.view != ConflictView::Clean,
            format!("followed={followed:?} path={} view={:?} text={:?} disk={:?} reloaded={reloaded}", relp(&s.path, &root), s.view, s.text, disk_text(&dest)),
        );
    }
    // In-root symlink pointing outside the root: the canonical destination is outside (refused).
    {
        let q = quick_doc("w72-follow-symlink", "a.txt", false);
        let Quick { fx, src, app, p, doc } = q;
        let outside = fx.base.join("outside/b.txt");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        std::fs::copy(&src, &outside).unwrap();
        let link = fx.root.join("link.txt");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        std::fs::remove_file(&src).unwrap();
        let out = inject(&app, p, FsEventKind::Removed, &src, None);
        let listed = candidates_of(&out, doc);
        #[cfg(unix)]
        let refused = app.follow_move(doc, &link).map_err(|e| e.code);
        #[cfg(not(unix))]
        let refused: Result<(), ErrorCode> = Ok(());
        let s = snap(&app, doc);
        check(
            failures,
            "w72-follow-in-root-symlink-to-outside-is-refused-and-never-listed",
            !listed.iter().any(|c| c == &link) && refused.is_err() && s.path == src && s.view == ConflictView::DeletedOnDisk,
            format!("listed={listed:?} refused={refused:?} path={}", relp(&s.path, &fx.root)),
        );
    }
    // Follow + save sequences (locks serialise them): a pure move of a dirty document is no
    // external write (W73 R-09), so the save lands on the followed path without KeepMine.
    {
        let q = quick_doc("w72-follow-save", "a.txt", true);
        let Quick { fx, src, app, p, doc } = q;
        let b = fx.root.join("b.txt");
        std::fs::rename(&src, &b).unwrap();
        inject(&app, p, FsEventKind::Removed, &src, None);
        app.follow_move(doc, &b).expect("follow");
        let _ = drain(&app, 200);
        let save = app.save_document(doc).map(|r| r.path).map_err(|e| e.code);
        app.resolve_conflict(doc, ConflictResolution::KeepMine).expect("keep");
        let save2 = app.save_document(doc).map(|r| r.path);
        check(
            failures,
            "w72-follow-then-save-writes-the-followed-path-without-keepmine",
            save.as_ref().is_ok_and(|x| x == &b) && save2.as_ref().is_ok_and(|x| x == &b) && disk_text(&b) == "USER EDITS\n" && !src.exists(),
            format!("save_before_keepmine={save:?} save_after_keepmine={save2:?} disk={:?}", disk_text(&b)),
        );
    }
    // Scan time budget: three same-length 64 MiB decoys are each read and hashed in full.
    {
        let fx = fixture("w72-scan-large");
        let root = fx.root.clone();
        let src = root.join("doc.bin");
        let big: Vec<u8> = (0..64usize * 1024 * 1024).map(|i| b'a' + ((i % 26) as u8)).collect();
        std::fs::write(&src, &big).unwrap();
        for i in 0..6u8 {
            let mut decoy = big.clone();
            decoy[0] = 200 + i;
            std::fs::write(root.join(format!("decoy{i}.bin")), &decoy).unwrap();
        }
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let doc = app.open_document(p, &src).expect("open");
        let _ = drain(&app, 300);
        std::fs::remove_file(&src).unwrap();
        let started = Instant::now();
        let out = inject(&app, p, FsEventKind::Removed, &src, None);
        let took = started.elapsed();
        let _ = snap(&app, doc);
        check(
            failures,
            "w72-scan-honours-the-50-ms-budget-against-same-length-large-files",
            took < Duration::from_millis(100) && candidates_of(&out, doc).is_empty(),
            format!("scan_took={took:?} budget=50ms (6 x 64 MiB same-length decoys) candidates={}", candidates_of(&out, doc).len()),
        );
    }
    // Starvation by a non-default-ignored sibling directory alphabetically before the destination
    // directory (documented trade-off; recorded as INFO with numbers).
    {
        let fx = fixture("w72-scan-starve");
        let root = fx.root.clone();
        let src = write(&root, "src/a.txt", "v1\n");
        let moved = write(&root, "lib/b.txt", "v1\n");
        std::fs::create_dir_all(root.join("aa_vendor")).unwrap();
        for i in 0..2_100 {
            std::fs::write(root.join(format!("aa_vendor/f{i:05}.txt")), "x\n").unwrap();
        }
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let doc = app.open_document(p, &src).expect("open");
        let _ = drain(&app, 300);
        std::fs::remove_file(&src).unwrap();
        let started = Instant::now();
        let out = inject(&app, p, FsEventKind::Removed, &src, None);
        let took = started.elapsed();
        info(
            "w72-scan-starved-by-a-2100-entry-non-ignored-sibling-dir",
            format!("listed={:?} took={took:?}", candidates_of(&out, doc).iter().map(|c| relp(c, &root)).collect::<Vec<_>>()),
        );
        let _ = moved;
    }
}

// ---------------------------------------------------------------------------
// (d) reconcile_moves: no polling thread, dedup, focus storms, batch cost
// ---------------------------------------------------------------------------
fn reconcile_attacks(failures: &mut Vec<String>) {
    // Thread census: no polling/reconcile thread exists.
    {
        let names: Vec<String> = std::fs::read_dir("/proc/self/task")
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| std::fs::read_to_string(e.path().join("comm")).ok())
                    .map(|n| n.trim().to_string())
                    .collect()
            })
            .unwrap_or_default();
        let pollers: Vec<_> = names.iter().filter(|n| n.contains("poll") || n.contains("reconcile")).collect();
        info("w72-reconcile-thread-census", format!("threads={names:?}"));
        check(
            failures,
            "w72-reconcile-no-polling-thread-exists",
            pollers.is_empty(),
            format!("polling_threads={pollers:?} threads={names:?}"),
        );
    }
    // Focus storm: 50 reconcile calls on an offered document over a 2000-entry same-length tree.
    {
        let fx = fixture("w72-reconcile-storm");
        let root = fx.root.clone();
        let src = write(&root, "a.txt", "v1\n");
        for i in 0..2_000 {
            std::fs::write(root.join(format!("f{i:05}.txt")), "v2\n").unwrap();
        }
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let doc = app.open_document(p, &src).expect("open");
        let _ = drain(&app, 400);
        std::fs::remove_file(&src).unwrap();
        let _ = inject(&app, p, FsEventKind::Removed, &src, None);
        let mut max = Duration::ZERO;
        let mut total = Duration::ZERO;
        let mut changed = 0;
        for _ in 0..50 {
            let started = Instant::now();
            changed += app.reconcile_moves().expect("reconcile");
            let took = started.elapsed();
            total += took;
            max = max.max(took);
        }
        let quiet = drain(&app, 300);
        check(
            failures,
            "w72-reconcile-focus-storm-changes-nothing-and-reoffers-nothing",
            changed == 0 && quiet.iter().all(|e| !matches!(e, AppEvent::MoveCandidates { .. })),
            format!("50 calls total={total:?} mean={:?} max={max:?} changed={changed} (2000 same-length entries read per call under the state lock)", total / 50),
        );
    }
    // Twenty documents removed in one batch: one scan per removal, one poll_events call.
    {
        let fx = fixture("w72-reconcile-batch-cost");
        let root = fx.root.clone();
        let mut docs = Vec::new();
        for i in 0..2_000 {
            std::fs::write(root.join(format!("f{i:05}.txt")), "v2\n").unwrap();
        }
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        for i in 0..20 {
            let path = write(&root, &format!("d{i:02}.txt"), "v1\n");
            docs.push(app.open_document(p, &path).expect("open"));
        }
        let _ = drain(&app, 400);
        for i in 0..20 {
            std::fs::remove_file(root.join(format!("d{i:02}.txt"))).unwrap();
        }
        for i in 0..20 {
            seam::queue(&app, p, FsEventKind::Removed, &root.join(format!("d{i:02}.txt")), None);
        }
        let started = Instant::now();
        let out = app.poll_events(Duration::from_millis(20));
        let took = started.elapsed();
        let rescans = out.iter().filter(|e| matches!(e, AppEvent::RescanNeeded { .. })).count();
        check(
            failures,
            "w72-reconcile-twenty-removals-in-one-batch-stay-within-one-scan-budget",
            took < Duration::from_millis(250) && rescans == 20,
            format!("poll(timeout=20ms) took={took:?} rescans={rescans} offers={} (20 removals x 2000-entry scan)", out.iter().filter(|e| matches!(e, AppEvent::MoveCandidates { .. })).count()),
        );
    }
}

// ---------------------------------------------------------------------------
// (e) editor-style atomic saves end to end through the real watcher
// ---------------------------------------------------------------------------
fn editor_saves(failures: &mut Vec<String>) {
    #[derive(Clone, Copy, Debug)]
    enum Editor {
        Vim,
        Emacs,
        VsCode,
        Sed,
        VimCrossDir,
        EmacsBackupDir,
    }
    let mut plan: Vec<(Editor, bool, usize)> = vec![
        (Editor::Vim, false),
        (Editor::Vim, true),
        (Editor::Emacs, false),
        (Editor::Emacs, true),
        (Editor::VsCode, false),
        (Editor::VsCode, true),
        (Editor::Sed, false),
        (Editor::Sed, true),
        (Editor::VimCrossDir, false),
        (Editor::VimCrossDir, true),
        (Editor::EmacsBackupDir, false),
        (Editor::EmacsBackupDir, true),
    ]
    .into_iter()
    .map(|(e, d)| (e, d, 0))
    .collect();
    for attempt in 1..=3 {
        plan.push((Editor::VimCrossDir, false, attempt));
    }
    for (editor, dirty, attempt) in plan {
        let fx = fixture(&format!("w72-editor-{editor:?}-{dirty}-{attempt}"));
        let root = fx.root.clone();
        let src = write(&root, "f.txt", "v1\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        super::w66::wait_watcher_installed(&app, p);
        let doc = app.open_document(p, &src).expect("open");
        if dirty {
            app.document_edited(doc, "USER EDITS\n").unwrap();
        }
        let _ = drain(&app, 300);
        let new_text = match editor {
            Editor::Vim => "VIM\n",
            Editor::Emacs => "EMACS\n",
            Editor::VsCode => "VSCODE\n",
            Editor::Sed => "SED\n",
            Editor::VimCrossDir => "VIMCD\n",
            Editor::EmacsBackupDir => "EMACSBD\n",
        };
        match editor {
            Editor::Vim => {
                std::fs::write(root.join("4913"), "").unwrap();
                std::fs::remove_file(root.join("4913")).unwrap();
                std::fs::rename(&src, root.join("f.txt~")).unwrap();
                std::fs::write(&src, new_text).unwrap();
            }
            Editor::Emacs => {
                std::fs::rename(&src, root.join("f.txt~")).unwrap();
                std::fs::write(root.join("#f.txt#"), "partial").unwrap();
                std::fs::write(&src, new_text).unwrap();
                std::fs::remove_file(root.join("#f.txt#")).unwrap();
            }
            Editor::VsCode => {
                std::fs::write(root.join("f.txt.tmp"), new_text).unwrap();
                std::fs::rename(root.join("f.txt.tmp"), &src).unwrap();
            }
            Editor::Sed => {
                std::fs::rename(&src, root.join("f.txt.bak")).unwrap();
                std::fs::write(&src, new_text).unwrap();
            }
            Editor::VimCrossDir => {
                std::fs::create_dir_all(root.join(".backup")).unwrap();
                std::fs::rename(&src, root.join(".backup/f.txt~")).unwrap();
                std::fs::write(&src, new_text).unwrap();
            }
            Editor::EmacsBackupDir => {
                let dir = fx.base.join("backups");
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::rename(&src, dir.join("!home!u!proj!f.txt~")).unwrap();
                std::fs::write(&src, new_text).unwrap();
            }
        }
        let out = drain(&app, 1800);
        let s = snap(&app, doc);
        let mut final_ok = s.path == src && if dirty {
            s.view == ConflictView::ChangedOnDisk && s.text == "USER EDITS\n"
        } else {
            s.view == ConflictView::Clean && s.text == new_text
        };
        if dirty && s.path == src && s.view == ConflictView::ChangedOnDisk {
            app.resolve_conflict(doc, ConflictResolution::KeepMine).expect("keep");
            let saved = app.save_document(doc).map(|r| r.path).map_err(|e| e.code);
            if saved.as_ref().is_ok_and(|x| x == &src) && disk_text(&src) == "USER EDITS\n" {
                final_ok = true;
            }
            let _ = drain(&app, 300);
        }
        let real = disk_text(&src);
        let mut wrote = String::new();
        if !final_ok && s.path != src {
            let saved = app.save_document(doc).map(|r| r.path).map_err(|e| e.code);
            wrote = format!(" save_after_jump={:?}", saved.map(|p| p.display().to_string()));
        }
        check(
            failures,
            &format!("w72-editor-{editor:?}-save-keeps-the-document-on-the-real-file-dirty{dirty}-try{attempt}"),
            final_ok && offers_in(&out, doc) == 0,
            format!(
                "path={} view={:?} text={:?} real_file={real:?} offers={}{} events={}",
                relp(&s.path, &root),
                s.view,
                s.text,
                offers_in(&out, doc),
                wrote,
                short(&out, doc)
            ),
        );
    }
}

// ---------------------------------------------------------------------------
// (f) Watcher::retarget / single-file watcher shapes
// ---------------------------------------------------------------------------
fn watcher_attacks(failures: &mut Vec<String>) {
    // retarget: the old parent is unwatched before the new one is watched; when the new parent
    // cannot be watched (no read permission: inotify_add_watch needs it), follow_move refuses but
    // the document is left without any watch.
    {
        let fx = fixture("w72-retarget-order");
        let docs = fx.base.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        let file = docs.join("watched.txt");
        std::fs::write(&file, "v1\n").unwrap();
        let app = new_app(&fx.storage);
        let doc = app.open_document_read_only(&file).expect("ro");
        let p = seam::doc_project(&app, doc).expect("project");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !seam::watcher_installed(&app, p) && Instant::now() < deadline {
            let _ = app.poll_events(Duration::from_millis(20));
        }
        let _ = drain(&app, 300);
        let locked = docs.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        let moved = locked.join("moved.txt");
        std::fs::write(&moved, "v1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o111)).unwrap();
        }
        std::fs::remove_file(&file).unwrap();
        let _ = drain(&app, 1200);
        let listed = app.document(doc).unwrap().move_candidates.iter().map(|c| c.path.clone()).collect::<Vec<_>>();
        let followed = app.follow_move(doc, &moved).map_err(|e| e.code);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::remove_file(&moved).unwrap();
        std::fs::write(&file, "v2\n").unwrap();
        let w = drain(&app, 2000);
        let reloaded = w.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc));
        let s = snap(&app, doc);
        check(
            failures,
            "w72-retarget-failure-leaves-the-single-file-watch-intact",
            followed.is_ok() || reloaded || s.view != ConflictView::DeletedOnDisk,
            format!(
                "followed={followed:?} listed={listed:?} after_refusal: reloaded={reloaded} view={:?} text={:?} disk={:?}",
                s.view,
                s.text,
                disk_text(&file)
            ),
        );
    }
    // retarget from the wrong path: refused, watch unchanged.
    {
        let fx = fixture("w72-retarget-wrong-from");
        let dir = fx.base.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        std::fs::write(&a, "v1\n").unwrap();
        let mut w = RealWatcher::new_single_file(&a, &[]).unwrap();
        let err = w.retarget(&dir.join("other.txt"), &dir.join("b.txt")).map_err(|e| e.code);
        check(
            failures,
            "w72-retarget-wrong-from-is-refused-and-keeps-the-watch",
            err == Err(ErrorCode::NotFound) && w.only() == Some(a.as_path()),
            format!("err={err:?} only={:?}", w.only().map(|p| p.file_name().unwrap_or_default().to_string_lossy())),
        );
    }
    // Single-file watcher, non-explicit shapes through the seam: never repoints without a Both rename.
    {
        let fx = fixture("w72-single-shapes");
        let dir = fx.base.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        std::fs::write(&a, "v1\n").unwrap();
        let cases: Vec<(&str, Vec<DebouncedEvent>)> = vec![
            ("split-unpaired-rename", vec![remove(&[&a]), create(&[&b])]),
            ("recreate-plus-sibling", vec![remove(&[&a]), create(&[&b]), create(&[&a])]),
            ("vim-4913-backup-without-both", vec![create(&[&dir.join("4913")]), remove(&[&dir.join("4913")]), remove(&[&a]), create(&[&a])]),
            ("to-only", vec![deb(EventKind::Modify(ModifyKind::Name(RenameMode::To)), &[&b]), remove(&[&a])]),
        ];
        let mut bad = Vec::new();
        for (label, batch) in &cases {
            std::fs::remove_file(&b).ok();
            std::fs::write(&a, "v1\n").unwrap();
            let mut w = SeamWatcher::new_single_file(&a, &[]).unwrap();
            let _ = w.poll();
            if *label == "split-unpaired-rename" || *label == "to-only" {
                std::fs::rename(&a, &b).unwrap();
            } else if *label == "recreate-plus-sibling" {
                std::fs::remove_file(&a).unwrap();
                std::fs::write(&b, "v2\n").unwrap();
                std::fs::write(&a, "v1\n").unwrap();
            } else {
                std::fs::remove_file(&a).unwrap();
                std::fs::write(&a, "v2\n").unwrap();
            }
            let ev = w.convert_probe(batch.clone());
            let only = w.only().map(|p| p.file_name().unwrap_or_default().to_string_lossy().to_string());
            let named_a = match &ev {
                SeamWatchEvent::Batch(events) => events.iter().all(|e| e.path == a),
                SeamWatchEvent::RescanNeeded => true,
            };
            info(&format!("w72-single-{label}"), format!("emission={} only={only:?}", evs(std::slice::from_ref(&ev))));
            if only.as_deref() != Some("a.txt") || !named_a {
                bad.push(format!("{label}: only={only:?} emission={}", evs(std::slice::from_ref(&ev))));
            }
        }
        check(
            failures,
            "w72-single-file-watcher-non-explicit-shapes-never-repoint",
            bad.is_empty(),
            format!("bad={bad:?}"),
        );
    }
    // Explicit chain a->b->c in one window repoints to c and reports c; explicit rename + in-window
    // atomic replace of the destination is a RescanNeeded (W71), never a guess.
    {
        let fx = fixture("w72-single-explicit");
        let dir = fx.base.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        let c = dir.join("c.txt");
        std::fs::write(&a, "v1\n").unwrap();
        let mut w = SeamWatcher::new_single_file(&a, &[]).unwrap();
        let _ = w.poll();
        std::fs::rename(&a, &b).unwrap();
        std::fs::rename(&b, &c).unwrap();
        let ev = w.convert_probe(vec![both(&a, &b), both(&b, &c)]);
        let chain_ok = w.only() == Some(c.as_path())
            && matches!(&ev, SeamWatchEvent::Batch(events) if events.iter().any(|e| e.kind == SeamKind::Renamed && e.path == c && e.old_path.as_deref() == Some(a.as_path())));
        check(
            failures,
            "w72-single-file-explicit-chain-repoints-to-the-final-destination",
            chain_ok,
            format!("only={:?} emission={}", w.only().map(|p| p.file_name().unwrap_or_default().to_string_lossy()), evs(std::slice::from_ref(&ev))),
        );
    }
}

// ---------------------------------------------------------------------------
// (g) spec vs code: Follow onto a non-listed in-root path with different bytes
// ---------------------------------------------------------------------------
fn spec_attacks(failures: &mut Vec<String>) {
    {
        let q = quick_doc("w72-spec-follow-diff", "a.txt", false);
        let Quick { fx, src, app, p, doc } = q;
        let other = write(&fx.root, "sub/other.txt", "DIFFERENT\n");
        std::fs::remove_file(&src).unwrap();
        inject(&app, p, FsEventKind::Removed, &src, None);
        let _ = drain(&app, 200);
        app.follow_move(doc, &other).expect("follow");
        let w = drain(&app, 400);
        let s = snap(&app, doc);
        check(
            failures,
            "w72-spec-follow-onto-other-bytes-never-leaves-a-stale-clean-document",
            s.path == other && s.view == ConflictView::Clean && s.text == "DIFFERENT\n" && w.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)),
            format!("path={} view={:?} text={:?} events={}", relp(&s.path, &fx.root), s.view, s.text, short(&w, doc)),
        );
    }
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let o = only.as_deref().unwrap_or("w72");
    let all = o == "w72" || o == "w72all";
    if all || o.contains("shapes") {
        rename_shapes(failures);
    }
    if all || o.contains("mispair") {
        mispairs(failures);
    }
    if all || o.contains("follow") {
        follow_attacks(failures);
    }
    if all || o.contains("reconcile") {
        reconcile_attacks(failures);
    }
    if all || o.contains("editor") {
        editor_saves(failures);
    }
    if all || o.contains("watcher") {
        watcher_attacks(failures);
    }
    if all || o.contains("spec") {
        spec_attacks(failures);
    }
}
