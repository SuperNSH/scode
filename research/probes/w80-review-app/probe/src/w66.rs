use super::*;
use scode_workspace::{FsEventKind, Encoding, Watcher as RealWatcher, WatchEvent as RealWatchEvent};
use watch_seam::{Watcher as SeamWatcher, WatchEvent as SeamWatchEvent, FsEventKind as SeamKind};
use notify::event::{CreateKind, ModifyKind, RemoveKind, RenameMode};
use notify::EventKind;
use notify_debouncer_full::DebouncedEvent;

fn quick_doc2(label: &str, rel: &str, dirty: bool) -> (Fx, PathBuf, App, ProjectHandle, DocHandle) {
    let fx = fixture(label);
    let src = write_text(&fx.root, rel, "v1\n");
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    wait_watcher_installed(&app, p);
    let doc = app.open_document(p, &src).expect("open doc");
    if dirty {
        app.document_edited(doc, "USER EDITS\n").unwrap();
    }
    (fx, src, app, p, doc)
}

fn inject_out(app: &App, p: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>, batch: u64) -> Vec<AppEvent> {
    let _ = batch;
    seam::inject(app, p, kind, path, old)
}

fn relp(p: &Path, root: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

pub(crate) fn wait_watcher_installed(app: &App, p: ProjectHandle) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !seam::watcher_installed(app, p) {
        assert!(Instant::now() < deadline, "watcher never installed");
        let _ = app.poll_events(Duration::from_millis(10));
    }
    let _ = app.poll_events(Duration::ZERO);
}

fn hold_file_setup2(label: &str, dirty: bool) -> (Fx, PathBuf, PathBuf, App, ProjectHandle, DocHandle) {
    let (fx, src, app, p, doc) = quick_doc2(label, "d/f.txt", dirty);
    let backup = fx.root.join("d/f.txt~");
    std::fs::rename(&src, &backup).unwrap();
    inject_out(&app, p, FsEventKind::Renamed, &backup, Some(&src), 1);
    let info = app.document(doc).expect("mid");
    assert_eq!(info.path, src, "hold setup path");
    assert_eq!(info.conflict, ConflictView::DeletedOnDisk, "hold setup view");
    (fx, src, backup, app, p, doc)
}

fn hold_dir_setup2(label: &str, dirty: bool) -> (Fx, PathBuf, PathBuf, App, ProjectHandle, DocHandle) {
    let (fx, src, app, p, doc) = quick_doc2(label, "d/f.txt", dirty);
    let d = fx.root.join("d");
    let bak = fx.root.join("d~");
    std::fs::rename(&d, &bak).unwrap();
    inject_out(&app, p, FsEventKind::Renamed, &bak, Some(&d), 1);
    let info = app.document(doc).expect("mid");
    assert_eq!(info.path, src, "hold dir setup path");
    assert_eq!(info.conflict, ConflictView::DeletedOnDisk, "hold dir setup view");
    (fx, src, bak, app, p, doc)
}

