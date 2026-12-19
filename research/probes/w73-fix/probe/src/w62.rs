use super::*;
use scode_workspace::{FsEventKind, WatchEvent, Watcher};

fn wait_watcher(app: &App, project: ProjectHandle) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if seam::watcher_installed(app, project) {
            return true;
        }
        let _ = app.poll_events(Duration::from_millis(20));
    }
    false
}

fn settled_project(label: &str, files: &[(String, String)]) -> (Fx, App, ProjectHandle) {
    let fx = fixture(label);
    for (rel, text) in files {
        write_text(&fx.root, rel, text);
    }
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    wait_watcher(&app, p);
    let _ = settle_ms(&app, 120);
    (fx, app, p)
}

fn settled_docs(
    label: &str,
    files: &[(String, String)],
    dirty: &[bool],
) -> (Fx, App, ProjectHandle, Vec<DocHandle>) {
    let (fx, app, p) = settled_project(label, files);
    let mut docs = Vec::new();
    for (i, (rel, _)) in files.iter().enumerate() {
        let path = fx.root.join(rel);
        let doc = app.open_document(p, &path).expect("open doc");
        if dirty.get(i).copied().unwrap_or(false) {
            app.document_edited(doc, &format!("USER EDITS {i}\n")).unwrap();
        }
        docs.push(doc);
    }
    (fx, app, p, docs)
}

fn inject(app: &App, p: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>, batch: u64) -> Vec<AppEvent> {
    let _ = batch;
    seam::inject(app, p, kind, path, old)
}

fn expect_backup_hold(
    failures: &mut Vec<String>,
    name: &str,
    app: &App,
    doc: DocHandle,
    source: &Path,
    backup: &Path,
    old_text: &str,
    new_text: &str,
    dirty: bool,
) {
    let info = app.document(doc).expect("info");
    let text = app.document_text(doc).unwrap_or_default();
    let save = app.save_document(doc).map_err(|e| e.code);
    let backup_text = disk_text(backup);
    let mid_ok = info.path == source
        && info.conflict == ConflictView::DeletedOnDisk
        && info.dirty == dirty
        && text == old_text
        && backup_text == "v1\n"
        && save == Err(ErrorCode::Conflict);
    let mid_detail = format!(
        "path={} view={:?} dirty={} text={text:?} backup={backup_text:?} save={save:?}",
        info.path.strip_prefix(app_path_root(source)).unwrap_or(&info.path).display(),
        info.conflict,
        info.dirty
    );
    // rewrite source then check final state at source
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(source, new_text).unwrap();
    inject(app, project_of(app, doc), FsEventKind::Created, source, None, 99);
    inject(app, project_of(app, doc), FsEventKind::Modified, source, None, 99);
    let info2 = app.document(doc).expect("info2");
    let text2 = app.document_text(doc).unwrap_or_default();
    let save2 = app.save_document(doc).map_err(|e| e.code);
    let final_ok = if dirty {
        info2.path == source
            && info2.conflict == ConflictView::ChangedOnDisk
            && info2.dirty
            && text2 == old_text
            && disk_text(source) == new_text
            && disk_text(backup) == "v1\n"
            && save2 == Err(ErrorCode::Conflict)
    } else {
        info2.path == source
            && info2.conflict == ConflictView::Clean
            && !info2.dirty
            && text2 == new_text
            && disk_text(source) == new_text
            && disk_text(backup) == "v1\n"
    };
    let detail = format!(
        "mid_ok={mid_ok} ({mid_detail}) final_ok={final_ok} path2={} view2={:?} dirty2={} text2={text2:?} save2={save2:?}",
        info2.path.strip_prefix(app_path_root(source)).unwrap_or(&info2.path).display(),
        info2.conflict,
        info2.dirty
    );
    check(failures, name, mid_ok && final_ok, detail);
}

fn app_path_root(p: &Path) -> &Path {
    let mut cur = p;
    while let Some(parent) = cur.parent() {
        if parent.parent().is_none() {
            return cur;
        }
        cur = parent;
    }
    p
}

fn project_of(app: &App, doc: DocHandle) -> ProjectHandle {
    seam::doc_project(app, doc).expect("doc project")
}

