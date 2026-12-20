use super::*;
use scode_workspace::{
    BoundedDirListing, DirEntry, FileBytes, FileSystem, FsEventKind, LocalFs, Metadata,
    WriteOptions, WriteReport,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn inject_out(app: &App, p: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>) -> Vec<AppEvent> {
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

fn flags_of(out: &[AppEvent], doc: DocHandle) -> Vec<bool> {
    out.iter()
        .find_map(|ev| match ev {
            AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => {
                Some(candidates.iter().map(|c| c.is_dir_parent_same).collect())
            }
            _ => None,
        })
        .unwrap_or_default()
}

fn has_rescan(out: &[AppEvent]) -> bool {
    out.iter()
        .any(|e| matches!(e, AppEvent::RescanNeeded { .. }))
}

/// Drains queued events (from `reconcile_moves` / `follow_move`) until a
/// `MoveCandidates` for `doc` shows up or the deadline passes.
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

fn drain(app: &App, ms: u64) -> Vec<AppEvent> {
    let deadline = Instant::now() + Duration::from_millis(ms);
    let mut all = Vec::new();
    while Instant::now() < deadline {
        all.extend(app.poll_events(Duration::from_millis(20)));
    }
    all
}

fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

fn quick_doc(label: &str, rel: &str, dirty: bool) -> (Fx, PathBuf, App, ProjectHandle, DocHandle) {
    let fx = fixture(label);
    let src = write_text(&fx.root, rel, "v1\n");
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    super::w66::wait_watcher_installed(&app, p);
    let doc = app.open_document(p, &src).expect("open doc");
    if dirty {
        app.document_edited(doc, "USER EDITS\n").unwrap();
    }
    (fx, src, app, p, doc)
}

fn follow_attacks(failures: &mut Vec<String>) {
    // W66 decoy-with-real-move shape, recovery: both same-content files are
    // candidates (W66-08 trade-off), the user follows the real one.
    {
        let fx = fixture("w71-follow-decoy-move");
        let src = write_text(&fx.root, "a.txt", "secret\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &src).expect("open");
        let decoy = write_text(&fx.root, "decoy/identical.txt", "secret\n");
        let dest = fx.root.join("b.txt");
        std::fs::rename(&src, &dest).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None);
        inject_out(&app, p, FsEventKind::Created, &decoy, None);
        inject_out(&app, p, FsEventKind::Created, &dest, None);
        let listed = candidates_of(&out, doc);
        let flags = flags_of(&out, doc);
        app.follow_move(doc, &dest).expect("follow the real destination");
        let info = app.document(doc).expect("info");
        check(
            failures,
            "w71-follow-after-decoy-with-real-move-recovers-the-real-destination",
            listed == vec![dest.clone(), decoy.clone()] && flags == vec![true, false]
                && info.path == dest && info.conflict == ConflictView::Clean
                && app.document_text(doc).unwrap_or_default() == "secret\n"
                && disk_text(&decoy) == "secret\n",
            format!("listed={listed:?} flags={flags:?} path={} view={:?}", relp(&info.path, &fx.root), info.conflict),
        );
    }
    // Encoding observed before the rename survives the explicit follow.
    {
        let fx = fixture("w71-follow-enc");
        let src = write_text(&fx.root, "a.txt", "h\u{00e9}llo\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &src).expect("open");
        std::fs::write(&src, utf16le_bom("h\u{00e9}llo\n")).unwrap();
        inject_out(&app, p, FsEventKind::Modified, &src, None);
        let dest = fx.root.join("b.txt");
        std::fs::rename(&src, &dest).unwrap();
        inject_out(&app, p, FsEventKind::Removed, &src, None);
        inject_out(&app, p, FsEventKind::Created, &dest, None);
        app.follow_move(doc, &dest).expect("follow");
        let info = app.document(doc).expect("info");
        let enc = seam::encoding(&app, doc).map(|e| e.0);
        check(
            failures,
            "w71-follow-after-observed-encoding-change-keeps-the-observed-encoding",
            enc == Some(scode_workspace::Encoding::Utf16Le) && info.path == dest && info.conflict == ConflictView::Clean && app.document_text(doc).unwrap_or_default() == "h\u{00e9}llo\n",
            format!("enc={enc:?} path={} view={:?}", relp(&info.path, &fx.root), info.conflict),
        );
    }
    // Saved-then-moved: the saved bytes are the identity; the old-content decoy is not a candidate.
    {
        let fx = fixture("w71-follow-save-move");
        let src = write_text(&fx.root, "a.txt", "v1\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &src).expect("open");
        app.document_edited(doc, "SAVED EDIT\n").unwrap();
        app.save_document(doc).expect("save");
        let decoy = write_text(&fx.root, "decoy/old.txt", "v1\n");
        let dest = fx.root.join("other/b.txt");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::rename(&src, &dest).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None);
        inject_out(&app, p, FsEventKind::Created, &decoy, None);
        inject_out(&app, p, FsEventKind::Created, &dest, None);
        let listed = candidates_of(&out, doc);
        app.follow_move(doc, &dest).expect("follow");
        let info = app.document(doc).expect("info");
        check(
            failures,
            "w71-follow-after-edit-save-recovers-the-saved-file-not-the-old-decoy",
            listed == vec![dest.clone()] && info.path == dest && info.conflict == ConflictView::Clean && app.document_text(doc).unwrap_or_default() == "SAVED EDIT\n",
            format!("listed={listed:?} path={} view={:?}", relp(&info.path, &fx.root), info.conflict),
        );
    }
    // W64 shape: genuine unpaired rename after a backup-shaped rename.
    {
        let (fx, src, app, p, doc) = quick_doc("w71-follow-after-backup", "d/f.txt", false);
        let root = fx.root.clone();
        let backup = root.join("d/f.txt~");
        std::fs::rename(&src, &backup).unwrap();
        inject_out(&app, p, FsEventKind::Renamed, &backup, Some(&src));
        assert_eq!(app.document(doc).unwrap().conflict, ConflictView::DeletedOnDisk);
        std::fs::rename(&backup, &src).unwrap();
        let moved = root.join("g/f.txt");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::rename(&src, &moved).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None);
        inject_out(&app, p, FsEventKind::Created, &moved, None);
        let listed = candidates_of(&out, doc);
        let refused = app.follow_move(doc, &root.join("g/f.txt~")).map_err(|e| e.code);
        std::fs::rename(&moved, root.join("g/f.txt~")).unwrap();
        std::fs::rename(root.join("g/f.txt~"), &moved).unwrap();
        app.follow_move(doc, &moved).expect("follow");
        let info = app.document(doc).expect("info");
        check(
            failures,
            "w71-follow-genuine-unpaired-rename-after-backup-rename",
            listed == vec![moved.clone()] && refused.is_err() && info.path == moved && info.conflict == ConflictView::Clean && app.document_text(doc).unwrap_or_default() == "v1\n",
            format!("listed={listed:?} refused={refused:?} path={} view={:?}", relp(&info.path, &root), info.conflict),
        );
    }
    // W60 control shape: unpaired non-backup cross-batch rename.
    {
        let (fx, src, app, p, doc) = quick_doc("w71-follow-unpaired-cross", "p.txt", false);
        let dst = fx.root.join("q.txt");
        std::fs::rename(&src, &dst).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None);
        inject_out(&app, p, FsEventKind::Created, &dst, None);
        let listed = candidates_of(&out, doc);
        app.follow_move(doc, &dst).expect("follow");
        let info = app.document(doc).expect("info");
        let saved = app.save_document(doc).map(|r| r.path);
        check(
            failures,
            "w71-follow-unpaired-non-backup-cross-batch-rename",
            listed == vec![dst.clone()] && info.path == dst && info.conflict == ConflictView::Clean && saved.as_ref().is_ok_and(|x| x == &dst) && disk_text(&dst) == "v1\n",
            format!("listed={listed:?} path={} view={:?} saved={saved:?}", relp(&info.path, &fx.root), info.conflict),
        );
    }
    // W54 shapes: folder rename found at replay; nested projects sharing one file.
    {
        let (fx, app, p, path) = quiet_project("w71-follow-folder-replay", "sub/x.rs", "fn x() {}\n");
        let doc = app.open_document(p, &path).unwrap();
        let sub = fx.root.join("sub");
        let sub_r = fx.root.join("sub_r");
        std::fs::rename(&sub, &sub_r).unwrap();
        let ev = seam::inject(&app, p, FsEventKind::Modified, &path, None);
        let listed = candidates_of(&ev, doc);
        app.follow_move(doc, &sub_r.join("x.rs")).expect("follow");
        let info = app.document(doc).unwrap();
        check(
            failures,
            "w71-follow-folder-rename-found-at-replay",
            listed == vec![sub_r.join("x.rs")] && info.path == sub_r.join("x.rs") && info.conflict == ConflictView::Clean && app.document_text(doc).unwrap_or_default() == "fn x() {}\n",
            format!("listed={listed:?} path={} view={:?}", info.path.display(), info.conflict),
        );
    }
    {
        let (fx, app, outer, _x) = quiet_project("w71-follow-nested", "sub/x.rs", "fn x() {}\n");
        let inner = app.open_project(&fx.root.join("sub"), TrustDecision::Untrusted).expect("nested project");
        wait_index_complete(&app, inner);
        settle(&app, 1);
        let x = fx.root.join("sub/x.rs");
        let d_outer = app.open_document(outer, &x).unwrap();
        let d_inner = app.open_document(inner, &x).unwrap();
        let y = fx.root.join("sub/y.rs");
        std::fs::rename(&x, &y).unwrap();
        seam::inject(&app, inner, FsEventKind::Modified, &x, None);
        seam::inject(&app, outer, FsEventKind::Modified, &x, None);
        app.follow_move(d_outer, &y).expect("follow outer");
        app.follow_move(d_inner, &y).expect("follow inner");
        let io = app.document(d_outer).unwrap();
        let ii = app.document(d_inner).unwrap();
        check(
            failures,
            "w71-follow-nested-projects-sharing-one-file-each-within-their-own-project",
            io.path == y && ii.path == y && io.conflict == ConflictView::Clean && ii.conflict == ConflictView::Clean && io.project == outer && ii.project == inner,
            format!("outer={} inner={:?}", io.path.display(), ii.path.display()),
        );
    }
    // Dirty document after a split emission: follow keeps the text; the followed file carries the
    // document's own bytes, so it is no external write (W73 R-09: no conflict, save lands on b).
    for dirty in [false, true] {
        let (fx, src, app, p, doc) = quick_doc(&format!("w71-follow-split-{dirty}"), "a.rs", dirty);
        let b = fx.root.join("b.rs");
        std::fs::rename(&src, &b).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None);
        std::thread::sleep(Duration::from_millis(250));
        inject_out(&app, p, FsEventKind::Created, &b, None);
        let listed = candidates_of(&out, doc);
        app.follow_move(doc, &b).expect("follow");
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let ok = listed == vec![b.clone()]
            && info.path == b
            && if dirty {
                info.conflict == ConflictView::Clean && info.dirty && text == "USER EDITS\n"
                    && app.save_document(doc).map(|r| r.path).map_err(|e| e.code) == Ok(b.clone())
            } else {
                info.conflict == ConflictView::Clean && !info.dirty && text == "v1\n"
            };
        check(
            failures,
            &format!("w71-follow-after-split-emission-dirty{dirty}"),
            ok,
            format!("listed={listed:?} path={} view={:?} dirty={} text={text:?}", relp(&info.path, &fx.root), info.conflict, info.dirty),
        );
    }
    // Read-only detached document: follow re-targets the single-file watch across directories.
    {
        let fx = fixture("w71-follow-ro-retarget");
        let docs = fx.base.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        let file = docs.join("watched.txt");
        std::fs::write(&file, "v1\n").unwrap();
        let app = new_app(&fx.storage);
        let doc = app.open_document_read_only(&file).expect("ro");
        let p = seam::doc_project(&app, doc).expect("project");
        let deadline = Instant::now() + Duration::from_secs(10);
        while seam::watcher_installed(&app, p) != true && Instant::now() < deadline {
            let _ = app.poll_events(Duration::from_millis(20));
        }
        let _ = settle_ms(&app, 150);
        std::fs::remove_file(&file).unwrap();
        let moved = write(&docs, "sub/moved.txt", "v1\n");
        let first = settle(&app, 1);
        let _count = app.reconcile_moves().expect("reconcile");
        let mut events = first;
        events.extend(drain_until_offered(&app, doc));
        let listed = candidates_of(&events, doc);
        let only_before = seam::watcher_only(&app, p);
        let follow = app.follow_move(doc, &moved);
        let info = app.document(doc).expect("info");
        let only_after = seam::watcher_only(&app, p);
        let detached = seam::project_detached_file(&app, p);
        let _ = app.poll_events(Duration::from_millis(300));
        std::fs::write(&moved, "v3\n").unwrap();
        let ev = poll_until(&app, Duration::from_secs(8), |e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc));
        let text = app.document_text(doc).unwrap_or_default();
        check(
            failures,
            "w71-follow-read-only-doc-retargets-the-single-file-watch-across-directories",
            listed == vec![moved.clone()] && follow.is_ok() && info.path == moved && info.conflict == ConflictView::Clean && info.read_only
                && only_before == Some(Some(file.clone())) && only_after == Some(Some(moved.clone())) && detached == Some(Some(moved.clone()))
                && text == "v3\n" && ev.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)),
            format!("listed={listed:?} follow={follow:?} path={:?} view={:?} only_before={only_before:?} only_after={only_after:?} detached={detached:?} text={text:?} events={}", info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict, short(&ev, doc)),
        );
    }
    // W20-L2 shape through the real poll loop: api rename + external rename in one
    // window; the chain-collapsed event names no path of the document, the batch-end
    // reconciliation surfaces it, the user follows.
    {
        let (fx, app, p, path) = quiet_project("w71-follow-chain-collapsed", "a.rs", "fn a() {}\n");
        let doc = app.open_document(p, &path).unwrap();
        let mid = fx.root.join("mid.rs");
        let fin = fx.root.join("fin.rs");
        app.rename_file(p, &path, &mid).expect("api rename");
        std::fs::rename(&mid, &fin).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut followed = false;
        let mut saw_deleted = false;
        while Instant::now() < deadline {
            for ev in app.poll_events(Duration::from_millis(30)) {
                if let AppEvent::Conflict { doc: d, view } = &ev
                    && *d == doc && *view == ConflictView::DeletedOnDisk
                {
                    saw_deleted = true;
                }
                if let AppEvent::MoveCandidates { doc: d, candidates } = &ev
                    && *d == doc
                    && candidates.iter().any(|c| c.path == fin)
                {
                    app.follow_move(doc, &fin).expect("follow");
                    followed = true;
                }
            }
            if followed {
                break;
            }
        }
        let info = app.document(doc).unwrap();
        check(
            failures,
            "w71-follow-chain-collapsed-api-plus-external-rename",
            followed && saw_deleted && info.path == fin && info.conflict == ConflictView::Clean,
            format!("followed={followed} saw_deleted={saw_deleted} path={} view={:?}", info.path.display(), info.conflict),
        );
    }
}

