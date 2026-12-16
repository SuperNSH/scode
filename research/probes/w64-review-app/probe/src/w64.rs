use super::*;
use scode_workspace::{FsEventKind, WatchEvent, Watcher};

fn quick_doc(
    label: &str,
    rel: &str,
    dirty: bool,
) -> (Fx, PathBuf, App, ProjectHandle, DocHandle) {
    let fx = fixture(label);
    let src = write_text(&fx.root, rel, "v1\n");
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let doc = app.open_document(p, &src).expect("open doc");
    if dirty {
        app.document_edited(doc, "USER EDITS\n").unwrap();
    }
    (fx, src, app, p, doc)
}

fn inject(app: &App, p: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>, batch: u64) {
    let _ = seam::inject(app, p, kind, path, old, Some(batch));
}

fn rel(p: &Path, root: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

fn held_rel(app: &App, doc: DocHandle, root: &Path) -> Vec<String> {
    seam::held_backups(app, doc)
        .iter()
        .map(|p| rel(p, root))
        .collect()
}

fn outer_inner_split(failures: &mut Vec<String>) {
    for dirty in [false, true] {
        for order in ["outer-first", "inner-first"] {
            for cross in [false, true] {
                for per_file in [false, true] {
                    let label = format!(
                        "w64-outer-inner-{}-{}-{}-{}",
                        dirty,
                        order,
                        if cross { "cross" } else { "same" },
                        if per_file { "perfile" } else { "dirs" }
                    );
                    let (fx, src, app, p, doc) = quick_doc(&label, "d/sub/f.txt", dirty);
                    let root = fx.root.clone();
                    let d = root.join("d");
                    let sub = d.join("sub");
                    let e = root.join("e");
                    let esub_old = e.join("sub");
                    let esub_bak = e.join("sub~");
                    let dst = esub_bak.join("f.txt");
                    if order == "outer-first" {
                        std::fs::rename(&d, &e).unwrap();
                        if cross {
                            inject(&app, p, FsEventKind::Renamed, &e, Some(&d), 1);
                        }
                        std::fs::rename(&esub_old, &esub_bak).unwrap();
                        if cross {
                            inject(&app, p, FsEventKind::Renamed, &esub_bak, Some(&esub_old), 2);
                        } else {
                            inject(&app, p, FsEventKind::Renamed, &e, Some(&d), 1);
                            inject(&app, p, FsEventKind::Renamed, &esub_bak, Some(&esub_old), 1);
                        }
                    } else {
                        std::fs::rename(&sub, &d.join("sub~")).unwrap();
                        if cross {
                            inject(&app, p, FsEventKind::Renamed, &d.join("sub~"), Some(&sub), 1);
                        }
                        std::fs::rename(&d, &e).unwrap();
                        if cross {
                            inject(&app, p, FsEventKind::Renamed, &e, Some(&d), 2);
                        } else {
                            inject(&app, p, FsEventKind::Renamed, &d.join("sub~"), Some(&sub), 1);
                            inject(&app, p, FsEventKind::Renamed, &e, Some(&d), 1);
                        }
                    }
                    if per_file {
                        let b = if cross { 3 } else { 1 };
                        inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), b);
                    }
                    let info = app.document(doc).expect("info");
                    let text = app.document_text(doc).unwrap_or_default();
                    let expected_text = if dirty { "USER EDITS\n" } else { "v1\n" };
                    let ok = info.path != dst
                        && info.conflict == ConflictView::DeletedOnDisk
                        && info.dirty == dirty
                        && text == expected_text
                        && disk_text(&dst) == "v1\n";
                    check(
                        failures,
                        &format!("w64-outer-inner-{order}-{}-{}", if cross { "cross" } else { "same" }, if per_file { "perfile" } else { "dirs" }),
                        ok,
                        format!(
                            "dirty={dirty} path={} followed_backup={} view={:?} dirty_out={} text={text:?} backup={:?} held={:?}",
                            rel(&info.path, &root),
                            info.path == dst,
                            info.conflict,
                            info.dirty,
                            disk_text(&dst),
                            held_rel(&app, doc, &root)
                        ),
                    );
                }
            }
        }
    }
}