fn nested_exact_dir_backup(failures: &mut Vec<String>) {
    for dirty in [false, true] {
        for order in ["dir-first", "file-first"] {
            let files = vec![("d/sub/f.txt".to_string(), "v1\n".to_string())];
            let (fx, app, p, docs) = settled_docs(&format!("w62-nested-exact-{dirty}-{order}"), &files, &[dirty]);
            let old_dir = fx.root.join("d");
            let bak_dir = fx.root.join("d~");
            let src = old_dir.join("sub/f.txt");
            let dst = bak_dir.join("sub/f.txt");
            std::fs::rename(&old_dir, &bak_dir).unwrap();
            if order == "dir-first" {
                inject(&app, p, FsEventKind::Renamed, &bak_dir, Some(&old_dir), 1);
                inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
            } else {
                inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
                inject(&app, p, FsEventKind::Renamed, &bak_dir, Some(&old_dir), 1);
            }
            expect_backup_hold(
                failures,
                &format!("w62-nested-exact-dir-backup-rename-{order}-dirty{dirty}"),
                &app,
                docs[0],
                &src,
                &dst,
                if dirty { "USER EDITS 0\n" } else { "v1\n" },
                "NEW\n",
                dirty,
            );
        }
    }
}

fn nested_inner_dir_backup(failures: &mut Vec<String>) {
    for dirty in [false, true] {
        for order in ["dir-first", "file-first"] {
            let files = vec![("d/sub/f.txt".to_string(), "v1\n".to_string())];
            let (fx, app, p, docs) = settled_docs(&format!("w62-nested-inner-{dirty}-{order}"), &files, &[dirty]);
            let old_dir = fx.root.join("d/sub");
            let bak_dir = fx.root.join("d/sub~");
            let src = old_dir.join("f.txt");
            let dst = bak_dir.join("f.txt");
            std::fs::rename(&old_dir, &bak_dir).unwrap();
            if order == "dir-first" {
                inject(&app, p, FsEventKind::Renamed, &bak_dir, Some(&old_dir), 1);
                inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
            } else {
                inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
                inject(&app, p, FsEventKind::Renamed, &bak_dir, Some(&old_dir), 1);
            }
            expect_backup_hold(
                failures,
                &format!("w62-nested-inner-dir-backup-rename-{order}-dirty{dirty}"),
                &app,
                docs[0],
                &src,
                &dst,
                if dirty { "USER EDITS 0\n" } else { "v1\n" },
                "NEW\n",
                dirty,
            );
        }
    }
}

fn nested_unpaired_dir_backup(failures: &mut Vec<String>) {
    for dirty in [false, true] {
        // same-batch
        let files = vec![("d/sub/f.txt".to_string(), "v1\n".to_string())];
        let (fx, app, p, docs) = settled_docs(&format!("w62-nested-unpaired-same-{dirty}"), &files, &[dirty]);
        let old_dir = fx.root.join("d");
        let bak_dir = fx.root.join("d~");
        let src = old_dir.join("sub/f.txt");
        let dst = bak_dir.join("sub/f.txt");
        std::fs::rename(&old_dir, &bak_dir).unwrap();
        inject(&app, p, FsEventKind::Removed, &old_dir, None, 1);
        inject(&app, p, FsEventKind::Created, &bak_dir, None, 1);
        inject(&app, p, FsEventKind::Created, &dst, None, 1);
        expect_backup_hold(
            failures,
            &format!("w62-nested-unpaired-same-batch-backup-dirty{dirty}"),
            &app,
            docs[0],
            &src,
            &dst,
            if dirty { "USER EDITS 0\n" } else { "v1\n" },
            "NEW\n",
            dirty,
        );
        // cross-batch
        let files = vec![("d/sub/f.txt".to_string(), "v1\n".to_string())];
        let (fx, app, p, docs) = settled_docs(&format!("w62-nested-unpaired-cross-{dirty}"), &files, &[dirty]);
        let old_dir = fx.root.join("d");
        let bak_dir = fx.root.join("d~");
        let src = old_dir.join("sub/f.txt");
        let dst = bak_dir.join("sub/f.txt");
        std::fs::rename(&old_dir, &bak_dir).unwrap();
        inject(&app, p, FsEventKind::Removed, &old_dir, None, 1);
        inject(&app, p, FsEventKind::Created, &bak_dir, None, 2);
        inject(&app, p, FsEventKind::Created, &dst, None, 3);
        expect_backup_hold(
            failures,
            &format!("w62-nested-unpaired-cross-batch-backup-dirty{dirty}"),
            &app,
            docs[0],
            &src,
            &dst,
            if dirty { "USER EDITS 0\n" } else { "v1\n" },
            "NEW\n",
            dirty,
        );
        // find_late_pair
        let files = vec![("d/sub/f.txt".to_string(), "v1\n".to_string())];
        let (fx, app, p, docs) = settled_docs(&format!("w62-nested-late-{dirty}"), &files, &[dirty]);
        let old_dir = fx.root.join("d");
        let bak_dir = fx.root.join("d~");
        let src = old_dir.join("sub/f.txt");
        let dst = bak_dir.join("sub/f.txt");
        std::fs::rename(&old_dir, &bak_dir).unwrap();
        inject(&app, p, FsEventKind::Modified, &src, None, 1);
        expect_backup_hold(
            failures,
            &format!("w62-nested-find-late-pair-backup-dirty{dirty}"),
            &app,
            docs[0],
            &src,
            &dst,
            if dirty { "USER EDITS 0\n" } else { "v1\n" },
            "NEW\n",
            dirty,
        );
        // per-file events after dir event in later batches
        let files = vec![("d/sub/f.txt".to_string(), "v1\n".to_string())];
        let (fx, app, p, docs) = settled_docs(&format!("w62-nested-cross-batch-events-{dirty}"), &files, &[dirty]);
        let old_dir = fx.root.join("d");
        let bak_dir = fx.root.join("d~");
        let src = old_dir.join("sub/f.txt");
        let dst = bak_dir.join("sub/f.txt");
        std::fs::rename(&old_dir, &bak_dir).unwrap();
        inject(&app, p, FsEventKind::Renamed, &bak_dir, Some(&old_dir), 1);
        inject(&app, p, FsEventKind::Created, &dst, None, 2);
        inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 3);
        expect_backup_hold(
            failures,
            &format!("w62-nested-per-file-events-after-dir-cross-batch-dirty{dirty}"),
            &app,
            docs[0],
            &src,
            &dst,
            if dirty { "USER EDITS 0\n" } else { "v1\n" },
            "NEW\n",
            dirty,
        );
    }
}