fn reconcile_attacks(failures: &mut Vec<String>) {
    // A file appearing after a plain deletion is offered exactly once.
    {
        let (fx, src, app, p, doc) = quick_doc("w71-reconcile-appears", "a.txt", false);
        let _ = p;
        std::fs::remove_file(&src).unwrap();
        inject_out(&app, p, FsEventKind::Removed, &src, None);
        let unchanged = app.reconcile_moves().expect("reconcile");
        let quiet = drain(&app, 300);
        let b = write(&fx.root, "b.txt", "v1\n");
        // W73 R-07d: the scan is skipped while the watcher's tree revision is the one the last
        // scan covered; the real app's frame loop delivers the revision (the Created(b) batch).
        let _ = drain(&app, 250);
        let first = app.reconcile_moves().expect("reconcile");
        let events = drain_until_offered(&app, doc);
        let listed = candidates_of(&events, doc);
        let second = app.reconcile_moves().expect("reconcile");
        let again = drain(&app, 300);
        let info = app.document(doc).expect("info");
        check(
            failures,
            "w71-reconcile-finds-a-file-appearing-after-deletion-exactly-once",
            unchanged == 0 && quiet.iter().all(|e| !matches!(e, AppEvent::MoveCandidates { .. }))
                && first == 1 && listed == vec![b]
                && second == 0 && again.iter().all(|e| !matches!(e, AppEvent::MoveCandidates { doc: d, .. } if *d == doc))
                && info.path == src && info.conflict == ConflictView::DeletedOnDisk,
            format!("unchanged={unchanged} first={first} second={second} listed={listed:?} path={} view={:?}", relp(&info.path, &fx.root), info.conflict),
        );
    }
    // A duplicate removal event offers once.
    {
        let (fx, src, app, p, doc) = quick_doc("w71-reconcile-duplicate", "d/a.txt", false);
        std::fs::remove_dir_all(fx.root.join("d")).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &fx.root.join("d"), None);
        let out2 = inject_out(&app, p, FsEventKind::Removed, &src, None);
        let n = out.iter().chain(out2.iter()).filter(|e| matches!(e, AppEvent::MoveCandidates { doc: d, .. } if *d == doc)).count();
        let rescans = out2.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            "w71-reconcile-duplicate-removal-offers-move-candidates-once",
            n == 1 && !rescans && app.document(doc).unwrap().conflict == ConflictView::DeletedOnDisk,
            format!("offers={n} second_rescan={rescans}"),
        );
    }
    // Dismiss suppresses the prompt until the file reappears and vanishes again.
    {
        let (fx, src, app, p, doc) = quick_doc("w71-reconcile-dismiss", "a.txt", false);
        std::fs::remove_file(&src).unwrap();
        inject_out(&app, p, FsEventKind::Removed, &src, None);
        app.dismiss_move_candidates(doc).expect("dismiss");
        inject_out(&app, p, FsEventKind::Removed, &src, None);
        write(&fx.root, "b.txt", "v1\n");
        let count = app.reconcile_moves().expect("reconcile");
        let quiet = drain(&app, 300);
        std::fs::write(&src, "v1\n").unwrap();
        inject_out(&app, p, FsEventKind::Created, &src, None);
        std::fs::remove_file(&src).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None);
        let listed = candidates_of(&out, doc);
        check(
            failures,
            "w71-reconcile-dismissed-prompt-stays-dismissed-until-the-file-reappears",
            count == 0 && quiet.iter().all(|e| !matches!(e, AppEvent::MoveCandidates { .. })) && listed.len() == 1,
            format!("count={count} relisted={listed:?}"),
        );
    }
    // A document whose file vanished without any watcher event is surfaced by reconcile.
    {
        let (fx, src, app, _p, doc) = quick_doc("w71-reconcile-vanished", "a.txt", false);
        std::fs::remove_file(&src).unwrap();
        assert_eq!(app.document(doc).unwrap().conflict, ConflictView::Clean);
        let count = app.reconcile_moves().expect("reconcile");
        let events = drain_until_offered(&app, doc);
        let info = app.document(doc).expect("info");
        let again = app.reconcile_moves().expect("reconcile");
        check(
            failures,
            "w71-reconcile-surfaces-a-vanished-file-without-a-watcher-event",
            count == 1 && has_rescan(&events) && info.path == src && info.conflict == ConflictView::DeletedOnDisk && again == 0,
            format!("count={count} again={again} view={:?} events={}", info.conflict, short(&events, doc)),
        );
    }
    // KeepMine withdraws the prompt (the user chose Keep).
    {
        let (fx, src, app, p, doc) = quick_doc("w71-reconcile-keepmine", "a.txt", false);
        std::fs::remove_file(&src).unwrap();
        inject_out(&app, p, FsEventKind::Removed, &src, None);
        write(&fx.root, "b.txt", "v1\n");
        app.resolve_conflict(doc, ConflictResolution::KeepMine).expect("keep mine");
        let count = app.reconcile_moves().expect("reconcile");
        let quiet = drain(&app, 300);
        check(
            failures,
            "w71-reconcile-keep-mine-withdraws-the-prompt",
            count == 0 && quiet.iter().all(|e| !matches!(e, AppEvent::MoveCandidates { .. })),
            format!("count={count}"),
        );
    }
}