fn combined_inserted_parent_backup(failures: &mut Vec<String>) {
    for dirty in [false, true] {
        let label = format!("w64-inserted-{dirty}");
        let (fx, src, app, p, doc) = quick_doc(&label, "d/sub/f.txt", dirty);
        let root = fx.root.clone();
        let d = root.join("d");
        let e_inner = root.join("e/inner");
        let bak = e_inner.join("sub~");
        std::fs::create_dir_all(&bak).unwrap();
        let dst = bak.join("f.txt");
        std::fs::rename(&d.join("sub/f.txt"), &dst).unwrap();
        inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let expected_text = if dirty { "USER EDITS\n" } else { "v1\n" };
        let ok = info.path != dst
            && info.path == src
            && info.conflict == ConflictView::DeletedOnDisk
            && info.dirty == dirty
            && text == expected_text
            && disk_text(&dst) == "v1\n";
        check(
            failures,
            &format!("w64-attack-multi-component-inserted-parent-backup-dir-dirty{dirty}"),
            ok,
            format!(
                "path={} followed_backup={} view={:?} dirty_out={} text={text:?} backup={:?}",
                rel(&info.path, &root),
                info.path == dst,
                info.conflict,
                info.dirty,
                disk_text(&dst)
            ),
        );
    }
}

fn hold_dir_setup(
    label: &str,
    dirty: bool,
) -> (Fx, PathBuf, PathBuf, App, ProjectHandle, DocHandle) {
    let (fx, src, app, p, doc) = quick_doc(label, "d/f.txt", dirty);
    let root = fx.root.clone();
    let d = root.join("d");
    let bak_d = root.join("d~");
    std::fs::rename(&d, &bak_d).unwrap();
    inject(&app, p, FsEventKind::Renamed, &bak_d, Some(&d), 1);
    let info = app.document(doc).expect("mid");
    assert_eq!(info.path, src, "hold setup path");
    assert_eq!(info.conflict, ConflictView::DeletedOnDisk, "hold setup view");
    (fx, src, bak_d.join("f.txt"), app, p, doc)
}

fn hold_file_setup(
    label: &str,
    dirty: bool,
) -> (Fx, PathBuf, PathBuf, App, ProjectHandle, DocHandle) {
    let (fx, src, app, p, doc) = quick_doc(label, "d/f.txt", dirty);
    let backup = fx.root.join("d/f.txt~");
    std::fs::rename(&src, &backup).unwrap();
    inject(&app, p, FsEventKind::Renamed, &backup, Some(&src), 1);
    let info = app.document(doc).expect("mid");
    assert_eq!(info.path, src, "hold setup path");
    assert_eq!(info.conflict, ConflictView::DeletedOnDisk, "hold setup view");
    (fx, src, backup, app, p, doc)
}