fn backup_shaped_not_renamed_controls(failures: &mut Vec<String>) {
    // destination name has backup shape but is not a backup of the source name
    let files = vec![("x.txt".to_string(), "v1\n".to_string())];
    let (fx, app, p, docs) = settled_docs("w62-ctrl-other-backup-name", &files, &[false]);
    let src = fx.root.join("x.txt");
    let dst = fx.root.join("y~");
    std::fs::rename(&src, &dst).unwrap();
    inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
    let i = app.document(docs[0]).unwrap();
    check(
        failures,
        "control-w62-rename-to-backup-shaped-name-of-another-source-follows",
        i.path == dst && i.conflict == ConflictView::Clean,
        format!("path={:?} view={:?}", i.path.file_name().unwrap_or_default().to_string_lossy(), i.conflict),
    );
    // move a file into a directory whose name is backup-shaped but is not derived from a renamed ancestor
    let files = vec![("z.txt".to_string(), "v1\n".to_string())];
    let (fx, app, p, docs) = settled_docs("w62-ctrl-move-into-backup-shaped-dir", &files, &[false]);
    let src = fx.root.join("z.txt");
    let dir = fx.root.join("d~");
    std::fs::create_dir_all(&dir).unwrap();
    let dst = dir.join("z.txt");
    std::fs::rename(&src, &dst).unwrap();
    inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
    let i = app.document(docs[0]).unwrap();
    check(
        failures,
        "control-w62-move-file-into-backup-shaped-dir-not-derived-from-source-follows",
        i.path == dst && i.conflict == ConflictView::Clean,
        format!("path={:?} view={:?}", i.path.strip_prefix(&fx.root).unwrap_or(&i.path).display(), i.conflict),
    );
}

fn multi_component_backup_ancestor(failures: &mut Vec<String>) {
    for dirty in [false, true] {
        // outer genuine move d->e plus inner backup-shaped dir rename sub->sub~
        let files = vec![("d/sub/f.txt".to_string(), "v1\n".to_string())];
        let (fx, app, p, docs) = settled_docs(&format!("w62-multi-comp-{dirty}"), &files, &[dirty]);
        let old_d = fx.root.join("d");
        let new_e = fx.root.join("e");
        std::fs::rename(&old_d, &new_e).unwrap();
        let old_sub = new_e.join("sub");
        let new_sub = new_e.join("sub~");
        std::fs::rename(&old_sub, &new_sub).unwrap();
        let src = old_d.join("sub/f.txt");
        let dst = new_sub.join("f.txt");
        inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
        let i = app.document(docs[0]).unwrap();
        let text = app.document_text(docs[0]).unwrap_or_default();
        check(
            failures,
            &format!("w62-attack-multi-component-backup-shaped-ancestor-after-outer-move-dirty{dirty}"),
            i.path == src && i.conflict == ConflictView::DeletedOnDisk,
            format!(
                "path={} (followed_to_backup={}) view={:?} dirty={} text={text:?}",
                i.path.strip_prefix(&fx.root).unwrap_or(&i.path).display(),
                i.path == dst,
                i.conflict,
                i.dirty
            ),
        );
    }
}