fn refusal_attacks(failures: &mut Vec<String>) {
    // Non-candidate outside the root: refused, nothing changes.
    {
        let (fx, src, app, p, doc) = quick_doc("w71-refuse-outside", "a.txt", false);
        let outside = fx.base.join("elsewhere/b.txt");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        std::fs::copy(&src, &outside).unwrap();
        std::fs::remove_file(&src).unwrap();
        inject_out(&app, p, FsEventKind::Removed, &src, None);
        let refused = app.follow_move(doc, &outside).map_err(|e| e.code);
        let info = app.document(doc).expect("info");
        check(
            failures,
            "w71-follow-refuses-a-non-candidate-outside-the-root",
            refused == Err(ErrorCode::Permission) && info.path == src && info.conflict == ConflictView::DeletedOnDisk,
            format!("refused={refused:?} path={} view={:?}", relp(&info.path, &fx.root), info.conflict),
        );
    }
    // Backup-shaped destination: refused even inside the root and even with matching bytes.
    {
        let (fx, src, app, p, doc) = quick_doc("w71-refuse-backup", "a.txt", false);
        std::fs::remove_file(&src).unwrap();
        inject_out(&app, p, FsEventKind::Removed, &src, None);
        let mut bad = Vec::new();
        for name in ["a.txt~", "a.txt.orig", "#a.txt#", ".a.txt.swp", "a.txt.bak.2026-12-16_12-00-00", "a.txt.~1~"] {
            let backup = write(&fx.root, name, "v1\n");
            let code = app.follow_move(doc, &backup).map_err(|e| e.code);
            if code != Err(ErrorCode::Parse) {
                bad.push(format!("{name}: {code:?}"));
            }
        }
        let info = app.document(doc).expect("info");
        check(
            failures,
            "w71-follow-refuses-every-backup-shaped-destination",
            bad.is_empty() && info.path == src && info.conflict == ConflictView::DeletedOnDisk,
            format!("bad={bad:?} path={}", relp(&info.path, &fx.root)),
        );
    }
    // Not deleted / missing / already open: refused with the named codes.
    {
        let (fx, src, app, p, doc) = quick_doc("w71-refuse-states", "a.txt", false);
        let not_deleted = app.follow_move(doc, &fx.root.join("b.txt")).map_err(|e| e.code);
        std::fs::remove_file(&src).unwrap();
        inject_out(&app, p, FsEventKind::Removed, &src, None);
        let missing = app.follow_move(doc, &fx.root.join("missing.txt")).map_err(|e| e.code);
        let taken = write(&fx.root, "taken.txt", "taken\n");
        let other = app.open_document(p, &taken).expect("open taken");
        let open = app.follow_move(doc, &taken).map_err(|e| e.code);
        let closed = drain(&app, 300).iter().filter(|ev| format!("{ev:?}").contains("DocumentClosed") && format!("{ev:?}").contains(&format!("doc: {other:?}"))).count();
        let other_gone = app.document(other).is_err();
        let unknown = app.follow_move(DocHandle::new(u64::MAX), &taken).map_err(|e| e.code);
        let info = app.document(doc).expect("info");
        check(
            failures,
            "w71-follow-refuses-not-deleted-and-missing-destinations-and-closes-a-clean-open-one",
            not_deleted == Err(ErrorCode::Conflict) && missing == Err(ErrorCode::NotFound) && open == Ok(()) && unknown == Err(ErrorCode::NotFound)
                && info.path == taken && info.conflict == ConflictView::Clean && other_gone && closed == 1,
            format!("not_deleted={not_deleted:?} missing={missing:?} open={open:?} unknown={unknown:?} other_gone={other_gone} closed={closed}"),
        );
    }
    // A non-candidate inside the root is an explicit user path: followed, bytes observed.
    {
        let (fx, src, app, p, doc) = quick_doc("w71-follow-inside", "a.txt", false);
        let other = write(&fx.root, "sub/other.txt", "different\n");
        std::fs::remove_file(&src).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None);
        drain(&app, 200);
        let followed = app.follow_move(doc, &other);
        let events = drain(&app, 300);
        let info = app.document(doc).expect("info");
        check(
            failures,
            "w71-follow-accepts-a-non-candidate-inside-the-root-and-observes-its-bytes",
            candidates_of(&out, doc).is_empty() && followed.is_ok() && info.path == other && info.conflict == ConflictView::Clean
                && app.document_text(doc).unwrap_or_default() == "different\n"
                && events.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc))
                && events.iter().any(|e| matches!(e, AppEvent::FileChanged { path, .. } if *path == other)),
            format!("followed={followed:?} path={} view={:?} events={}", relp(&info.path, &fx.root), info.conflict, short(&events, doc)),
        );
    }
}