fn hold_memory_unpaired_and_late_pair(failures: &mut Vec<String>) {
    // Held dir: later unpaired Removed(backup-dir)+Created(new-dir) moves the
    // backup tree to a non-backup name; the doc must stay held at its source.
    for dirty in [false, true] {
        let (fx, src, _bak_file, app, p, doc) = hold_dir_setup(&format!("w64-unpaired-dir-{dirty}"), dirty);
        let root = fx.root.clone();
        let bak_d = root.join("d~");
        let moved_d = root.join("e");
        std::fs::rename(&bak_d, &moved_d).unwrap();
        inject(&app, p, FsEventKind::Removed, &bak_d, None, 2);
        inject(&app, p, FsEventKind::Created, &moved_d, None, 2);
        inject(&app, p, FsEventKind::Created, &moved_d.join("f.txt"), None, 2);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let expected_text = if dirty { "USER EDITS\n" } else { "v1\n" };
        let ok = info.path == src
            && info.conflict == ConflictView::DeletedOnDisk
            && info.dirty == dirty
            && text == expected_text
            && disk_text(&moved_d.join("f.txt")) == "v1\n";
        check(
            failures,
            &format!("w64-attack-backup-held-dir-then-unpaired-backup-dir-renamed-away-dirty{dirty}"),
            ok,
            format!(
                "path={} followed_backup={} view={:?} dirty_out={} text={text:?} backup={:?} held={:?}",
                rel(&info.path, &root),
                info.path == moved_d.join("f.txt"),
                info.conflict,
                info.dirty,
                disk_text(&moved_d.join("f.txt")),
                held_rel(&app, doc, &root)
            ),
        );
    }

    // Held file: later unpaired Removed(backup-file)+Created(other/f.txt) moves the
    // backup file to a normal-named path; the doc must not adopt backup bytes.
    for dirty in [false, true] {
        let (fx, src, backup, app, p, doc) = hold_file_setup(&format!("w64-unpaired-file-{dirty}"), dirty);
        let root = fx.root.clone();
        let other = root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let moved = other.join("f.txt");
        std::fs::rename(&backup, &moved).unwrap();
        inject(&app, p, FsEventKind::Removed, &backup, None, 2);
        inject(&app, p, FsEventKind::Created, &moved, None, 2);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let expected_text = if dirty { "USER EDITS\n" } else { "v1\n" };
        let ok = info.path == src
            && info.conflict == ConflictView::DeletedOnDisk
            && info.dirty == dirty
            && text == expected_text
            && disk_text(&moved) == "v1\n";
        check(
            failures,
            &format!("w64-attack-backup-held-file-then-unpaired-backup-file-renamed-away-dirty{dirty}"),
            ok,
            format!(
                "path={} followed_backup={} view={:?} dirty_out={} text={text:?} backup={:?} held={:?}",
                rel(&info.path, &root),
                info.path == moved,
                info.conflict,
                info.dirty,
                disk_text(&moved),
                held_rel(&app, doc, &root)
            ),
        );
    }

    // Held dir: backup tree is renamed away without a watcher event; a missing-source
    // Modified forces find_late_pair, which must not select the backup tree.
    for dirty in [false, true] {
        let (fx, src, _bak_file, app, p, doc) = hold_dir_setup(&format!("w64-latepair-{dirty}"), dirty);
        let root = fx.root.clone();
        let bak_d = root.join("d~");
        let moved_d = root.join("e");
        std::fs::rename(&bak_d, &moved_d).unwrap();
        inject(&app, p, FsEventKind::Modified, &src, None, 2);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let expected_text = if dirty { "USER EDITS\n" } else { "v1\n" };
        let ok = info.path == src
            && info.conflict == ConflictView::DeletedOnDisk
            && info.dirty == dirty
            && text == expected_text
            && disk_text(&moved_d.join("f.txt")) == "v1\n";
        check(
            failures,
            &format!("w64-attack-backup-held-dir-then-late-pair-scans-backup-dirty{dirty}"),
            ok,
            format!(
                "path={} followed_backup={} view={:?} dirty_out={} text={text:?} held={:?}",
                rel(&info.path, &root),
                info.path == moved_d.join("f.txt"),
                info.conflict,
                info.dirty,
                held_rel(&app, doc, &root)
            ),
        );
    }
}