fn backup_hold_then_later_events(failures: &mut Vec<String>) {
    for dirty in [false, true] {
        // backup directory later renamed to a non-backup-shaped name
        let files = vec![("d/f.txt".to_string(), "v1\n".to_string())];
        let (fx, app, p, docs) = settled_docs(&format!("w62-hold-then-dir-move-{dirty}"), &files, &[dirty]);
        let old_d = fx.root.join("d");
        let bak_d = fx.root.join("d~");
        let moved_d = fx.root.join("e");
        let src = old_d.join("f.txt");
        let bak_file = bak_d.join("f.txt");
        let moved_file = moved_d.join("f.txt");
        std::fs::rename(&old_d, &bak_d).unwrap();
        inject(&app, p, FsEventKind::Renamed, &bak_d, Some(&old_d), 1);
        let mid = app.document(docs[0]).unwrap();
        let mid_ok = mid.path == src && mid.conflict == ConflictView::DeletedOnDisk;
        std::fs::rename(&bak_d, &moved_d).unwrap();
        inject(&app, p, FsEventKind::Renamed, &moved_d, Some(&bak_d), 2);
        inject(&app, p, FsEventKind::Renamed, &moved_file, Some(&bak_file), 2);
        let info = app.document(docs[0]).unwrap();
        let text = app.document_text(docs[0]).unwrap_or_default();
        check(
            failures,
            &format!("w62-attack-backup-held-dir-then-backup-dir-renamed-away-dirty{dirty}"),
            mid_ok && info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == if dirty { "USER EDITS 0\n" } else { "v1\n" } && disk_text(&moved_file) == "v1\n",
            format!("mid_ok={mid_ok} path={} followed_backup={} view={:?} dirty={} text={text:?} backup={:?}", info.path.strip_prefix(&fx.root).unwrap_or(&info.path).display(), info.path == moved_file, info.conflict, info.dirty, disk_text(&moved_file)),
        );

        // backup file later renamed out of the backup directory to another directory
        let files = vec![("d/f.txt".to_string(), "v1\n".to_string())];
        let (fx, app, p, docs) = settled_docs(&format!("w62-hold-then-file-move-{dirty}"), &files, &[dirty]);
        let old_d = fx.root.join("d");
        let bak_d = fx.root.join("d~");
        let other = fx.root.join("other");
        let src = old_d.join("f.txt");
        let bak_file = bak_d.join("f.txt");
        let moved_file = other.join("f.txt");
        std::fs::rename(&old_d, &bak_d).unwrap();
        inject(&app, p, FsEventKind::Renamed, &bak_d, Some(&old_d), 1);
        let mid = app.document(docs[0]).unwrap();
        let mid_ok = mid.path == src && mid.conflict == ConflictView::DeletedOnDisk;
        std::fs::create_dir_all(&other).unwrap();
        std::fs::rename(&bak_file, &moved_file).unwrap();
        inject(&app, p, FsEventKind::Renamed, &moved_file, Some(&bak_file), 2);
        let info = app.document(docs[0]).unwrap();
        let text = app.document_text(docs[0]).unwrap_or_default();
        check(
            failures,
            &format!("w62-attack-backup-held-file-then-backup-file-renamed-away-dirty{dirty}"),
            mid_ok && info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == if dirty { "USER EDITS 0\n" } else { "v1\n" } && disk_text(&moved_file) == "v1\n",
            format!("mid_ok={mid_ok} path={} followed_backup={} view={:?} dirty={} text={text:?} backup={:?}", info.path.strip_prefix(&fx.root).unwrap_or(&info.path).display(), info.path == moved_file, info.conflict, info.dirty, disk_text(&moved_file)),
        );
    }
}

fn watcher_scenario(label: &str, ops: impl FnOnce(&Path, &Path, &Path, &Path)) -> (PathBuf, Option<PathBuf>, Vec<String>) {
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
    let mut batches = Vec::new();
    while Instant::now() < deadline {
        match w.recv_timeout(Duration::from_millis(150)) {
            Ok(Some(ev)) => batches.push(format!("{ev:?}")),
            _ => {}
        }
    }
    (a, w.only().map(Path::to_path_buf), batches)
}