struct SortedListingFs {
    inner: LocalFs,
    reads: std::sync::atomic::AtomicUsize,
    metas: std::sync::atomic::AtomicUsize,
}

impl FileSystem for SortedListingFs {
    fn read(&self, path: &Path, max: usize) -> scode_proto::ScodeResult<FileBytes> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.read(path, max)
    }
    fn write_atomic(&self, path: &Path, bytes: &[u8], opts: WriteOptions) -> scode_proto::ScodeResult<WriteReport> {
        self.inner.write_atomic(path, bytes, opts)
    }
    fn metadata(&self, path: &Path) -> scode_proto::ScodeResult<Metadata> {
        self.metas.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.metadata(path)
    }
    fn read_dir(&self, path: &Path) -> scode_proto::ScodeResult<Vec<DirEntry>> {
        self.inner.read_dir(path)
    }
    fn read_dir_bounded(&self, path: &Path, max_entries: usize) -> scode_proto::ScodeResult<BoundedDirListing> {
        let all = self.inner.read_dir_bounded(path, usize::MAX)?;
        let mut entries = all.entries;
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let truncated = entries.len() > max_entries;
        entries.truncate(max_entries);
        Ok(BoundedDirListing { entries, truncated })
    }
    fn create_dir_all(&self, path: &Path) -> scode_proto::ScodeResult<()> {
        self.inner.create_dir_all(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> scode_proto::ScodeResult<()> {
        self.inner.rename(from, to)
    }
    fn remove(&self, path: &Path, trash: bool) -> scode_proto::ScodeResult<()> {
        self.inner.remove(path, trash)
    }
}

struct SlowMetadataFs {
    inner: LocalFs,
}

impl FileSystem for SlowMetadataFs {
    fn read(&self, path: &Path, max: usize) -> scode_proto::ScodeResult<FileBytes> {
        self.inner.read(path, max)
    }
    fn write_atomic(&self, path: &Path, bytes: &[u8], opts: WriteOptions) -> scode_proto::ScodeResult<WriteReport> {
        self.inner.write_atomic(path, bytes, opts)
    }
    fn metadata(&self, path: &Path) -> scode_proto::ScodeResult<Metadata> {
        std::thread::sleep(Duration::from_millis(2));
        self.inner.metadata(path)
    }
    fn read_dir(&self, path: &Path) -> scode_proto::ScodeResult<Vec<DirEntry>> {
        self.inner.read_dir(path)
    }
    fn create_dir_all(&self, path: &Path) -> scode_proto::ScodeResult<()> {
        self.inner.create_dir_all(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> scode_proto::ScodeResult<()> {
        self.inner.rename(from, to)
    }
    fn remove(&self, path: &Path, trash: bool) -> scode_proto::ScodeResult<()> {
        self.inner.remove(path, trash)
    }
}

fn scan_attacks(failures: &mut Vec<String>) {
    // Candidate list exact on a three-candidate fixture with every decoy class.
    {
        let fx = fixture("w71-scan-three");
        let root = fx.root.clone();
        let a = write(&root, "src/a.txt", "v1\n");
        let b = write(&root, "src/b.txt", "v1\n");
        let c = write(&root, "sub/c.txt", "v1\n");
        let deep = write(&root, "sub/deep/deeper/d.txt", "v1\n");
        write(&root, "src/x.txt", "v2\n");
        write(&root, "src/a.txt~", "v1\n");
        write(&root, "target/ignored.txt", "v1\n");
        let open_twin = write(&root, "src/open.txt", "v1\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&b, root.join("src/link.txt")).unwrap();
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        let doc = app.open_document(p, &a).expect("open a");
        let twin = app.open_document(p, &open_twin).expect("open twin");
        std::fs::remove_file(&a).unwrap();
        let started = Instant::now();
        let out = inject_out(&app, p, FsEventKind::Removed, &a, None);
        let took = started.elapsed();
        let listed = candidates_of(&out, doc);
        let flags = flags_of(&out, doc);
        check(
            failures,
            "w71-scan-candidate-list-is-exact-on-the-three-candidate-fixture",
            listed == vec![b.clone(), open_twin.clone(), c.clone(), deep.clone()] && flags == vec![true, true, false, false]
                && candidates_of(&out, twin).is_empty() && has_rescan(&out)
                && app.document(doc).unwrap().conflict == ConflictView::DeletedOnDisk,
            format!("path={} listed={listed:?} flags={flags:?} took={took:?}", relp(&a, &root)),
        );
    }
    // Entry budget: a matching file beyond the 2000th entry of a sorted listing is not listed.
    {
        let fx = fixture("w71-scan-entries");
        let root = fx.root.clone();
        let mut paths = Vec::new();
        for i in 0..2_500 {
            let path = root.join(format!("f{i:05}.txt"));
            std::fs::write(&path, format!("c{i}\n")).unwrap();
            paths.push(path);
        }
        let fs = Arc::new(SortedListingFs {
            inner: LocalFs::new(),
            reads: std::sync::atomic::AtomicUsize::new(0),
            metas: std::sync::atomic::AtomicUsize::new(0),
        });
        let app = App::new(AppConfig::with_storage_root(fx.storage.clone()).with_fs(fs.clone())).expect("app");
        let p = app.open_project(&root, TrustDecision::Untrusted).expect("open");
        let late = app.open_document(p, &paths[2_400]).expect("open late");
        let early = app.open_document(p, &paths[10]).expect("open early");
        std::fs::remove_file(&paths[2_400]).unwrap();
        std::fs::remove_file(&paths[10]).unwrap();
        let _ = app.poll_events(Duration::from_millis(300));
        let out = inject_out(&app, p, FsEventKind::Removed, &paths[2_400], None);
        let out2 = inject_out(&app, p, FsEventKind::Removed, &paths[10], None);
        let metas = fs.metas.load(std::sync::atomic::Ordering::SeqCst);
        let reads = fs.reads.load(std::sync::atomic::Ordering::SeqCst);
        check(
            failures,
            "w71-scan-entry-budget-stops-at-2000-entries",
            candidates_of(&out, late).is_empty() && candidates_of(&out2, early).is_empty()
                && metas <= 2 * 2000 + 20 && reads <= 2 * 2000 + 20,
            format!("metas={metas} reads={reads} (two scans, 2000 entries each, plus the open path stats)"),
        );
    }
    // Time budget: a 2 ms metadata call per entry stops the scan near the 50 ms budget.
    {
        let fx = fixture("w71-scan-time");
        let root = fx.root.clone();
        for i in 0..200 {
            std::fs::write(root.join(format!("f{i:03}.txt")), format!("c{i}\n")).unwrap();
        }
        let fs = Arc::new(SlowMetadataFs { inner: LocalFs::new() });
        let app = App::new(AppConfig::with_storage_root(fx.storage.clone()).with_fs(fs.clone())).expect("app");
        let p = app.open_project(&root, TrustDecision::Untrusted).expect("open");
        let a = write(&root, "a.txt", "v1\n");
        let doc = app.open_document(p, &a).expect("open");
        std::fs::remove_file(&a).unwrap();
        let _ = app.poll_events(Duration::from_millis(300));
        let started = Instant::now();
        let out = inject_out(&app, p, FsEventKind::Removed, &a, None);
        let took = started.elapsed();
        check(
            failures,
            "w71-scan-time-budget-stops-near-50-ms",
            took < Duration::from_millis(120) && candidates_of(&out, doc).is_empty(),
            format!("took={took:?} (200 files at 2 ms per stat = 400 ms unbounded)"),
        );
    }
    // Depth bound and ignored names.
    {
        let fx = fixture("w71-scan-depth");
        let root = fx.root.clone();
        std::fs::create_dir_all(root.join("a/b/c/d/e")).unwrap();
        let a = write(&root, "a/source.txt", "v1\n");
        let d4 = write(&root, "a/b/c/d4.txt", "v1\n");
        let _d5 = write(&root, "a/b/c/d/e/d5.txt", "v1\n");
        let _ignored = write(&root, "target/ignored.txt", "v1\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &root);
        let doc = app.open_document(p, &a).expect("open");
        std::fs::remove_file(&a).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &a, None);
        let listed = candidates_of(&out, doc);
        check(
            failures,
            "w71-scan-depth-bound-is-four-levels-and-default-ignored-names-are-skipped",
            listed == vec![d4],
            format!("listed={listed:?}"),
        );
    }
    // W66-06: explicit rename with bytes changed in the move never leaves a stale Clean document.
    for dirty in [false, true] {
        let (fx, src, app, p, doc) = quick_doc(&format!("w71-rename-changed-{dirty}"), "a.txt", dirty);
        let b = fx.root.join("b.txt");
        std::fs::rename(&src, &b).unwrap();
        std::fs::write(&b, "v2\n").unwrap();
        let out = inject_out(&app, p, FsEventKind::Renamed, &b, Some(&src));
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let disk = disk_text(&b);
        let stale_clean = info.conflict == ConflictView::Clean && text != disk;
        let ok = !stale_clean && info.path == b && if dirty {
            info.conflict == ConflictView::ChangedOnDisk && text == "USER EDITS\n"
        } else {
            info.conflict == ConflictView::Clean && text == "v2\n" && out.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc))
        };
        check(
            failures,
            &format!("w71-explicit-rename-with-changed-content-is-never-stale-clean-dirty{dirty}"),
            ok,
            format!("path={} view={:?} dirty={} text={text:?} disk={disk:?}", relp(&info.path, &fx.root), info.conflict, info.dirty),
        );
    }
}

fn relp(p: &Path, root: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let o = only.as_deref().unwrap_or("w71");
    let all = o == "w71" || o == "w71all";
    if all || o.contains("follow") {
        follow_attacks(failures);
    }
    if all || o.contains("reconcile") {
        reconcile_attacks(failures);
    }
    if all || o.contains("refuse") {
        refusal_attacks(failures);
    }
    if all || o.contains("scan") {
        scan_attacks(failures);
    }
}