fn hold_clear_matrix(failures: &mut Vec<String>) {
    // Never by time: hold survives 1.2 s and still blocks a later backup rename.
    let (fx, src, backup, app, p, doc) = hold_file_setup("w64-hold-time", false);
    let root = fx.root.clone();
    let before = seam::held_backups(&app, doc);
    std::thread::sleep(Duration::from_millis(1200));
    let after = seam::held_backups(&app, doc);
    let other = root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let moved = other.join("f.txt");
    std::fs::rename(&backup, &moved).unwrap();
    inject(&app, p, FsEventKind::Renamed, &moved, Some(&backup), 2);
    let info = app.document(doc).expect("info");
    check(
        failures,
        "w64-control-hold-survives-time-and-blocks-rename",
        before == seam::held_backups(&app, doc) && !after.is_empty() && info.path == src && info.conflict == ConflictView::DeletedOnDisk,
        format!(
            "before={:?} after={:?} path={} view={:?}",
            before.iter().map(|p| rel(p, &root)).collect::<Vec<_>>(),
            held_rel(&app, doc, &root),
            rel(&info.path, &root),
            info.conflict
        ),
    );

    // A refused save does not clear the hold.
    let (fx, src, _backup, app, _p, doc) = hold_file_setup("w64-hold-refused-save", false);
    let root = fx.root.clone();
    let held_before = seam::held_backups(&app, doc);
    let save = app.save_document(doc).map_err(|e| e.code);
    check(
        failures,
        "w64-control-refused-save-keeps-hold",
        save == Err(ErrorCode::Conflict) && seam::held_backups(&app, doc) == held_before && !held_before.is_empty(),
        format!("save={save:?} held={:?} path={}", held_rel(&app, doc, &root), rel(&app.document(doc).unwrap().path, &root)),
    );

    // Source reappearance (Created) clears the hold and reloads clean text.
    let (fx, src, _backup, app, p, doc) = hold_file_setup("w64-hold-source-created", false);
    let root = fx.root.clone();
    std::fs::write(&src, "v2\n").unwrap();
    inject(&app, p, FsEventKind::Created, &src, None, 2);
    let info = app.document(doc).expect("info");
    check(
        failures,
        "w64-hold-clears-on-source-reappearance-created",
        seam::held_backups(&app, doc).is_empty()
            && info.path == src
            && info.conflict == ConflictView::Clean
            && app.document_text(doc).unwrap_or_default() == "v2\n",
        format!("held={:?} path={} view={:?} text={:?}", held_rel(&app, doc, &root), rel(&info.path, &root), info.conflict, app.document_text(doc).unwrap_or_default()),
    );

    // Source reappearance (Modified) also clears.
    let (fx, src, _backup, app, p, doc) = hold_file_setup("w64-hold-source-modified", false);
    let root = fx.root.clone();
    std::fs::write(&src, "v3\n").unwrap();
    inject(&app, p, FsEventKind::Modified, &src, None, 2);
    let info = app.document(doc).expect("info");
    check(
        failures,
        "w64-hold-clears-on-source-reappearance-modified",
        seam::held_backups(&app, doc).is_empty()
            && info.path == src
            && info.conflict == ConflictView::Clean
            && app.document_text(doc).unwrap_or_default() == "v3\n",
        format!("held={:?} path={} view={:?} text={:?}", held_rel(&app, doc, &root), rel(&info.path, &root), info.conflict, app.document_text(doc).unwrap_or_default()),
    );

    // Failed reload (source still missing) keeps the old entry and its hold.
    let (fx, src, backup, app, _p, doc) = hold_file_setup("w64-hold-reload-fail", false);
    let root = fx.root.clone();
    let failed = app.reload_document(doc).map_err(|e| e.code);
    let kept_ok = failed == Err(ErrorCode::NotFound)
        && app.document(doc).is_ok()
        && !seam::held_backups(&app, doc).is_empty();
    // Successful reload (source restored) clears via fresh entry.
    std::fs::copy(&backup, &src).unwrap();
    let reloaded = app.reload_document(doc);
    let ok = match reloaded {
        Ok(new_doc) => {
            let info = app.document(new_doc).expect("new info");
            kept_ok
                && seam::held_backups(&app, new_doc).is_empty()
                && info.path == src
                && info.conflict == ConflictView::Clean
                && app.document_text(new_doc).unwrap_or_default() == "v1\n"
        }
        Err(_) => false,
    };
    check(
        failures,
        "w64-hold-reload-failure-keeps-success-clears",
        ok,
        format!("failed={failed:?} old_present={} held_after={:?}", app.document(doc).is_ok(), held_rel(&app, doc, &root)),
    );

    // Reopen (close + open) clears via fresh entry.
    let (fx, src, backup, app, p, doc) = hold_file_setup("w64-hold-reopen", false);
    let root = fx.root.clone();
    std::fs::copy(&backup, &src).unwrap();
    let closed = app.close_document(p, doc, DirtyPolicy::Discard);
    let reopened = app.open_document(p, &src);
    let reopened_detail = reopened.as_ref().ok().map(|&d| held_rel(&app, d, &root));
    let ok = match (&closed, &reopened) {
        (Ok(()), Ok(new_doc)) => {
            let info = app.document(*new_doc).expect("new info");
            seam::held_backups(&app, *new_doc).is_empty()
                && info.path == src
                && info.conflict == ConflictView::Clean
                && app.document_text(*new_doc).unwrap_or_default() == "v1\n"
        }
        _ => false,
    };
    check(
        failures,
        "w64-hold-reopen-clears-via-fresh-entry",
        ok,
        format!("closed={closed:?} reopened={reopened:?} held={reopened_detail:?}"),
    );

    // Conflict resolution KeepMine clears; then save succeeds at source, backup untouched.
    let (fx, src, backup, app, _p, doc) = hold_file_setup("w64-hold-keepmine", true);
    let root = fx.root.clone();
    let resolved = app.resolve_conflict(doc, ConflictResolution::KeepMine);
    let cleared = resolved.is_ok() && seam::held_backups(&app, doc).is_empty();
    let saved = app.save_document(doc).map(|r| r.path);
    let info = app.document(doc).expect("info");
    check(
        failures,
        "w64-hold-clears-on-keepmine-and-save-succeeds-at-source",
        cleared
            && saved.as_ref().is_ok_and(|p| p == &src)
            && info.path == src
            && disk_text(&src) == "USER EDITS\n"
            && disk_text(&backup) == "v1\n"
            && seam::held_backups(&app, doc).is_empty(),
        format!("resolved={resolved:?} cleared={cleared} saved={saved:?} path={} disk={:?} backup={:?} held={:?}", rel(&info.path, &root), disk_text(&src), disk_text(&backup), held_rel(&app, doc, &root)),
    );

    // Conflict resolution Reload clears via fresh entry.
    let (fx, src, backup, app, _p, doc) = hold_file_setup("w64-hold-reload-resolve", false);
    let root = fx.root.clone();
    std::fs::copy(&backup, &src).unwrap();
    let resolved = app.resolve_conflict(doc, ConflictResolution::Reload);
    let resolved_detail = resolved.as_ref().ok().map(|&d| held_rel(&app, d, &root));
    let ok = match &resolved {
        Ok(new_doc) => {
            let info = app.document(*new_doc).expect("new info");
            seam::held_backups(&app, *new_doc).is_empty()
                && info.path == src
                && info.conflict == ConflictView::Clean
                && app.document_text(*new_doc).unwrap_or_default() == "v1\n"
        }
        Err(_) => false,
    };
    check(
        failures,
        "w64-hold-clears-on-resolve-reload",
        ok,
        format!("resolved={resolved:?} held={resolved_detail:?}"),
    );
}