fn direct_watcher_diag() {
    let (a, only, batches) = watcher_scenario("w62-diag-rename-remove", |a, b, _c, _d| {
        std::fs::rename(a, b).unwrap();
        std::fs::remove_file(b).unwrap();
    });
    info("w62-diag-rename-remove", format!("a={} only={:?} batches={batches:?}", a.file_name().unwrap().to_string_lossy(), only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string())));

    let (_a, only, batches) = watcher_scenario("w62-diag-rename-remove-recreate", |a, b, _c, _d| {
        std::fs::rename(a, b).unwrap();
        std::fs::remove_file(b).unwrap();
        std::fs::write(a, "v2\n").unwrap();
    });
    info("w62-diag-rename-remove-recreate", format!("only={:?} batches={batches:?}", only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string())));

    let (_a, only, batches) = watcher_scenario("w62-diag-chain-remove", |a, b, c, _d| {
        std::fs::rename(a, b).unwrap();
        std::fs::rename(b, c).unwrap();
        std::fs::remove_file(c).unwrap();
    });
    info("w62-diag-chain-remove", format!("only={:?} batches={batches:?}", only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string())));

    let (_a, only, batches) = watcher_scenario("w62-diag-old-recreate", |a, b, _c, _d| {
        std::fs::rename(a, b).unwrap();
        std::fs::write(a, "old-recreated\n").unwrap();
    });
    info("w62-diag-old-recreate", format!("only={:?} batches={batches:?}", only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string())));

    let (_a, only, batches) = watcher_scenario("w62-diag-atomic-extra-candidate", |a, b, _c, d| {
        let tmp = d.join(".b.tmp");
        std::fs::rename(a, b).unwrap();
        std::fs::write(&tmp, "v2\n").unwrap();
        std::fs::rename(&tmp, b).unwrap();
        std::fs::write(d.join("other.txt"), "other\n").unwrap();
    });
    info("w62-diag-atomic-extra-candidate", format!("only={:?} batches={batches:?}", only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string())));

    let (_a, only, batches) = watcher_scenario("w62-diag-rename-remove-create-sibling", |a, b, _c, d| {
        std::fs::rename(a, b).unwrap();
        std::fs::remove_file(b).unwrap();
        std::fs::write(d.join("sibling.txt"), "sib\n").unwrap();
    });
    info("w62-diag-rename-remove-create-sibling", format!("only={:?} batches={batches:?}", only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string())));

    let (_a, only, batches) = watcher_scenario("w62-diag-remove-create-sibling", |a, _b, _c, d| {
        std::fs::remove_file(a).unwrap();
        std::fs::write(d.join("sibling.txt"), "sib\n").unwrap();
    });
    info("w62-diag-remove-create-sibling", format!("only={:?} batches={batches:?}", only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string())));

    let (_a, only, batches) = watcher_scenario("w62-diag-rename-back", |a, b, _c, _d| {
        std::fs::rename(a, b).unwrap();
        std::fs::rename(b, a).unwrap();
    });
    info("w62-diag-rename-back", format!("only={:?} batches={batches:?}", only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string())));

    let (_a, only, batches) = watcher_scenario("w62-diag-chain-write", |a, b, c, _d| {
        std::fs::rename(a, b).unwrap();
        std::fs::rename(b, c).unwrap();
        std::fs::write(c, "v2\n").unwrap();
    });
    info("w62-diag-chain-write", format!("only={:?} batches={batches:?}", only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string())));
}


struct WatchRun {
    a: PathBuf,
    b: PathBuf,
    c: PathBuf,
    dir: PathBuf,
    only: Option<PathBuf>,
    events: Vec<WatchEvent>,
}