fn pair_attacks(failures: &mut Vec<String>) {
    // Identical-content decoy with different identity is refused after source delete.
    {
        let fx = fixture("w66-pair-copy-decoy");
        let src = write_text(&fx.root, "a.txt", "secret\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &src).expect("open");
        let decoy = write_text(&fx.root, "decoy/identical.txt", "secret\n");
        std::fs::remove_file(&src).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None, 1);
        let out2 = inject_out(&app, p, FsEventKind::Created, &decoy, None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let rescan = out2.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. })) || out.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            "w66-pair-identical-copy-decoy-refused",
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == "secret\n" && disk_text(&decoy) == "secret\n",
            format!("path={} view={:?} text={text:?} decoy={:?} rescan={rescan}", relp(&info.path, &fx.root), info.conflict, disk_text(&decoy)),
        );
    }
    // W71: real move + identical-content copy decoy in the same batch is
    // no longer resolved by inode identity; nothing is followed and the
    // removal is surfaced (the real destination is a candidate, followed
    // explicitly in the w71 group).
    {
        let fx = fixture("w66-pair-copy-decoy-move");
        let src = write_text(&fx.root, "a.txt", "secret\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &src).expect("open");
        let decoy = write_text(&fx.root, "decoy/identical.txt", "secret\n");
        let dest = fx.root.join("b.txt");
        std::fs::rename(&src, &dest).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None, 1);
        let out2 = inject_out(&app, p, FsEventKind::Created, &decoy, None, 1);
        let out3 = inject_out(&app, p, FsEventKind::Created, &dest, None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let rescan = out.iter().chain(out2.iter()).chain(out3.iter()).any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            "w66-pair-identical-copy-decoy-with-real-move-not-followed",
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == "secret\n" && rescan && disk_text(&dest) == "secret\n" && disk_text(&decoy) == "secret\n",
            format!("path={} view={:?} text={text:?} decoy={:?} rescan={rescan}", relp(&info.path, &fx.root), info.conflict, disk_text(&decoy)),
        );
    }
    // Truncated/padded content at a same-inode rename is refused (pairing needs content hash).
    for (label, newbytes) in [("trunc", "alph"), ("pad", "alpha\n\n")] {
        let fx = fixture(&format!("w66-pair-{label}"));
        let src = write_text(&fx.root, "a.txt", "alpha\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &src).expect("open");
        let dest = fx.root.join("b.txt");
        std::fs::rename(&src, &dest).unwrap();
        std::fs::write(&dest, newbytes).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None, 1);
        let out2 = inject_out(&app, p, FsEventKind::Created, &dest, None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let rescan = out.iter().chain(out2.iter()).any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            &format!("w66-pair-{label}-variant-refused"),
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == "alpha\n" && rescan && disk_text(&dest) == newbytes,
            format!("path={} view={:?} text={text:?} disk={:?} rescan={rescan}", relp(&info.path, &fx.root), info.conflict, disk_text(&dest)),
        );
    }
    // Encoding change across an unpaired rename must not pair.
    {
        let fx = fixture("w66-pair-enc-rename");
        let src = write_text(&fx.root, "a.txt", "h\u{00e9}llo\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &src).expect("open");
        let dest = fx.root.join("b.txt");
        std::fs::rename(&src, &dest).unwrap();
        std::fs::write(&dest, utf16le_bom("h\u{00e9}llo\n")).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None, 1);
        let out2 = inject_out(&app, p, FsEventKind::Created, &dest, None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let rescan = out.iter().chain(out2.iter()).any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            "w66-pair-encoding-change-across-rename-refused",
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == "h\u{00e9}llo\n" && rescan,
            format!("path={} view={:?} text={text:?} rescan={rescan}", relp(&info.path, &fx.root), info.conflict),
        );
    }
    // W71: an observed encoding change reloads; a later unpaired rename is
    // surfaced, not followed.
    {
        let fx = fixture("w66-pair-enc-follow");
        let src = write_text(&fx.root, "a.txt", "h\u{00e9}llo\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &src).expect("open");
        std::fs::write(&src, utf16le_bom("h\u{00e9}llo\n")).unwrap();
        inject_out(&app, p, FsEventKind::Modified, &src, None, 1);
        let enc = seam::encoding(&app, doc).map(|e| e.0);
        let dest = fx.root.join("b.txt");
        std::fs::rename(&src, &dest).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None, 2);
        let out2 = inject_out(&app, p, FsEventKind::Created, &dest, None, 2);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let rescan = out.iter().chain(out2.iter()).any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            "w66-pair-encoding-change-observed-then-rename-not-followed",
            enc == Some(Encoding::Utf16Le) && info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == "h\u{00e9}llo\n" && rescan,
            format!("enc={enc:?} path={} view={:?} text={text:?} rescan={rescan}", relp(&info.path, &fx.root), info.conflict),
        );
    }
    // W71: after user edits and a save, an unpaired rename of the saved file
    // is surfaced with the saved bytes kept; the old-content decoy is never a
    // candidate.
    {
        let fx = fixture("w66-pair-save-move");
        let src = write_text(&fx.root, "a.txt", "v1\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &src).expect("open");
        app.document_edited(doc, "SAVED EDIT\n").unwrap();
        let saved = app.save_document(doc).map(|r| r.path);
        let decoy = write_text(&fx.root, "decoy/old.txt", "v1\n");
        let moved_dir = fx.root.join("other");
        std::fs::create_dir_all(&moved_dir).unwrap();
        let dest = moved_dir.join("b.txt");
        std::fs::rename(&src, &dest).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None, 1);
        inject_out(&app, p, FsEventKind::Created, &decoy, None, 1);
        inject_out(&app, p, FsEventKind::Created, &dest, None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let rescan = out.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            "w66-pair-after-edit-save-unpaired-rename-not-followed",
            saved.as_ref().is_ok_and(|x| x == &src) && info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == "SAVED EDIT\n" && rescan && disk_text(&decoy) == "v1\n" && disk_text(&dest) == "SAVED EDIT\n",
            format!("saved={saved:?} path={} view={:?} text={text:?} decoy={:?} rescan={rescan}", relp(&info.path, &fx.root), info.conflict, disk_text(&decoy)),
        );
    }
    // FNV-1a 64 collision on short printable files (10 bytes) must not pair different content.
    {
        let m1 = b"BtxMR?\\-! ";
        let m2 = b"8bNWV1%r\"{";
        assert_eq!(hash_bytes(m1), hash_bytes(m2), "probe collision fixture");
        let fx = fixture("w66-pair-fnv-collision");
        let src = write_bytes(&fx.root, "a.txt", m1);
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &src).expect("open");
        let dest = fx.root.join("b.txt");
        std::fs::rename(&src, &dest).unwrap();
        std::fs::write(&dest, m2).unwrap();
        let out = inject_out(&app, p, FsEventKind::Removed, &src, None, 1);
        let out2 = inject_out(&app, p, FsEventKind::Created, &dest, None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let disk = String::from_utf8_lossy(&disk_bytes(&dest)).to_string();
        let rescan = out.iter().chain(out2.iter()).any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        let stale_clean = info.conflict == ConflictView::Clean && text != disk;
        check(
            failures,
            "w66-pair-fnv64-short-file-collision-does-not-pair",
            !stale_clean && info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == String::from_utf8_lossy(m1) && rescan,
            format!("path={} view={:?} dirty={} text={text:?} disk={disk:?} rescan={rescan}", relp(&info.path, &fx.root), info.conflict, info.dirty),
        );
    }
    // Exact Renamed with content changed in the move must not leave Clean stale text.
    {
        let fx = fixture("w66-pair-exact-rename-changed");
        let src = write_text(&fx.root, "a.txt", "v1\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &src).expect("open");
        let dest = fx.root.join("b.txt");
        std::fs::rename(&src, &dest).unwrap();
        std::fs::write(&dest, "v2\n").unwrap();
        let out = inject_out(&app, p, FsEventKind::Renamed, &dest, Some(&src), 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let disk = disk_text(&dest);
        let stale_clean = info.conflict == ConflictView::Clean && text != disk;
        check(
            failures,
            "w66-pair-exact-rename-changed-content-not-stale-clean",
            !stale_clean,
            format!("path={} view={:?} dirty={} text={text:?} disk={disk:?} events={}", relp(&info.path, &fx.root), info.conflict, info.dirty, short(&out, doc)),
        );
    }
    // Hardlink identical-content decoy vs real move: ambiguity must not be guessed by event order.
    {
        let fx = fixture("w66-pair-hardlink-ambiguous");
        let src = write_text(&fx.root, "a.txt", "v1\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &src).expect("open");
        let decoy = fx.root.join("c.txt");
        std::fs::hard_link(&src, &decoy).unwrap();
        let dest = fx.root.join("b.txt");
        std::fs::rename(&src, &dest).unwrap();
        let removed = inject_out(&app, p, FsEventKind::Removed, &src, None, 1);
        let out = inject_out(&app, p, FsEventKind::Created, &decoy, None, 1);
        let out2 = inject_out(&app, p, FsEventKind::Created, &dest, None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let rescan = removed.iter().chain(out.iter()).chain(out2.iter()).any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            "w66-pair-hardlink-decoy-ambiguity-rescans",
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == "v1\n" && rescan,
            format!("path={} view={:?} text={text:?} rescan={rescan}", relp(&info.path, &fx.root), info.conflict),
        );
    }
}


fn hold_attacks(failures: &mut Vec<String>) {
    // W71: no hold memory; a Created event elsewhere after a backup-shaped explicit
    // rename is a plain FileChanged (the rename is explained), never a move.
    // Held backup bytes copied elsewhere (new inode) are refused, clean + dirty.
    for dirty in [false, true] {
        let (fx, src, backup, app, p, doc) = hold_file_setup2(&format!("w66-hold-copy-{dirty}"), dirty);
        let root = fx.root.clone();
        let copied = root.join("other/copied.txt");
        std::fs::create_dir_all(copied.parent().unwrap()).unwrap();
        std::fs::copy(&backup, &copied).unwrap();
        let out = inject_out(&app, p, FsEventKind::Created, &copied, None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let expected_text = if dirty { "USER EDITS\n" } else { "v1\n" };
        let rescan = out.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            &format!("w66-hold-copied-backup-bytes-refused-dirty{dirty}"),
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && info.dirty == dirty && text == expected_text && disk_text(&copied) == "v1\n" && !rescan,
            format!("path={} view={:?} dirty={} text={text:?} copied={:?} rescan={rescan}", relp(&info.path, &root), info.conflict, info.dirty, disk_text(&copied)),
        );
    }
    // Held backup tree copied to a normal directory is refused via content identity.
    {
        let (fx, src, _bak, app, p, doc) = hold_dir_setup2("w66-hold-dir-copy", false);
        let root = fx.root.clone();
        let e = root.join("e");
        std::fs::create_dir_all(&e).unwrap();
        let copied = e.join("f.txt");
        std::fs::copy(root.join("d~/f.txt"), &copied).unwrap();
        inject_out(&app, p, FsEventKind::Created, &e, None, 1);
        let out = inject_out(&app, p, FsEventKind::Created, &copied, None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let rescan = out.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            "w66-hold-dir-copied-backup-tree-refused",
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == "v1\n" && !rescan,
            format!("path={} view={:?} text={text:?} copied={:?} rescan={rescan}", relp(&info.path, &root), info.conflict, disk_text(&copied)),
        );
    }
    // Held backup bytes copied to a sibling normal name then late-pair scan: refused.
    {
        let (fx, src, backup, app, _p, doc) = hold_file_setup2("w66-hold-late-copy", false);
        let root = fx.root.clone();
        let copied = root.join("d/new.txt");
        std::fs::copy(&backup, &copied).unwrap();
        std::fs::remove_file(&backup).unwrap();
        let p = seam::doc_project(&app, doc).expect("project");
        let out = inject_out(&app, p, FsEventKind::Modified, &src, None, 2);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let rescan = out.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            "w66-hold-copied-backup-bytes-late-pair-refused",
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == "v1\n" && rescan,
            format!("path={} view={:?} text={text:?} copied={:?} rescan={rescan}", relp(&info.path, &root), info.conflict, disk_text(&copied)),
        );
    }
    // Genuinely new file with the same bytes as the backup is refused (documented trade-off behavior).
    for dirty in [false, true] {
        let (fx, src, _backup, app, p, doc) = hold_file_setup2(&format!("w66-hold-new-same-{dirty}"), dirty);
        let root = fx.root.clone();
        let newf = write_text(&root, "other/new.txt", "v1\n");
        let out = inject_out(&app, p, FsEventKind::Created, &newf, None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let expected_text = if dirty { "USER EDITS\n" } else { "v1\n" };
        let rescan = out.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            &format!("w66-hold-genuine-new-same-bytes-refused-dirty{dirty}"),
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == expected_text && !rescan && disk_text(&newf) == "v1\n",
            format!("path={} view={:?} text={text:?} new={:?} rescan={rescan}", relp(&info.path, &root), info.conflict, disk_text(&newf)),
        );
    }
    // W71: a lone Removed(source) plus a later Created(moved backup) never moves the doc.
    for dirty in [false, true] {
        let (fx, src, backup, app, p, doc) = hold_file_setup2(&format!("w66-hold-src-removal-{dirty}"), dirty);
        let root = fx.root.clone();
        let other = root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let moved = other.join("f.txt");
        std::fs::rename(&backup, &moved).unwrap();
        inject_out(&app, p, FsEventKind::Removed, &src, None, 1);
        inject_out(&app, p, FsEventKind::Removed, &backup, None, 1);
        let out = inject_out(&app, p, FsEventKind::Created, &moved, None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let expected_text = if dirty { "USER EDITS\n" } else { "v1\n" };
        check(
            failures,
            &format!("w66-hold-source-removal-does-not-unlock-backup-move-dirty{dirty}"),
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && info.dirty == dirty && text == expected_text && disk_text(&moved) == "v1\n",
            format!("path={} followed_backup={} view={:?} dirty={} text={text:?} moved={:?} events={}", relp(&info.path, &root), info.path == moved, info.conflict, info.dirty, disk_text(&moved), short(&out, doc)),
        );
    }
    // Directory hold: same lone source-removal unlock lets the moved backup tree be adopted.
    {
        let (fx, src, bak, app, p, doc) = hold_dir_setup2("w66-hold-dir-src-removal", false);
        let root = fx.root.clone();
        let e = root.join("e");
        std::fs::rename(&bak, &e).unwrap();
        inject_out(&app, p, FsEventKind::Removed, &src, None, 1);
        inject_out(&app, p, FsEventKind::Removed, &bak, None, 1);
        inject_out(&app, p, FsEventKind::Created, &e, None, 1);
        inject_out(&app, p, FsEventKind::Created, &e.join("f.txt"), None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        check(
            failures,
            "w66-hold-dir-source-removal-does-not-unlock-backup-move",
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == "v1\n" && disk_text(&e.join("f.txt")) == "v1\n",
            format!("path={} followed_backup={} view={:?} text={text:?}", relp(&info.path, &root), info.path == e.join("f.txt"), info.conflict)
        );
    }
    // Control: source removal + copied bytes still refused because identity is not positive.
    {
        let (fx, src, backup, app, p, doc) = hold_file_setup2("w66-hold-src-removal-copy", false);
        let root = fx.root.clone();
        let removed = inject_out(&app, p, FsEventKind::Removed, &src, None, 1);
        let copied = root.join("other/copied.txt");
        std::fs::create_dir_all(copied.parent().unwrap()).unwrap();
        std::fs::copy(&backup, &copied).unwrap();
        let out = inject_out(&app, p, FsEventKind::Created, &copied, None, 1);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let rescan = removed.iter().chain(out.iter()).any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        check(
            failures,
            "w66-hold-source-removal-copied-backup-still-refused",
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == "v1\n" && rescan,
            format!("path={} view={:?} text={text:?} rescan={rescan}", relp(&info.path, &root), info.conflict),
        );
    }
    // Control: source reappearance clears the hold and reloads.
    {
        let (fx, src, _backup, app, p, doc) = hold_file_setup2("w66-hold-src-reappear", false);
        let root = fx.root.clone();
        std::fs::write(&src, "v2\n").unwrap();
        inject_out(&app, p, FsEventKind::Created, &src, None, 2);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        check(
            failures,
            "w66-hold-source-reappearance-clears-reloads",
            info.path == src && info.conflict == ConflictView::Clean && text == "v2\n",
            format!("path={} view={:?} text={text:?}", relp(&info.path, &root), info.conflict),
        );
    }
}

fn exact_pred(label: &str, source_rel: &str, dest_rel: &str, expect_hold: bool) -> (bool, String) {
    let fx = fixture(label);
    let src = write_text(&fx.root, source_rel, "v1\n");
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    wait_watcher_installed(&app, p);
    let doc = app.open_document(p, &src).expect("open");
    let dest = fx.root.join(dest_rel);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::rename(&src, &dest).unwrap();
    inject_out(&app, p, FsEventKind::Renamed, &dest, Some(&src), 1);
    let info = app.document(doc).expect("info");
    let text = app.document_text(doc).unwrap_or_default();
    let ok = if expect_hold {
        info.path == src && info.conflict == ConflictView::DeletedOnDisk && text == "v1\n" && disk_text(&dest) == "v1\n"
    } else {
        info.path == dest && info.conflict == ConflictView::Clean && text == "v1\n" && disk_text(&dest) == "v1\n"
    };
    (ok, format!("path={} followed={} view={:?} text={text:?} dest={:?}", relp(&info.path, &fx.root), info.path == dest, info.conflict, disk_text(&dest)))
}

fn predicate_attacks(failures: &mut Vec<String>) {
    let cases = [
        ("w66-pred-depth-increase-nested-backup-dir", "d/sub/f.txt", "d/sub/sub~/f.txt", true),
        ("w66-pred-depth-increase-own-backup-component", "d/sub~/f.txt", "d/sub~/sub~~/f.txt", true),
        ("w66-pred-dir-named-backup-of-basename", "d/f.txt", "d/f.txt~/f.txt", true),
        ("w66-pred-own-backup-component-moved", "d/a~/f.txt", "e/a~/f.txt", false),
        ("w66-pred-own-backup-component-nested-outside", "d/sub~/f.txt", "e/sub~/sub~~/f.txt", true),
        ("w66-pred-shallower-move", "d/sub/f.txt", "e/f.txt", false),
        ("w66-pred-cross-dir-backup-basename-held-per-w73", "d/a.txt", "e/a.txt~", true),
        ("w66-pred-inserted-parent-control", "d/sub/f.txt", "e/inner/sub~/f.txt", true),
    ];
    for (label, src, dest, expect_hold) in cases {
        let (ok, detail) = exact_pred(label, src, dest, expect_hold);
        check(failures, label, ok, format!("expect_hold={expect_hold} {detail}"));
    }
}

fn deb(kind: EventKind, paths: &[&str]) -> DebouncedEvent {
    let mut event = notify::Event::new(kind);
    for path in paths {
        event = event.add_path(PathBuf::from(path));
    }
    DebouncedEvent {
        event,
        time: Instant::now(),
    }
}

fn ro_doc_settled2(label: &str) -> (Fx, PathBuf, App, DocHandle, ProjectHandle, bool) {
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

fn direct_watch_run2(label: &str, ops: impl FnOnce(&Path, &Path, &Path, &Path)) -> (PathBuf, PathBuf, PathBuf, PathBuf, Option<PathBuf>, Vec<RealWatchEvent>) {
    let fx = fixture(label);
    let dir = fx.base.join("w");
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    let c = dir.join("c.txt");
    std::fs::write(&a, "v1\n").unwrap();
    let mut w = RealWatcher::new_single_file(&a, &[]).unwrap();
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
    (dir, a, b, c, w.only().map(Path::to_path_buf), events)
}

fn flat_real(events: &[RealWatchEvent]) -> Vec<scode_workspace::FsEvent> {
    let mut out = Vec::new();
    for ev in events {
        if let RealWatchEvent::Batch(batch) = ev {
            out.extend(batch.iter().cloned());
        }
    }
    out
}

fn watch_attacks(failures: &mut Vec<String>) {
    // Synthetic collapse shape: old-name recreated with SAME content as last-known while
    // sibling B is overwritten (Remove+Create) and A is recreated: silent Batch(Created(A))
    // misses B instead of retargeting or emitting RescanNeeded.
    {
        let fx = fixture("w66-watch-old-same-content");
        let dir = fx.base.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        std::fs::write(&a, "v1\n").unwrap();
        let mut w = SeamWatcher::new_single_file(&a, &[]).unwrap();
        std::fs::write(&b, "v2\n").unwrap();
        let batch = vec![
            deb(EventKind::Remove(RemoveKind::Any), &[b.to_str().unwrap()]),
            deb(EventKind::Create(CreateKind::Any), &[b.to_str().unwrap()]),
            deb(EventKind::Create(CreateKind::Any), &[a.to_str().unwrap()]),
        ];
        let ev = w.convert_probe(batch);
        let followed_b = w.only() == Some(b.as_path());
        let rescan = matches!(&ev, SeamWatchEvent::RescanNeeded);
        let has_write = match &ev {
            SeamWatchEvent::Batch(events) => events.iter().any(|e| e.kind != SeamKind::Renamed && e.path == b),
            _ => false,
        };
        let names_a = match &ev {
            SeamWatchEvent::Batch(events) => events.iter().all(|e| e.path == a),
            _ => true,
        };
        check(
            failures,
            "w66-watch-old-name-recreate-same-content-without-rename-event-is-not-guessed",
            w.only() == Some(a.as_path()) && !followed_b && (rescan || names_a),
            format!("only={:?} followed_b={followed_b} rescan={rescan} events={ev:?}", w.only().map(|p| p.file_name().unwrap().to_string_lossy().to_string())),
        );
    }
    // Synthetic missing-only fallback: sibling Remove+Create (no Modified event) with DIFFERENT
    // content must be refused via content identity and RescanNeeded (W65 W64-04 row).
    {
        let fx = fixture("w66-watch-missing-sibling-diff");
        let dir = fx.base.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let c = dir.join("c.txt");
        std::fs::write(&a, "v1\n").unwrap();
        let mut w = SeamWatcher::new_single_file(&a, &[]).unwrap();
        std::fs::write(&c, "sib2\n").unwrap();
        std::fs::remove_file(&a).unwrap();
        let batch = vec![
            deb(EventKind::Remove(RemoveKind::Any), &[c.to_str().unwrap()]),
            deb(EventKind::Create(CreateKind::Any), &[c.to_str().unwrap()]),
        ];
        let ev = w.convert_probe(batch);
        let followed_c = w.only() == Some(c.as_path());
        let rescan = matches!(&ev, SeamWatchEvent::RescanNeeded);
        check(
            failures,
            "w66-watch-missing-only-sibling-delete-create-diff-content-rescans",
            !followed_c && w.only() == Some(a.as_path()) && rescan,
            format!("only={:?} followed_c={followed_c} rescan={rescan} events={ev:?}", w.only().map(|p| p.file_name().unwrap().to_string_lossy().to_string())),
        );
    }
    // Control: same synthetic shape but sibling content equals last-known stamp retargets.
    {
        let fx = fixture("w66-watch-missing-sibling-same");
        let dir = fx.base.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let c = dir.join("c.txt");
        std::fs::write(&a, "v1\n").unwrap();
        let mut w = SeamWatcher::new_single_file(&a, &[]).unwrap();
        std::fs::write(&c, "v1\n").unwrap();
        std::fs::remove_file(&a).unwrap();
        let batch = vec![
            deb(EventKind::Remove(RemoveKind::Any), &[c.to_str().unwrap()]),
            deb(EventKind::Create(CreateKind::Any), &[c.to_str().unwrap()]),
        ];
        let ev = w.convert_probe(batch);
        let followed_c = w.only() == Some(c.as_path());
        let rescan = matches!(&ev, SeamWatchEvent::RescanNeeded);
        check(
            failures,
            "w66-watch-missing-only-sibling-delete-create-same-content-is-not-a-rename",
            !followed_c && w.only() == Some(a.as_path()) && rescan,
            format!("only={:?} followed_c={followed_c} rescan={rescan} events={ev:?}", w.only().map(|p| p.file_name().unwrap().to_string_lossy().to_string())),
        );
    }
    // Control: Modified event + differing stamp rejects and rescans.
    {
        let fx = fixture("w66-watch-missing-sibling-mod");
        let dir = fx.base.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let c = dir.join("c.txt");
        std::fs::write(&a, "v1\n").unwrap();
        let mut w = SeamWatcher::new_single_file(&a, &[]).unwrap();
        std::fs::write(&c, "sib2\n").unwrap();
        std::fs::remove_file(&a).unwrap();
        let batch = vec![
            deb(EventKind::Remove(RemoveKind::Any), &[c.to_str().unwrap()]),
            deb(EventKind::Create(CreateKind::Any), &[c.to_str().unwrap()]),
            deb(EventKind::Modify(ModifyKind::Any), &[c.to_str().unwrap()]),
        ];
        let ev = w.convert_probe(batch);
        let followed_c = w.only() == Some(c.as_path());
        let rescan = matches!(&ev, SeamWatchEvent::RescanNeeded);
        check(
            failures,
            "w66-watch-missing-only-sibling-modified-diff-content-rescans",
            !followed_c && rescan,
            format!("only={:?} followed_c={followed_c} rescan={rescan} events={ev:?}", w.only().map(|p| p.file_name().unwrap().to_string_lossy().to_string())),
        );
    }
    // Synthetic ambiguity control: two overwrite candidates + old-name recreate rescans.
    {
        let fx = fixture("w66-watch-old-ambiguous");
        let dir = fx.base.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        let c = dir.join("c.txt");
        std::fs::write(&a, "v1\n").unwrap();
        let mut w = SeamWatcher::new_single_file(&a, &[]).unwrap();
        std::fs::write(&a, "old-recreated\n").unwrap();
        std::fs::write(&b, "v2\n").unwrap();
        std::fs::write(&c, "other\n").unwrap();
        let batch = vec![
            deb(EventKind::Remove(RemoveKind::Any), &[b.to_str().unwrap()]),
            deb(EventKind::Create(CreateKind::Any), &[b.to_str().unwrap()]),
            deb(EventKind::Create(CreateKind::Any), &[a.to_str().unwrap()]),
            deb(EventKind::Create(CreateKind::Any), &[c.to_str().unwrap()]),
        ];
        let ev = w.convert_probe(batch);
        let rescan = matches!(&ev, SeamWatchEvent::RescanNeeded);
        let names_a = match &ev {
            SeamWatchEvent::Batch(events) => events.iter().all(|e| e.path == a),
            _ => true,
        };
        check(
            failures,
            "w66-watch-old-name-recreate-ambiguous-without-rename-event-is-not-guessed-control",
            w.only() == Some(a.as_path()) && (rescan || names_a),
            format!("only={:?} rescan={rescan} events={ev:?}", w.only().map(|p| p.file_name().unwrap().to_string_lossy().to_string())),
        );
    }
    // Synthetic: modification at old path then rename to new path; watcher must report
    // the changed content at the new path (otherwise app exact rename leaves stale Clean).
    {
        let fx = fixture("w66-watch-modify-then-rename");
        let dir = fx.base.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        std::fs::write(&a, "v1\n").unwrap();
        let mut w = SeamWatcher::new_single_file(&a, &[]).unwrap();
        std::fs::write(&a, "v2\n").unwrap();
        std::fs::rename(&a, &b).unwrap();
        let batch = vec![
            deb(EventKind::Modify(ModifyKind::Any), &[a.to_str().unwrap()]),
            deb(EventKind::Modify(ModifyKind::Name(RenameMode::Both)), &[a.to_str().unwrap(), b.to_str().unwrap()]),
        ];
        let ev = w.convert_probe(batch);
        let followed_b = w.only() == Some(b.as_path());
        let has_write = match &ev {
            SeamWatchEvent::Batch(events) => events.iter().any(|e| e.kind != SeamKind::Renamed && e.path == b),
            _ => false,
        };
        check(
            failures,
            "w66-watch-modify-then-rename-reports-write-at-new-path",
            followed_b && has_write,
            format!("only={:?} followed_b={followed_b} has_write={has_write} events={ev:?}", w.only().map(|p| p.file_name().unwrap().to_string_lossy().to_string())),
        );
    }
    // Synthetic: FNV64 short-file content-stamp collision makes missing-only fallback
    // retarget to different sibling bytes (same hash+len).
    {
        let m1 = b"BtxMR?\\-! ";
        let m2 = b"8bNWV1%r\"{";
        let fx = fixture("w66-watch-stamp-collision");
        let dir = fx.base.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let c = dir.join("c.txt");
        std::fs::write(&a, m1).unwrap();
        let mut w = SeamWatcher::new_single_file(&a, &[]).unwrap();
        std::fs::write(&c, m2).unwrap();
        std::fs::remove_file(&a).unwrap();
        let batch = vec![
            deb(EventKind::Remove(RemoveKind::Any), &[c.to_str().unwrap()]),
            deb(EventKind::Create(CreateKind::Any), &[c.to_str().unwrap()]),
            deb(EventKind::Modify(ModifyKind::Any), &[c.to_str().unwrap()]),
        ];
        let ev = w.convert_probe(batch);
        let followed_c = w.only() == Some(c.as_path());
        let rescan = matches!(&ev, SeamWatchEvent::RescanNeeded);
        check(
            failures,
            "w66-watch-content-stamp-fnv64-collision-does-not-retarget",
            !followed_c && rescan,
            format!("only={:?} followed_c={followed_c} rescan={rescan} events={ev:?}", w.only().map(|p| p.file_name().unwrap().to_string_lossy().to_string())),
        );
    }
    // Real watcher: write old path v2 then rename in one window; detached RO doc must show v2.
    {
        let (fx, file, app, doc, _p, installed) = ro_doc_settled2("w66-ro-write-then-rename");
        let dir = file.parent().unwrap().to_path_buf();
        let renamed = dir.join("renamed.txt");
        std::fs::write(&file, "v2\n").unwrap();
        std::fs::rename(&file, &renamed).unwrap();
        let ev = settle(&app, 2);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let disk = disk_text(&renamed);
        let ok = installed && info.path == renamed && info.conflict == ConflictView::Clean && text == disk && disk == "v2\n";
        check(
            failures,
            "w66-watch-ro-write-then-rename-reloads-new-content",
            ok,
            format!("installed={installed} path={:?} view={:?} text={text:?} disk={disk:?} events={}", info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict, short(&ev, doc)),
        );
        let _ = fx;
    }
    // Real watcher old-name recreate with SAME content: follows moved file or rescans.
    {
        let (fx, file, app, doc, _p, installed) = ro_doc_settled2("w66-ro-old-same-content");
        let dir = file.parent().unwrap().to_path_buf();
        let renamed = dir.join("renamed.txt");
        let tmp = dir.join(".renamed.tmp");
        std::fs::rename(&file, &renamed).unwrap();
        std::fs::write(&tmp, "v2\n").unwrap();
        std::fs::rename(&tmp, &renamed).unwrap();
        std::fs::write(&file, "v1\n").unwrap();
        let ev = settle(&app, 2);
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        let saw_rescan = ev.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
        let disk = disk_text(&info.path);
        let ok = installed && info.conflict == ConflictView::Clean && text == disk;
        check(
            failures,
            "w66-watch-ro-old-name-recreate-same-content-is-never-stale-clean",
            ok,
            format!("installed={installed} path={:?} view={:?} text={text:?} disk={disk:?} disk_renamed={:?} old={:?} rescan={saw_rescan} events={}", info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict, disk_text(&renamed), disk_text(&file), short(&ev, doc)),
        );
        let _ = fx;
    }
    // Real watcher direct chain: A -> B -> C rename chain with atomic write at C.
    {
        let (root, _a, _b, _c, only, events) = direct_watch_run2("w66-watch-chain-rename", |a, b, _c, d| {
            let c = d.join("c.txt");
            std::fs::rename(a, b).unwrap();
            std::fs::rename(b, &c).unwrap();
            std::fs::write(&c, "v2\n").unwrap();
            std::fs::write(a, "recreated\n").unwrap();
        });
        let c = root.join("c.txt");
        let follows_c = only.as_deref() == Some(c.as_path());
        let ev = flat_real(&events);
        let has_c_write = ev.iter().any(|e| e.kind != scode_workspace::FsEventKind::Renamed && e.path == c);
        check(
            failures,
            "w66-watch-chain-rename-atomic-recreate-follows-final",
            follows_c && has_c_write,
            format!("only={:?} events={events:?}", only.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().to_string())),
        );
    }
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let o = only.as_deref().unwrap_or("w66");
    let all = o == "w66" || o == "w66all";
    let pair = all || o.contains("pair");
    let hold = all || o.contains("hold");
    let pred = all || o.contains("pred");
    let watch = all || o.contains("watch");
    if pair {
        pair_attacks(failures);
    }
    if hold {
        hold_attacks(failures);
    }
    if pred {
        predicate_attacks(failures);
    }
    if watch {
        watch_attacks(failures);
    }
}