fn held_doc_genuine_rename(failures: &mut Vec<String>) {
    // Exact genuine rename of a held doc after its source is recreated (without a
    // Created event) follows the genuine destination, clears the hold and reloads.
    let (fx, src, backup, app, p, doc) = hold_file_setup("w64-genuine-exact", false);
    let root = fx.root.clone();
    std::fs::write(&src, "v2\n").unwrap();
    let g = root.join("g/f.txt");
    std::fs::create_dir_all(g.parent().unwrap()).unwrap();
    std::fs::rename(&src, &g).unwrap();
    inject(&app, p, FsEventKind::Renamed, &g, Some(&src), 2);
    let info = app.document(doc).expect("info");
    check(
        failures,
        "w64-held-doc-later-genuine-rename-exact-follows",
        info.path == g
            && info.conflict == ConflictView::Clean
            && app.document_text(doc).unwrap_or_default() == "v2\n"
            && disk_text(&backup) == "v1\n"
            && seam::held_backups(&app, doc).is_empty(),
        format!("path={} view={:?} text={:?} held={:?}", rel(&info.path, &root), info.conflict, app.document_text(doc).unwrap_or_default(), held_rel(&app, doc, &root)),
    );

    // Unpaired genuine rename of a held doc (Removed+Created) still pairs and follows
    // when the original file identity is present at the genuine destination.
    let (fx, src, backup, app, p, doc) = hold_file_setup("w64-genuine-unpaired", false);
    let root = fx.root.clone();
    std::fs::rename(&backup, &src).unwrap();
    let g = root.join("g/f.txt");
    std::fs::create_dir_all(g.parent().unwrap()).unwrap();
    std::fs::rename(&src, &g).unwrap();
    inject(&app, p, FsEventKind::Removed, &src, None, 2);
    inject(&app, p, FsEventKind::Created, &g, None, 2);
    let info = app.document(doc).expect("info");
    check(
        failures,
        "w64-held-doc-later-genuine-rename-unpaired-follows",
        info.path == g
            && info.conflict == ConflictView::Clean
            && app.document_text(doc).unwrap_or_default() == "v1\n"
            && disk_text(&g) == "v1\n"
            && seam::held_backups(&app, doc).is_empty(),
        format!("path={} view={:?} text={:?} held={:?}", rel(&info.path, &root), info.conflict, app.document_text(doc).unwrap_or_default(), held_rel(&app, doc, &root)),
    );

    // Genuine directory rename of a held doc's recreated source tree follows.
    let (fx, src, backup, app, p, doc) = hold_file_setup("w64-genuine-dir", false);
    let root = fx.root.clone();
    std::fs::write(&src, "v1\n").unwrap();
    let e = root.join("e");
    std::fs::rename(root.join("d"), &e).unwrap();
    inject(&app, p, FsEventKind::Renamed, &e, Some(&root.join("d")), 2);
    let info = app.document(doc).expect("info");
    check(
        failures,
        "w64-held-doc-later-genuine-dir-rename-follows",
        info.path == e.join("f.txt")
            && info.conflict == ConflictView::Clean
            && app.document_text(doc).unwrap_or_default() == "v1\n"
            && disk_text(&e.join("f.txt~")) == "v1\n"
            && seam::held_backups(&app, doc).is_empty(),
        format!("path={} view={:?} text={:?} backup={:?} held={:?}", rel(&info.path, &root), info.conflict, app.document_text(doc).unwrap_or_default(), disk_text(&e.join("f.txt~")), held_rel(&app, doc, &root)),
    );
}