fn direct_watch_run(
    label: &str,
    ops: impl FnOnce(&Path, &Path, &Path, &Path),
) -> WatchRun {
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

fn ro_doc(label: &str) -> (Fx, PathBuf, App, DocHandle, ProjectHandle, bool) {
    let fx = fixture(label);
    let dir = fx.base.join("docs");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("watched.txt");
    std::fs::write(&file, "v1\n").unwrap();
    let app = new_app(&fx.storage);
    let doc = app.open_document_read_only(&file).expect("open ro");
    let p = seam::doc_project(&app, doc).expect("project");
    let installed = wait_watcher(&app, p);
    let _ = settle(&app, 1);
    (fx, file, app, doc, p, installed)
}

fn same_batch_retarget_attacks(failures: &mut Vec<String>) {
    // rename + atomic replace (dot and non-dot temp) regression
    for temp in [".b.tmp", "tmp.txt"] {
        let run = direct_watch_run(&format!("w62-atomic-{temp}"), |a, b, _c, d| {
            let t = d.join(temp);
            std::fs::rename(a, b).unwrap();
            std::fs::write(&t, "v2\n").unwrap();
            std::fs::rename(&t, b).unwrap();
        });
        let ev = flat(&run.events);
        let has_rename = ev.iter().any(|e| e.kind == FsEventKind::Renamed && e.old_path.as_deref() == Some(run.a.as_path()) && e.path == run.b);
        let has_write = ev.iter().any(|e| e.kind != FsEventKind::Renamed && e.path == run.b);
        let followed = run.only.as_deref() == Some(run.b.as_path()) && has_rename && has_write;
        let stayed = run.only.as_deref() == Some(run.a.as_path())
            && !has_rename
            && (run.events.iter().any(|e| matches!(e, WatchEvent::RescanNeeded))
                || ev.iter().all(|e| e.path == run.a));
        check(
            failures,
            &format!("w71-single-file-atomic-replace-{}-follows-only-an-explicit-rename", if temp.starts_with('.') { "dot" } else { "plain" }),
            followed || stayed,
            format!("only={:?} events={:?}", run.only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string()), run.events),
        );
    }

    // rename chain A->B->C without write
    let run = direct_watch_run("w62-chain-no-write", |a, b, c, _d| {
        std::fs::rename(a, b).unwrap();
        std::fs::rename(b, c).unwrap();
    });
    let ev = flat(&run.events);
    let chain_ok = run.only.as_deref() == Some(run.c.as_path())
        && ev.iter().any(|e| e.kind == FsEventKind::Renamed && e.old_path.as_deref() == Some(run.a.as_path()) && e.path == run.c)
        && ev.iter().all(|e| e.path == run.c || e.old_path.as_deref() == Some(run.a.as_path()));
    check(
        failures,
        "w62-single-file-chain-rename-a-b-c-retargets-to-final",
        chain_ok,
        format!("only={:?} events={:?}", run.only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string()), run.events),
    );

    // app detached RO chain rename without write
    let (fx, file, app, doc, _p, installed) = ro_doc("w62-ro-chain-no-write");
    let mid = file.parent().unwrap().join("mid.txt");
    let fin = file.parent().unwrap().join("final.txt");
    std::fs::rename(&file, &mid).unwrap();
    std::fs::rename(&mid, &fin).unwrap();
    let _ = settle(&app, 2);
    let info = app.document(doc).unwrap();
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "w62-detached-ro-chain-rename-without-write-follows-to-final",
        installed && info.path == fin && info.conflict == ConflictView::Clean && text == "v1\n",
        format!("path={:?} text={text:?} view={:?}", info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict),
    );
    let _ = fx;

    // rename + delete of the new name: never silent; then old-name recreate recovers
    let (fx, file, app, doc, _p, installed) = ro_doc("w62-ro-rename-delete");
    let dir = file.parent().unwrap().to_path_buf();
    let renamed = dir.join("renamed.txt");
    std::fs::rename(&file, &renamed).unwrap();
    std::fs::remove_file(&renamed).unwrap();
    let ev1 = settle(&app, 2);
    let info = app.document(doc).unwrap();
    let saw_rescan1 = ev1.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
    let mid_ok = installed && (info.conflict == ConflictView::DeletedOnDisk || saw_rescan1) && !info.path.exists();
    std::fs::write(&file, "v3\n").unwrap();
    let ev2 = settle(&app, 2);
    let info2 = app.document(doc).unwrap();
    let text2 = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "w62-detached-ro-same-batch-rename-then-delete-new-name-not-silent-and-old-recreate-observed",
        mid_ok && info2.path == file && info2.conflict == ConflictView::Clean && text2 == "v3\n",
        format!(
            "mid path={:?} view={:?} events={} | after_recreate path={:?} view={:?} text={text2:?} events={}",
            info.path.file_name().unwrap_or_default().to_string_lossy(),
            info.conflict,
            short(&ev1, doc),
            info2.path.file_name().unwrap_or_default().to_string_lossy(),
            info2.conflict,
            short(&ev2, doc)
        ),
    );
    let _ = fx;

    // rename + delete of new name + recreate old name in the same debounce window
    let (fx, file, app, doc, _p, installed) = ro_doc("w62-ro-rename-delete-recreate");
    let dir = file.parent().unwrap().to_path_buf();
    let renamed = dir.join("renamed.txt");
    std::fs::rename(&file, &renamed).unwrap();
    std::fs::remove_file(&renamed).unwrap();
    std::fs::write(&file, "v2\n").unwrap();
    let ev = settle(&app, 2);
    let info = app.document(doc).unwrap();
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "w62-detached-ro-same-batch-rename-delete-recreate-old-reloads-recreated-text",
        installed && info.path == file && text == "v2\n",
        format!(
            "path={:?} view={:?} text={text:?} disk={:?} events={}",
            info.path.file_name().unwrap_or_default().to_string_lossy(),
            info.conflict,
            disk_text(&file),
            short(&ev, doc)
        ),
    );
    let _ = fx;

    // rename chain A->B->C then delete C: not silent (must not stay Clean at missing C)
    let (fx, file, app, doc, _p, installed) = ro_doc("w62-ro-chain-delete");
    let dir = file.parent().unwrap().to_path_buf();
    let mid = dir.join("mid.txt");
    let fin = dir.join("final.txt");
    std::fs::rename(&file, &mid).unwrap();
    std::fs::rename(&mid, &fin).unwrap();
    std::fs::remove_file(&fin).unwrap();
    let ev = settle(&app, 2);
    let info = app.document(doc).unwrap();
    let saw_rescan = ev.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
    let not_silent = saw_rescan || !(info.conflict == ConflictView::Clean && !info.path.exists());
    std::fs::write(&file, "v4\n").unwrap();
    let ev2 = settle(&app, 2);
    let info2 = app.document(doc).unwrap();
    let text2 = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "w62-detached-ro-same-batch-chain-rename-then-delete-final-not-silent",
        installed && not_silent && info2.path == file && info2.conflict == ConflictView::Clean && text2 == "v4\n",
        format!(
            "mid path={:?} exists={} view={:?} events={} | after_recreate path={:?} view={:?} text={text2:?} events={}",
            info.path.file_name().unwrap_or_default().to_string_lossy(),
            info.path.exists(),
            info.conflict,
            short(&ev, doc),
            info2.path.file_name().unwrap_or_default().to_string_lossy(),
            info2.conflict,
            short(&ev2, doc)
        ),
    );
    let _ = fx;

    // unrelated sibling created in the same window as rename+delete of the new name
    let run = direct_watch_run("w62-hijack-sibling", |a, b, _c, d| {
        std::fs::rename(a, b).unwrap();
        std::fs::remove_file(b).unwrap();
        std::fs::write(d.join("sibling.txt"), "sib\\n").unwrap();
    });
    let ev = flat(&run.events);
    let sibling = run.dir.join("sibling.txt");
    let followed_sibling = run.only.as_deref() == Some(sibling.as_path())
        || ev.iter().any(|e| e.kind == FsEventKind::Renamed && e.old_path.as_deref() == Some(run.a.as_path()) && e.path == sibling);
    let has_rescan = run.events.iter().any(|e| matches!(e, WatchEvent::RescanNeeded));
    check(
        failures,
        "w62-single-file-rename-delete-then-unrelated-sibling-create-does-not-hijack-watch",
        !followed_sibling && (run.only.as_deref() == Some(run.a.as_path()) || has_rescan),
        format!("only={:?} events={:?}", run.only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string()), run.events),
    );

    let (fx, file, app, doc, _p, installed) = ro_doc("w62-ro-hijack-sibling");
    let dir = file.parent().unwrap().to_path_buf();
    let renamed = dir.join("renamed.txt");
    let sibling = dir.join("sibling.txt");
    std::fs::rename(&file, &renamed).unwrap();
    std::fs::remove_file(&renamed).unwrap();
    std::fs::write(&sibling, "sib\\n").unwrap();
    let ev = settle(&app, 2);
    let info = app.document(doc).unwrap();
    let text = app.document_text(doc).unwrap_or_default();
    let saw_rescan2 = ev.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
    check(
        failures,
        "w62-detached-ro-rename-delete-then-unrelated-sibling-create-does-not-repath-doc",
        installed && info.path != sibling && info.path == file && (info.conflict == ConflictView::DeletedOnDisk || saw_rescan2),
        format!(
            "path={:?} view={:?} text={text:?} disk={:?} events={}",
            info.path.file_name().unwrap_or_default().to_string_lossy(),
            info.conflict,
            disk_text(&sibling),
            short(&ev, doc)
        ),
    );
    let _ = fx;

    // old-name recreation alongside a successful rename: follows B, drops A noise
    let run = direct_watch_run("w62-old-recreate", |a, b, _c, _d| {
        std::fs::rename(a, b).unwrap();
        std::fs::write(a, "old-recreated\n").unwrap();
    });
    let ev = flat(&run.events);
    let follows_b = run.only.as_deref() == Some(run.b.as_path())
        && ev.iter().any(|e| e.kind == FsEventKind::Renamed && e.path == run.b)
        && ev.iter().all(|e| e.path != run.a);
    let no_spurious_content = ev.iter().all(|e| e.kind == FsEventKind::Renamed);
    check(
        failures,
        "w62-single-file-old-name-recreate-follows-new-name-and-drops-old-noise",
        follows_b,
        format!("only={:?} events={:?}", run.only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string()), run.events),
    );
    check(
        failures,
        "w62-single-file-old-name-recreate-emits-no-spurious-content-event-at-new-name",
        follows_b && no_spurious_content,
        format!("only={:?} events={:?}", run.only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string()), run.events),
    );

    // RescanNeeded instead of silence: rename+atomic replace plus another sibling file
    // in the same debounce window makes the target ambiguous; must not emit silence.
    let run = direct_watch_run("w62-rescan-not-silence", |a, b, _c, d| {
        let tmp = d.join(".b.tmp");
        std::fs::rename(a, b).unwrap();
        std::fs::write(&tmp, "v2\n").unwrap();
        std::fs::rename(&tmp, b).unwrap();
        std::fs::write(d.join("other.txt"), "other\n").unwrap();
    });
    let ev = flat(&run.events);
    let has_rescan = run.events.iter().any(|e| matches!(e, WatchEvent::RescanNeeded));
    let all_empty = run.events.iter().all(|e| matches!(e, WatchEvent::Batch(b) if b.is_empty()));
    let followed = run.only.as_deref() == Some(run.b.as_path())
        && ev.iter().any(|e| e.kind == FsEventKind::Renamed && e.old_path.as_deref() == Some(run.a.as_path()) && e.path == run.b)
        && ev.iter().any(|e| e.kind != FsEventKind::Renamed && e.path == run.b);
    check(
        failures,
        "w71-single-file-rename-atomic-replace-plus-sibling-follows-only-an-explicit-rename-never-silently-stays",
        followed || (has_rescan && !all_empty && run.only.as_deref() == Some(run.a.as_path())),
        format!("only={:?} events={:?}", run.only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string()), run.events),
    );

    // app detached RO RescanNeeded delivery for the same ambiguous-atomic scenario
    let (fx, file, app, doc, _p, installed) = ro_doc("w62-ro-rescan");
    let dir = file.parent().unwrap().to_path_buf();
    let renamed = dir.join("renamed.txt");
    let tmp = dir.join(".renamed.tmp");
    std::fs::rename(&file, &renamed).unwrap();
    std::fs::write(&tmp, "v2\n").unwrap();
    std::fs::rename(&tmp, &renamed).unwrap();
    std::fs::write(dir.join("other.txt"), "other\n").unwrap();
    let ev = settle(&app, 2);
    let saw_rescan = ev.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
    let info = app.document(doc).unwrap();
    let followed = info.path == renamed && app.document_text(doc).unwrap_or_default() == "v2\n";
    let surfaced = saw_rescan && info.path == file && info.conflict == ConflictView::DeletedOnDisk;
    check(
        failures,
        "w71-detached-ro-rename-atomic-replace-plus-sibling-follows-only-an-explicit-rename-or-is-surfaced",
        installed && (followed || surfaced),
        format!("path={:?} view={:?} events={}", info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict, short(&ev, doc)),
    );
    let _ = fx;
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let filter = |name: &str| only.as_deref().is_none_or(|o| o == "w62" || name.contains(o));
    if filter("w62backup") {
        nested_exact_dir_backup(failures);
        nested_inner_dir_backup(failures);
        nested_unpaired_dir_backup(failures);
        backup_shaped_not_renamed_controls(failures);
        multi_component_backup_ancestor(failures);
        backup_hold_then_later_events(failures);
    }
    if filter("w62retarget") {
        same_batch_retarget_attacks(failures);
    }
    if only.as_deref() == Some("w62diag") {
        direct_watcher_diag();
    }
}