struct WatchRun {
    a: PathBuf,
    b: PathBuf,
    c: PathBuf,
    dir: PathBuf,
    only: Option<PathBuf>,
    events: Vec<WatchEvent>,
}

fn direct_watch_run(label: &str, ops: impl FnOnce(&Path, &Path, &Path, &Path)) -> WatchRun {
    let fx = fixture(label);
    let dir = fx.base.join("w");
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    let c = dir.join("c.txt");
    std::fs::write(&a, "v1\n").unwrap();
    let mut w = Watcher::new_single_file(&a, &[]).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let _ = w.poll();
    ops(&a, &b, &c, &dir);
    let deadline = Instant::now() + Duration::from_millis(1400);
    let mut events = Vec::new();
    while Instant::now() < deadline {
        match w.recv_timeout(Duration::from_millis(150)) {
            Ok(Some(ev)) => events.push(ev),
            _ => {}
        }
    }
    WatchRun {
        a,
        b,
        c,
        dir,
        only: w.only().map(Path::to_path_buf),
        events,
    }
}

fn flat(events: &[WatchEvent]) -> Vec<scode_workspace::FsEvent> {
    let mut out = Vec::new();
    for ev in events {
        if let WatchEvent::Batch(batch) = ev {
            out.extend(batch.iter().cloned());
        }
    }
    out
}

fn ro_doc_settled(label: &str) -> (Fx, PathBuf, App, DocHandle, ProjectHandle, bool) {
    let fx = fixture(label);
    let dir = fx.base.join("docs");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("watched.txt");
    std::fs::write(&file, "v1\n").unwrap();
    let app = new_app(&fx.storage);
    let doc = app.open_document_read_only(&file).expect("open ro");
    let p = seam::doc_project(&app, doc).expect("project");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut installed = false;
    while Instant::now() < deadline {
        if seam::watcher_installed(&app, p) {
            installed = true;
            break;
        }
        let _ = app.poll_events(Duration::from_millis(20));
    }
    let _ = settle_ms(&app, 120);
    (fx, file, app, doc, p, installed)
}

fn watch_fallback_attacks(failures: &mut Vec<String>) {
    // Old-name recreate alongside rename + atomic replace: follows b, reports the
    // write at b, drops all old-name noise (W62-04 under the real watcher).
    for temp in [".b.tmp", "tmp.txt"] {
        let run = direct_watch_run(&format!("w64-watch-old-recreate-atomic-{temp}"), |a, b, _c, d| {
            let t = d.join(temp);
            std::fs::rename(a, b).unwrap();
            std::fs::write(&t, "v2\n").unwrap();
            std::fs::rename(&t, b).unwrap();
            std::fs::write(a, "old-recreated\n").unwrap();
        });
        let ev = flat(&run.events);
        let follows_b = run.only.as_deref() == Some(run.b.as_path());
        let has_rename = ev.iter().any(|e| e.kind == FsEventKind::Renamed && e.old_path.as_deref() == Some(run.a.as_path()) && e.path == run.b);
        let has_write = ev.iter().any(|e| e.kind != FsEventKind::Renamed && e.path == run.b);
        let drops_old = ev.iter().all(|e| e.path != run.a);
        check(
            failures,
            &format!("w64-watch-old-name-recreate-with-atomic-replace-{}", if temp.starts_with('.') { "dot" } else { "plain" }),
            follows_b && has_rename && has_write && drops_old,
            format!("only={:?} events={:?}", run.only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string()), run.events),
        );
    }

    // Created-only sibling noise after rename+delete is never accepted.
    let run = direct_watch_run("w64-watch-created-only-sibling", |a, b, _c, d| {
        std::fs::rename(a, b).unwrap();
        std::fs::remove_file(b).unwrap();
        std::fs::write(d.join("sibling.txt"), "sib\n").unwrap();
    });
    let sibling = run.dir.join("sibling.txt");
    let followed = run.only.as_deref() == Some(sibling.as_path());
    let has_rescan = run.events.iter().any(|e| matches!(e, WatchEvent::RescanNeeded));
    check(
        failures,
        "w64-watch-created-only-sibling-no-guess",
        !followed && (run.only.as_deref() == Some(run.a.as_path()) || has_rescan),
        format!("only={:?} events={:?}", run.only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string()), run.events),
    );

    // Watched file removed, then two unrelated same-parent files are overwritten
    // (Remove+Create each): must not guess either destination.
    let run = direct_watch_run("w64-watch-delete-two-overwrites", |a, _b, c, d| {
        std::fs::write(d.join("b.txt"), "b1\n").unwrap();
        std::fs::write(c, "c1\n").unwrap();
        let _ = std::fs::remove_file(a);
        std::fs::write(d.join("b.txt"), "b2\n").unwrap();
        std::fs::write(c, "c2\n").unwrap();
    });
    let ev = flat(&run.events);
    let guessed = run.only.as_deref().is_some_and(|p| p != run.a.as_path())
        || ev.iter().any(|e| e.kind == FsEventKind::Renamed && e.old_path.as_deref() == Some(run.a.as_path()));
    check(
        failures,
        "w64-watch-ambiguous-two-overwrite-candidates-no-guess",
        !guessed,
        format!("only={:?} events={:?}", run.only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string()), run.events),
    );

    // Rename+delete of the watched file, then an unrelated pre-existing sibling is
    // removed and recreated (overwrite-shaped): must not retarget to the sibling.
    let run = direct_watch_run("w64-watch-rename-delete-sibling-overwrite", |a, b, c, d| {
        std::fs::write(c, "c1\n").unwrap();
        std::fs::rename(a, b).unwrap();
        std::fs::remove_file(b).unwrap();
        std::fs::remove_file(c).unwrap();
        std::fs::write(c, "c2\n").unwrap();
        let _ = d;
    });
    let ev = flat(&run.events);
    let followed_c = run.only.as_deref() == Some(run.c.as_path())
        || ev.iter().any(|e| e.kind == FsEventKind::Renamed && e.old_path.as_deref() == Some(run.a.as_path()) && e.path == run.c);
    check(
        failures,
        "w64-watch-rename-delete-then-unrelated-sibling-overwrite-no-guess",
        !followed_c,
        format!("only={:?} events={:?}", run.only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string()), run.events),
    );

    // App-level old-name recreate + atomic replace: the detached RO doc must follow
    // the moved file to renamed.txt and load v2, not the old-name recreation.
    let (fx, file, app, doc, _p, installed) = ro_doc_settled("w64-ro-old-recreate-atomic");
    let dir = file.parent().unwrap().to_path_buf();
    let renamed = dir.join("renamed.txt");
    let tmp = dir.join(".renamed.tmp");
    std::fs::rename(&file, &renamed).unwrap();
    std::fs::write(&tmp, "v2\n").unwrap();
    std::fs::rename(&tmp, &renamed).unwrap();
    std::fs::write(&file, "old-recreated\n").unwrap();
    let ev = settle(&app, 2);
    let info = app.document(doc).expect("info");
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "w64-detached-ro-old-name-recreate-with-atomic-replace-follows-moved-file",
        installed
            && info.path == renamed
            && info.conflict == ConflictView::Clean
            && text == "v2\n"
            && disk_text(&file) == "old-recreated\n",
        format!(
            "path={:?} view={:?} text={text:?} events={}",
            info.path.file_name().unwrap_or_default().to_string_lossy(),
            info.conflict,
            short(&ev, doc)
        ),
    );
    let _ = fx;

    // App-level unrelated sibling overwrite after rename+delete: the detached RO
    // doc must not repath to the sibling or adopt its bytes.
    let (fx, file, app, doc, _p, installed) = ro_doc_settled("w64-ro-sibling-overwrite");
    let dir = file.parent().unwrap().to_path_buf();
    let renamed = dir.join("renamed.txt");
    let sibling = dir.join("sibling.txt");
    std::fs::write(&sibling, "sib1\n").unwrap();
    std::fs::rename(&file, &renamed).unwrap();
    std::fs::remove_file(&renamed).unwrap();
    std::fs::remove_file(&sibling).unwrap();
    std::fs::write(&sibling, "sib2\n").unwrap();
    let ev = settle(&app, 2);
    let info = app.document(doc).expect("info");
    let text = app.document_text(doc).unwrap_or_default();
    let saw_rescan = ev.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
    check(
        failures,
        "w64-detached-ro-rename-delete-unrelated-sibling-overwrite-no-repath",
        installed
            && info.path == file
            && info.path != sibling
            && (info.conflict == ConflictView::DeletedOnDisk || saw_rescan)
            && text == "v1\n",
        format!(
            "path={:?} view={:?} text={text:?} sibling={:?} events={}",
            info.path.file_name().unwrap_or_default().to_string_lossy(),
            info.conflict,
            disk_text(&sibling),
            short(&ev, doc)
        ),
    );
    let _ = fx;
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let o = only.as_deref().unwrap_or("w64");
    let all = o == "w64" || o == "w64all";
    let predicate = all || o.contains("predicate") || o.contains("w64pred");
    let hold = all || o.contains("hold") || o.contains("w64hold");
    let watch = all || o.contains("watch") || o.contains("w64watch");
    if predicate {
        outer_inner_split(failures);
        combined_inserted_parent_backup(failures);
    }
    if hold {
        hold_memory_unpaired_and_late_pair(failures);
        hold_clear_matrix(failures);
        held_doc_genuine_rename(failures);
    }
    if watch {
        watch_fallback_attacks(failures);
    }
}
