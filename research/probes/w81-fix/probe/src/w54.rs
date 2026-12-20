use super::*;
use scode_workspace::FsEventKind;
use std::os::unix::fs::MetadataExt;

pub(super) fn arm_after_pending_guard(source: &HookedSource) {
    source.skip.store(1, Ordering::SeqCst);
    source.arm.store(true, Ordering::SeqCst);
}

// ---------------------------------------------------------------- 1. one-snapshot mark_saved_current

fn mark_saved_save_paths(failures: &mut Vec<String>) {
    let (fx, app, p, path) = quiet_project("w54-marksaved-save", "a.txt", "base\n");
    let (fake, source, sink) = hooked_pair(900, "base\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    fake.insert_utf16(0, "TYPED ").unwrap();
    let first = app.save_document(doc).expect("control save");
    let info = app.document(doc).unwrap();
    check(
        failures,
        "control-w54-01-shared-save-without-a-keystroke-in-the-window-marks-clean",
        !info.dirty && disk_text(&path) == "TYPED base\n" && fake.saved_revision() == fake.revision() && first.revision == fake.revision() && seam::saved_revision(&app, doc) == Some(fake.saved_revision()),
        format!("dirty={} disk={:?} saved_rev={:?} rev={:?} report_rev={:?}", info.dirty, disk_text(&path), fake.saved_revision(), fake.revision(), first.revision),
    );
    fake.insert_utf16(0, "MORE ").unwrap();
    let saved_before = fake.saved_revision();
    arm_after_pending_guard(&source);
    let report = app.save_document(doc).expect("race save must not be refused");
    let fired = source.fired.load(Ordering::SeqCst);
    let info = app.document(doc).unwrap();
    let disk = disk_text(&path);
    let fs = seam::file_state(&app, doc).unwrap();
    let fake_text = fake.text();
    check(
        failures,
        "attack-w54-01-save-keystroke-between-the-write-and-the-mark-stays-dirty-and-unmarked",
        fired == 1
            && info.dirty
            && fake.text() == "MORE TYPED base\nX"
            && disk == "MORE TYPED base\n"
            && fake.saved_revision() == saved_before
            && seam::saved_revision(&app, doc) == Some(saved_before)
            && report.revision == Revision(2)
            && report.bytes_written == "MORE TYPED base\n".len() as u64
            && !report.overwrote_external
            && fs.saved_rev < fs.mirror_rev,
        format!("fired={fired} dirty={} fake={fake_text} disk={disk:?} saved_rev={:?} rev={:?} report_rev={:?} bytes={} overwrote={} file_state={fs:?}", info.dirty, fake.saved_revision(), fake.revision(), report.revision, report.bytes_written, report.overwrote_external),
    );
    let again = app.save_document(doc).map(|r| (r.revision, r.overwrote_external));
    let info = app.document(doc).unwrap();
    check(
        failures,
        "control-w54-01-the-next-save-writes-the-keystroke-and-clears-dirty",
        again == Ok((Revision(3), false)) && !info.dirty && disk_text(&path) == "MORE TYPED base\nX",
        format!("again={again:?} dirty={} disk={:?}", info.dirty, disk_text(&path)),
    );
    let target = fx.root.join("b.txt");
    fake.insert_utf16(0, "SAVEDAS ").unwrap();
    let _ = app.poll_events(Duration::ZERO);
    let saved_before = fake.saved_revision();
    arm_after_pending_guard(&source);
    let rep = app.save_as(p, doc, &target, false).expect("save_as must not be refused");
    let fired = source.fired.load(Ordering::SeqCst);
    let info = app.document(doc).unwrap();
    let disk = disk_text(&target);
    let fake_text = fake.text();
    check(
        failures,
        "attack-w54-01-save-as-keystroke-between-the-write-and-the-mark-stays-dirty-at-the-new-path",
        fired == 2
            && info.dirty
            && fake.text() == "SAVEDAS MORE TYPED base\nXX"
            && disk == "SAVEDAS MORE TYPED base\nX"
            && fake.saved_revision() == saved_before
            && seam::file_state(&app, doc).map(|s| s.path == target).unwrap_or(false)
            && info.path == target
            && rep.revision == Revision(4),
        format!("fired={fired} dirty={} fake={fake_text} disk={disk:?} saved_rev={:?} rev={:?} report_rev={:?} doc_path={:?}", info.dirty, fake.saved_revision(), fake.revision(), rep.revision, info.path),
    );
    let (_fx2, app2, p2, path2) = quiet_project("w54-marksaved-headless", "a.txt", "base\n");
    let h = app2.open_document(p2, &path2).unwrap();
    app2.document_edited(h, "TYPED base\n").unwrap();
    let r = app2.save_document(h).unwrap();
    let info = app2.document(h).unwrap();
    check(
        failures,
        "control-w54-01-headless-save-marks-the-written-revision-clean",
        !info.dirty && disk_text(&path2) == "TYPED base\n" && r.revision == Revision(1) && seam::saved_revision(&app2, h) == Some(Revision(1)),
        format!("dirty={} disk={:?} report_rev={:?} saved_rev={:?}", info.dirty, disk_text(&path2), r.revision, seam::saved_revision(&app2, h)),
    );
}

fn mark_saved_reload_paths(failures: &mut Vec<String>) {
    let (_fx, app, p, path) = quiet_project("w54-marksaved-watch", "a.txt", "one\n");
    let (fake, source, sink) = hooked_pair(901, "one\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    std::fs::write(&path, "two\n").unwrap();
    source.arm.store(true, Ordering::SeqCst);
    let events = poll_until(&app, Duration::from_secs(10), |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc));
    let fired = source.fired.load(Ordering::SeqCst);
    let reload_rev = events.iter().find_map(|ev| match ev {
        AppEvent::DocumentReloaded { doc: d, rev, .. } if *d == doc => Some(*rev),
        _ => None,
    });
    let info = app.document(doc).unwrap();
    let fake_text = fake.text();
    check(
        failures,
        "attack-w54-01-clean-reload-keystroke-after-the-sink-edit-stays-dirty-and-the-event-names-delta-to",
        fired == 1
            && reload_rev == Some(Revision(1))
            && info.dirty
            && info.revision == Revision(2)
            && fake.text() == "two\nX"
            && fake.saved_revision() == Revision(0)
            && disk_text(&path) == "two\n",
        format!("fired={fired} reload_rev={reload_rev:?} dirty={} rev={:?} fake={fake_text} saved_rev={:?} disk={:?} events={}", info.dirty, info.revision, fake.saved_revision(), disk_text(&path), short(&events, doc)),
    );
    let (_fx, app, p, path) = quiet_project("w54-marksaved-settle", "a.txt", "one\n");
    let (fake, source, sink) = hooked_pair(902, "one\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    let b = _fx.root.join("b.txt");
    std::fs::rename(&path, &b).unwrap();
    std::fs::write(&b, "two\n").unwrap();
    let removed = seam::inject(&app, p, FsEventKind::Removed, &path, None);
    let view_removed = conflict_of(&app, doc);
    let mut renamed = seam::inject(&app, p, FsEventKind::Renamed, &b, Some(&path));
    // W73 R-12(a): an explicit rename whose source is an already-DeletedOnDisk document is
    // not that document's rename (spec `ExplicitRename` requires `diskPath[docPath]`); the
    // move is made by the explicit follow, which observes the destination like the rename did.
    let not_followed = conflict_of(&app, doc) == Some(ConflictView::DeletedOnDisk)
        && app.document(doc).map(|i| i.path == path).unwrap_or(false);
    source.arm.store(true, Ordering::SeqCst);
    let followed = app.follow_move(doc, &b).map_err(|e| e.code);
    renamed.extend(settle_ms(&app, 300));
    let fired = source.fired.load(Ordering::SeqCst);
    let info = app.document(doc).unwrap();
    let reload_rev = renamed.iter().find_map(|ev| match ev {
        AppEvent::DocumentReloaded { doc: d, rev, .. } if *d == doc => Some(*rev),
        _ => None,
    });
    let fake_text = fake.text();
    check(
        failures,
        "attack-w54-01-settle-after-explicit-follow-keystroke-after-the-sink-edit-stays-dirty",
        not_followed
            && followed.is_ok()
            && view_removed == Some(ConflictView::DeletedOnDisk)
            && fired == 1
            && reload_rev == Some(Revision(1))
            && info.dirty
            && info.path == b
            && fake.text() == "two\nX"
            && fake.saved_revision() == Revision(0)
            && seam::file_state(&app, doc).map(|s| !s.deleted && s.path == b).unwrap_or(false),
        format!("removed_view={view_removed:?} fired={fired} reload_rev={reload_rev:?} dirty={} path={} fake={fake_text} saved_rev={:?} events={} removed_events={}", info.dirty, info.path.display(), fake.saved_revision(), short(&renamed, doc), short(&removed, doc)),
    );
    let (_fx, app, p, path) = quiet_project("w54-marksaved-reopen", "a.txt", "x\n");
    std::fs::write(&path, "\u{FEFF}a\r\nb\r\n".as_bytes()).unwrap();
    let decoded = scode_workspace::decode("\u{FEFF}a\r\nb\r\n".as_bytes());
    let (fake, source, sink) = hooked_pair(903, &decoded.text);
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    let before = encoding_of(&app, doc);
    let view_before = conflict_of(&app, doc);
    arm_after_pending_guard(&source);
    let r = app.reopen_with_encoding(p, doc, Encoding::Latin1).map(|h| h == doc).map_err(|e| e.code);
    let fired = source.fired.load(Ordering::SeqCst);
    let events = settle_ms(&app, 100);
    let reload_rev = events.iter().find_map(|ev| match ev {
        AppEvent::DocumentReloaded { doc: d, rev, .. } if *d == doc => Some(*rev),
        _ => None,
    });
    let info = app.document(doc).unwrap();
    let fake_text = fake.text();
    check(
        failures,
        "attack-w54-01-reopen-with-encoding-keystroke-after-the-sink-edit-stays-dirty",
        before.0 == Encoding::Utf8Bom
            && view_before == Some(ConflictView::Clean)
            && r == Ok(true)
            && fired == 1
            && reload_rev == Some(Revision(1))
            && info.dirty
            && fake_text.ends_with('X')
            && fake_text.trim_end_matches('X') != decoded.text
            && fake.saved_revision() == Revision(0)
            && encoding_of(&app, doc).0 == Encoding::Latin1,
        format!("before={before:?} view_before={view_before:?} reopened={r:?} fired={fired} reload_rev={reload_rev:?} dirty={} fake={fake_text:?} saved_rev={:?} encoding={:?} events={}", info.dirty, fake.saved_revision(), encoding_of(&app, doc), short(&events, doc)),
    );
    let (_fx, app, p, path) = quiet_project("w54-marksaved-residual", "a.txt", "base\n");
    let (fake, source, sink) = snap_pair(904, "base\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    fake.insert_utf16(0, "TYPED ").unwrap();
    source.arm.store(true, Ordering::SeqCst);
    let _ = app.save_document(doc);
    let inf = app.document(doc).unwrap();
    super::info(
        "w54-01-residual-note-saved-window-nonconformant-source",
        format!("fired={} dirty={} fake={:?} disk={:?} (a keystroke between the revision() check and note_saved(rev) is lost only when the source's note_saved snaps saved to the current revision; W54 note residual 5)", source.fired.load(Ordering::SeqCst), inf.dirty, fake.text(), disk_text(&path)),
    );
}

// ---------------------------------------------------------------- 2. parent-dir watch of a detached RO doc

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

fn detached_ro_parent_dir_watch(failures: &mut Vec<String>) {
    let fx = fixture("w54-ro-watch");
    let dir = fx.base.join("docs");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("watched.txt");
    std::fs::write(&file, "v1\n").unwrap();
    for i in 0..30 {
        std::fs::write(dir.join(format!("sibling{i:02}.txt")), "s\n").unwrap();
    }
    let app = new_app(&fx.storage);
    let doc = app.open_document_read_only(&file).expect("open ro");
    let project = seam::doc_project(&app, doc).expect("project");
    let installed = wait_watcher(&app, project);
    let only = seam::watcher_only(&app, project);
    let events = settle(&app, 1);
    check(
        failures,
        "control-w54-02-detached-ro-watch-installed-on-the-parent-filtered-to-the-file",
        installed && only == Some(Some(file.clone())) && seam::project_root(&app, project).as_deref() == Some(dir.as_path()) && !events.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)),
        format!("installed={installed} only={only:?} root={:?} events={}", seam::project_root(&app, project), short(&events, doc)),
    );
    let tmp = dir.join("watched.txt.tmp");
    std::fs::write(&tmp, "v2\n").unwrap();
    std::fs::rename(&tmp, &file).unwrap();
    let ev = poll_until(&app, Duration::from_secs(8), |e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc));
    let reloads = ev.iter().filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)).count();
    let text = app.document_text(doc).unwrap_or_default();
    let view = conflict_of(&app, doc);
    let extra = settle_ms(&app, 600);
    let reloads_total = reloads + extra.iter().filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)).count();
    check(
        failures,
        "attack-w54-02-detached-ro-atomic-replace-reloads-exactly-once",
        reloads_total == 1 && text == "v2\n" && view == Some(ConflictView::Clean),
        format!("reloads={reloads_total} text={text:?} view={view:?} events={} extra={}", short(&ev, doc), short(&extra, doc)),
    );
    std::fs::write(&file, "v3\n").unwrap();
    let ev = poll_until(&app, Duration::from_secs(8), |e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc));
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "attack-w54-02-detached-ro-watch-survives-the-atomic-replace-a-later-in-place-write-reloads",
        text == "v3\n" && ev.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)),
        format!("text={text:?} events={}", short(&ev, doc)),
    );
    for i in 0..30 {
        std::fs::write(dir.join(format!("sibling{i:02}.txt")), format!("s{i}\n")).unwrap();
    }
    for i in 30..40 {
        std::fs::write(dir.join(format!("sibling{i:02}.txt")), "new\n").unwrap();
    }
    for i in 0..8 {
        std::fs::remove_file(dir.join(format!("sibling{i:02}.txt"))).unwrap();
    }
    std::fs::create_dir_all(dir.join("child")).unwrap();
    std::fs::write(dir.join("child/inner.txt"), "inner\n").unwrap();
    std::fs::rename(dir.join("sibling08.txt"), dir.join("sibling08.moved")).unwrap();
    let ev = settle(&app, 2);
    let doc_events = ev.iter().filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } | AppEvent::Conflict { doc: d, .. } if *d == doc)).count();
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "attack-w54-02-detached-ro-sibling-and-subdir-activity-produces-no-document-events",
        doc_events == 0 && text == "v3\n",
        format!("doc_events={doc_events} text={text:?} events={}", short(&ev, doc)),
    );
    let other = fx.base.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let tmp2 = other.join("watched.txt.tmp");
    std::fs::write(&tmp2, "v3b\n").unwrap();
    std::fs::rename(&tmp2, &file).unwrap();
    let ev = poll_until(&app, Duration::from_secs(8), |e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc));
    let extra = settle_ms(&app, 600);
    let reloads = ev.iter().chain(extra.iter()).filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)).count();
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "attack-w54-02-detached-ro-atomic-replace-from-another-directory-reloads-once",
        reloads == 1 && text == "v3b\n" && conflict_of(&app, doc) == Some(ConflictView::Clean),
        format!("reloads={reloads} text={text:?} events={} extra={}", short(&ev, doc), short(&extra, doc)),
    );
    std::fs::remove_file(&file).unwrap();
    let ev = poll_until(&app, Duration::from_secs(8), |e| matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::DeletedOnDisk } if *d == doc));
    let gone = conflict_of(&app, doc);
    std::fs::write(&file, "v4\n").unwrap();
    let ev2 = poll_until(&app, Duration::from_secs(8), |e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc));
    let view = conflict_of(&app, doc);
    check(
        failures,
        "attack-w54-02-detached-ro-delete-then-recreate-surfaces-deleted-then-reloads-clean",
        gone == Some(ConflictView::DeletedOnDisk) && view == Some(ConflictView::Clean) && app.document_text(doc).unwrap_or_default() == "v4\n",
        format!("gone={gone:?} view={view:?} text={:?} delete_events={} recreate_events={}", app.document_text(doc).unwrap_or_default(), short(&ev, doc), short(&ev2, doc)),
    );
    std::fs::remove_file(&file).unwrap();
    let _ = poll_until(&app, Duration::from_secs(8), |e| matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::DeletedOnDisk } if *d == doc));
    std::fs::write(&file, "v4\n").unwrap();
    let ev = settle(&app, 2);
    let reloads = ev.iter().filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)).count();
    let cleared = ev.iter().any(|e| matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::Clean } if *d == doc));
    check(
        failures,
        "control-w54-02-detached-ro-identical-recreate-clears-deleted-without-a-reload",
        reloads == 0 && cleared && conflict_of(&app, doc) == Some(ConflictView::Clean),
        format!("reloads={reloads} cleared={cleared} view={:?} events={}", conflict_of(&app, doc), short(&ev, doc)),
    );
    let file2 = dir.join("watched2.txt");
    std::fs::rename(&file, &file2).unwrap();
    let ev = settle(&app, 2);
    let path_after = seam::doc_path(&app, doc);
    let only_after = seam::watcher_only(&app, project);
    std::fs::write(&file2, "v5\n").unwrap();
    let ev2 = settle(&app, 2);
    let text = app.document_text(doc).unwrap_or_default();
    let view = conflict_of(&app, doc);
    check(
        failures,
        "attack-w54-02-detached-ro-same-directory-rename-keeps-the-renamed-file-watched",
        !(path_after.as_deref() == Some(file2.as_path()) && text != "v5\n"),
        format!("path_after_rename={} only_after={only_after:?} text_after_later_write={text:?} view={view:?} rename_events={} later_events={}", path_after.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).unwrap_or_default(), short(&ev, doc), short(&ev2, doc)),
    );
}

fn detached_ro_ignored_component(failures: &mut Vec<String>) {
    let fx = fixture("w54-ro-ignored");
    let dir = fx.base.join("target");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("build.log");
    std::fs::write(&file, "v1\n").unwrap();
    let app = new_app(&fx.storage);
    let doc = app.open_document_read_only(&file).expect("open ro");
    let project = seam::doc_project(&app, doc).expect("project");
    let installed = wait_watcher(&app, project);
    let _ = settle(&app, 1);
    std::fs::write(&file, "v2\n").unwrap();
    let ev = settle(&app, 3);
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "attack-w54-02-detached-ro-file-under-an-ignored-path-component-is-still-watched",
        installed && text == "v2\n",
        format!("installed={installed} text={text:?} disk={:?} events={}", disk_text(&file), short(&ev, doc)),
    );
}

fn single_file_watcher_direct(failures: &mut Vec<String>) {
    use scode_workspace::Watcher;
    let fx = fixture("w54-single-watch");
    let dir = fx.base.join("d");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("w.txt");
    std::fs::write(&file, "v1\n").unwrap();
    for i in 0..20 {
        std::fs::write(dir.join(format!("s{i}.txt")), "s\n").unwrap();
    }
    let mut watcher = Watcher::new_single_file(&file, &[]).expect("watcher");
    std::thread::sleep(Duration::from_millis(300));
    let _ = watcher.poll();
    for i in 0..20 {
        std::fs::write(dir.join(format!("s{i}.txt")), format!("s{i}\n")).unwrap();
    }
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/x"), "x\n").unwrap();
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut batches = Vec::new();
    while Instant::now() < deadline {
        match watcher.poll() {
            Ok(Some(scode_workspace::WatchEvent::Batch(events))) => batches.extend(events),
            Ok(Some(scode_workspace::WatchEvent::RescanNeeded)) => batches.push(scode_workspace::FsEvent::modified(dir.join("RESCAN"))),
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    check(
        failures,
        "attack-w54-02-single-file-watcher-emits-nothing-for-siblings-or-subdirectories",
        batches.is_empty() && watcher.only() == Some(file.as_path()) && watcher.root() == dir.as_path(),
        format!("batches={batches:?} only={:?} root={:?}", watcher.only(), watcher.root()),
    );
    std::fs::write(&file, "v2\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    while Instant::now() < deadline && seen.is_empty() {
        if let Ok(Some(scode_workspace::WatchEvent::Batch(events))) = watcher.poll() {
            seen.extend(events);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    check(
        failures,
        "control-w54-02-single-file-watcher-reports-its-own-file",
        !seen.is_empty() && seen.iter().all(|e| e.path == file),
        format!("seen={seen:?}"),
    );
}

// ---------------------------------------------------------------- 3. in-place conversion

fn conversion_rules(failures: &mut Vec<String>) {
    {
        let (_fx, app, p, path) = quiet_project("w54-convert-dirty-clean", "a.rs", "fn a() {}\n");
        let doc = app.open_document(p, &path).unwrap();
        app.document_edited(doc, "fn a() { let x = 1; }\n").unwrap();
        let before = app.document(doc).unwrap();
        let fs_before = seam::file_state(&app, doc);
        let (fake, source, sink) = shared_pair(910, "fn a() { let x = 1; }\n");
        let r = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).map_err(|e| e.code);
        let after = app.document(doc).unwrap();
        let fs_after = seam::file_state(&app, doc);
        let shared_after = doc_is_shared(&app, doc);
        let edited = app.document_edited(doc, "fn a() { let x = 2; }\n").map(|d| d.is_some());
        check(
            failures,
            "attack-w54-03-dirty-headless-clean-editor-equal-text-refuses-and-mutates-nothing",
            r == Err(ErrorCode::Conflict) && !shared_after && after.revision == before.revision && after.dirty && fs_after == fs_before && edited == Ok(true) && app.document_text(doc).unwrap_or_default() == "fn a() { let x = 2; }\n",
            format!("opened={r:?} shared={shared_after} rev={:?}/{:?} dirty={} file_state_unchanged={} edited={edited:?} text={:?}", before.revision, after.revision, after.dirty, fs_after == fs_before, app.document_text(doc).unwrap_or_default()),
        );
    }
    {
        let (_fx, app, p, path) = quiet_project("w54-convert-dirty-dirty", "a.rs", "fn a() {}\n");
        let doc = app.open_document(p, &path).unwrap();
        app.document_edited(doc, "fn a() { let x = 1; }\n").unwrap();
        let fs_before = seam::file_state(&app, doc);
        let (fake, source, sink) = shared_pair(911, "fn a() {}\n");
        fake.insert_utf16(8, " let x = 1; ").unwrap();
        assert_eq!(fake.text(), "fn a() { let x = 1; }\n");
        let r = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).map(|h| h == doc).map_err(|e| e.code);
        let info = app.document(doc).unwrap();
        let observe = app.document_edited(doc, "fn a() {}\n").map_err(|e| e.code);
        check(
            failures,
            "control-w54-03-dirty-headless-dirty-editor-equal-text-converts-and-the-editor-owns-the-dirty-state",
            r == Ok(true) && doc_is_shared(&app, doc) && info.dirty && info.revision == fake.revision() && app.document_text(doc).unwrap_or_default() == "fn a() { let x = 1; }\n" && observe == Err(ErrorCode::Conflict) && seam::file_state(&app, doc).map(|s| s.path == path).unwrap_or(false),
            format!("opened={r:?} dirty={} rev={:?}/{:?} text={:?} observe_after={observe:?}", info.dirty, info.revision, fake.revision(), app.document_text(doc).unwrap_or_default()),
        );
    }
    {
        let (_fx, app, p, path) = quiet_project("w54-convert-clean-dirty", "a.rs", "fn a() {}\n");
        let doc = app.open_document(p, &path).unwrap();
        let (fake, source, sink) = shared_pair(912, "fn a() {}\n");
        fake.insert_utf16(6, "X").unwrap();
        fake.delete_utf16(6, 1).unwrap();
        assert_eq!(fake.text(), "fn a() {}\n");
        let r = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).map(|h| h == doc).map_err(|e| e.code);
        let info = app.document(doc).unwrap();
        check(
            failures,
            "control-w54-03-clean-headless-dirty-editor-with-equal-text-converts-dirty",
            r == Ok(true) && info.dirty && doc_is_shared(&app, doc) && conflict_of(&app, doc) == Some(ConflictView::Clean),
            format!("opened={r:?} dirty={} view={:?}", info.dirty, info.conflict),
        );
    }
    {
        let (_fx, app, p, path) = quiet_project("w54-convert-ro", "a.rs", "fn a() {}\n");
        let ro = app.open_document_read_only(&path).expect("ro");
        let (fake, source, sink) = shared_pair(913, "fn a() {}\n");
        let r = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).map(|h| h == ro).map_err(|e| e.code);
        let info = app.document(ro).unwrap();
        let save = app.save_document(ro).map_err(|e| e.code);
        check(
            failures,
            "control-w54-03-readonly-headless-converts-in-place-and-stays-unsaveable",
            r == Ok(true) && doc_is_shared(&app, ro) && info.read_only && save == Err(ErrorCode::Permission) && disk_text(&path) == "fn a() {}\n",
            format!("opened={r:?} shared={} read_only={} save={save:?}", doc_is_shared(&app, ro), info.read_only),
        );
    }
    {
        let (_fx, app, p, path) = quiet_project("w54-convert-deleted", "a.rs", "fn a() {}\n");
        let doc = app.open_document(p, &path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let ev = seam::inject(&app, p, FsEventKind::Removed, &path, None);
        let (fake, source, sink) = shared_pair(914, "fn a() {}\n");
        let r = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).map(|h| h == doc).map_err(|e| e.code);
        check(
            failures,
            "control-w54-03-deleted-on-disk-headless-converts-and-keeps-the-deleted-view",
            ev.iter().any(|e| matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::DeletedOnDisk } if *d == doc)) && r == Ok(true) && conflict_of(&app, doc) == Some(ConflictView::DeletedOnDisk) && doc_is_shared(&app, doc),
            format!("opened={r:?} view={:?}", conflict_of(&app, doc)),
        );
        std::fs::write(&path, "fn a() {}\n").unwrap();
    }
    {
        let (_fx, app, p, path) = quiet_project("w54-convert-dirty-differs", "a.rs", "fn a() {}\n");
        let doc = app.open_document(p, &path).unwrap();
        app.document_edited(doc, "fn a() { let x = 1; }\n").unwrap();
        let (fake, source, sink) = shared_pair(915, "fn a() {}\n");
        let r = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).map_err(|e| (e.code, e.message.clone()));
        check(
            failures,
            "control-w54-03-dirty-headless-clean-editor-different-text-refuses-on-the-text-mismatch",
            r.as_ref().err().map(|(c, _)| *c) == Some(ErrorCode::Conflict) && !doc_is_shared(&app, doc) && dirty_of(&app, doc),
            format!("opened={:?}", r.as_ref().err().map(|(c, m)| (*c, m.chars().take(60).collect::<String>()))),
        );
    }
}

// ---------------------------------------------------------------- 4. refused clean reload

fn refused_clean_reload(failures: &mut Vec<String>) {
    let (_fx, app, p, path) = quiet_project("w54-refused-watch", "a.txt", "one\n");
    let (fake, _source, sink, _script, rejections) = scripted_pair(920, "one\n");
    let sink2: SharedSink = sink.clone();
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink2).expect("open shared");
    std::fs::write(&path, "two\n").unwrap();
    let before = seam::file_state(&app, doc).unwrap();
    let ev = seam::inject(&app, p, FsEventKind::Modified, &path, None);
    let after = seam::file_state(&app, doc).unwrap();
    let view = conflict_of(&app, doc);
    check(
        failures,
        "attack-w54-04-refused-clean-reload-advances-disk-rev-without-a-rebase-and-shows-the-conflict",
        ev.iter().any(|e| matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::ChangedOnDisk } if *d == doc))
            && !ev.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc))
            && view == Some(ConflictView::ChangedOnDisk)
            && after.disk_rev == before.disk_rev + 1
            && after.base_rev == before.base_rev
            && after.mirror_rev == before.mirror_rev
            && after.saved_rev == before.saved_rev
            && after.conflict
            && !after.consented
            && !after.deleted
            && rejections.load(Ordering::SeqCst) == 1
            && app.document_text(doc).unwrap_or_default() == "one\n"
            && !dirty_of(&app, doc),
        format!("view={view:?} before={before:?} after={after:?} rejections={} editor={:?} events={}", rejections.load(Ordering::SeqCst), app.document_text(doc).unwrap_or_default(), short(&ev, doc)),
    );
    let save_refused = app.save_document(doc).map_err(|e| e.code);
    std::fs::write(&path, "three\n").unwrap();
    let ev2 = seam::inject(&app, p, FsEventKind::Modified, &path, None);
    let after2 = seam::file_state(&app, doc).unwrap();
    check(
        failures,
        "attack-w54-04-second-external-write-while-refused-advances-disk-rev-again-and-save-stays-refused",
        save_refused == Err(ErrorCode::Conflict)
            && after2.disk_rev == after.disk_rev + 1
            && after2.base_rev == before.base_rev
            && conflict_of(&app, doc) == Some(ConflictView::ChangedOnDisk)
            && !ev2.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc))
            && disk_text(&path) == "three\n",
        format!("save_refused={save_refused:?} after2={after2:?} events={}", short(&ev2, doc)),
    );
    let kept = app.resolve_conflict(doc, ConflictResolution::KeepMine).map(|h| h == doc).map_err(|e| e.code);
    let view_kept = conflict_of(&app, doc);
    let saved = app.save_document(doc).map(|r| (r.overwrote_external, r.consented)).map_err(|e| e.code);
    check(
        failures,
        "attack-w54-04-keepmine-then-save-reports-the-consented-overwrite",
        kept == Ok(true) && view_kept == Some(ConflictView::Clean) && saved == Ok((true, true)) && disk_text(&path) == "one\n",
        format!("kept={kept:?} view_kept={view_kept:?} saved={saved:?} disk={:?}", disk_text(&path)),
    );
    let (_fx, app, p, path) = quiet_project("w54-refused-restore", "a.txt", "one\n");
    let (fake, _source, sink, _script, _rejections) = scripted_pair(921, "one\n");
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).expect("open shared");
    std::fs::write(&path, "two\n").unwrap();
    seam::inject(&app, p, FsEventKind::Modified, &path, None);
    let refused = seam::file_state(&app, doc).unwrap();
    std::fs::write(&path, "one\n").unwrap();
    let ev = seam::inject(&app, p, FsEventKind::Modified, &path, None);
    let restored = seam::file_state(&app, doc).unwrap();
    check(
        failures,
        "control-w54-04-external-restore-of-the-buffer-text-after-a-refusal-rebases-clean",
        refused.conflict && !restored.conflict && restored.base_rev == restored.disk_rev && restored.disk_rev == refused.disk_rev + 1 && conflict_of(&app, doc) == Some(ConflictView::Clean) && ev.iter().any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, rev: Revision(0) } if *d == doc)),
        format!("refused={refused:?} restored={restored:?} events={}", short(&ev, doc)),
    );
    let (fx, app, p, path) = quiet_project("w54-refused-settle", "a.txt", "one\n");
    let (fake, _source, sink, _script, _rejections) = scripted_pair(922, "one\n");
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).expect("open shared");
    let b = fx.root.join("b.txt");
    std::fs::rename(&path, &b).unwrap();
    std::fs::write(&b, "two\n").unwrap();
    seam::inject(&app, p, FsEventKind::Removed, &path, None);
    let before = seam::file_state(&app, doc).unwrap();
    let mut ev = seam::inject(&app, p, FsEventKind::Renamed, &b, Some(&path));
    // W73 R-12(a): not the deleted document's rename; the explicit follow observes the
    // destination, where the refused clean reload advances disk_rev exactly as before.
    let not_followed = seam::file_state(&app, doc).map(|s| s.deleted && s.path == path).unwrap_or(false);
    let followed = app.follow_move(doc, &b).map_err(|e| e.code);
    ev.extend(settle_ms(&app, 300));
    let after = seam::file_state(&app, doc).unwrap();
    let kept = app.resolve_conflict(doc, ConflictResolution::KeepMine).map_err(|e| e.code);
    let saved = app.save_document(doc).map(|r| (r.overwrote_external, r.consented)).map_err(|e| e.code);
    check(
        failures,
        "attack-w54-04-refused-clean-reload-at-explicit-follow-advances-disk-rev-and-keepmine-save-reports-the-overwrite",
        not_followed
            && followed.is_ok()
            && after.disk_rev == before.disk_rev + 1
            && after.base_rev == before.base_rev
            && after.conflict
            && !after.deleted
            && after.path == b
            && ev.iter().any(|e| matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::ChangedOnDisk } if *d == doc))
            && kept.is_ok()
            && saved == Ok((true, true))
            && disk_text(&b) == "one\n",
        format!("before={before:?} after={after:?} kept={kept:?} saved={saved:?} disk_b={:?} events={}", disk_text(&b), short(&ev, doc)),
    );
    let (_fx, app, p, path) = quiet_project("w54-refused-real", "a.txt", "one\n");
    let (fake, _source, sink, _script, rejections) = scripted_pair(923, "one\n");
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).expect("open shared");
    std::fs::write(&path, "two\n").unwrap();
    let ev = poll_until(&app, Duration::from_secs(8), |e| matches!(e, AppEvent::Conflict { doc: d, .. } if *d == doc));
    let after = seam::file_state(&app, doc).unwrap();
    let view_refused = conflict_of(&app, doc);
    let kept = app.resolve_conflict(doc, ConflictResolution::KeepMine).map_err(|e| e.code);
    let saved = app.save_document(doc).map(|r| (r.overwrote_external, r.consented)).map_err(|e| e.code);
    check(
        failures,
        "control-w54-04-real-watcher-refused-clean-reload-keepmine-save-reports-the-overwrite",
        view_refused == Some(ConflictView::ChangedOnDisk) && rejections.load(Ordering::SeqCst) >= 1 && after.disk_rev == 1 && after.base_rev == 0 && kept.is_ok() && saved == Ok((true, true)) && disk_text(&path) == "one\n",
        format!("after={after:?} rejections={} kept={kept:?} saved={saved:?} events={}", rejections.load(Ordering::SeqCst), short(&ev, doc)),
    );
}

// ---------------------------------------------------------------- 5. EOL-normalised compare at fresh shared open

struct FreshOpen {
    view: ConflictView,
    banner: Option<ConflictView>,
    save: Result<bool, ErrorCode>,
    disk_after: Vec<u8>,
    editor: String,
    binary: Option<bool>,
    encoding: Encoding,
}

fn fresh_open(label: &str, id: u32, disk: &[u8], editor: &str, allow_binary: bool) -> FreshOpen {
    let (fx, app, p, path) = quiet_project(label, "a.txt", "x\n");
    std::fs::write(&path, disk).unwrap();
    let (fake, source, sink) = shared_pair(id, editor);
    let opts = OpenOpts { allow_binary, ..OpenOpts::default() };
    let doc = app.open_document_shared(p, &path, &opts, source, sink).expect("open shared");
    let events = app.poll_events(Duration::ZERO);
    let banner = events.iter().find_map(|e| match e {
        AppEvent::Conflict { doc: d, view } if *d == doc => Some(*view),
        _ => None,
    });
    let view = conflict_of(&app, doc).unwrap_or(ConflictView::Clean);
    let binary = seam::doc_binary(&app, doc);
    let encoding = encoding_of(&app, doc).0;
    fake.insert_utf16(0, "T").unwrap();
    let _ = app.poll_events(Duration::ZERO);
    let save = app.save_document(doc).map(|r| r.overwrote_external).map_err(|e| e.code);
    FreshOpen {
        view,
        banner,
        save,
        disk_after: disk_bytes(&path),
        editor: fake.text(),
        binary,
        encoding,
    }
}

fn fresh_shared_open_eol(failures: &mut Vec<String>) {
    let cases: Vec<(&str, &[u8], &str)> = vec![
        ("crlf-disk-lf-editor", b"a\r\nb\r\n", "a\nb\n"),
        ("bom-disk-plain-editor", "\u{FEFF}a\n".as_bytes(), "a\n"),
        ("bom-crlf-disk-lf-editor", "\u{FEFF}a\r\nb\r\n".as_bytes(), "a\nb\n"),
        ("mixed-eol-disk-normalised-editor", b"a\r\nb\nc\rd\n", "a\nb\nc\nd\n"),
        ("cr-only-disk-lf-editor", b"a\rb\r", "a\nb\n"),
        ("final-crlf-disk-lf-editor", b"line\r\n", "line\n"),
    ];
    for (i, (label, disk, editor)) in cases.iter().enumerate() {
        let r = fresh_open(&format!("w54-eol-{label}"), 930 + i as u32, disk, editor, false);
        let saved_text = scode_workspace::decode(&r.disk_after).text;
        check(
            failures,
            &format!("attack-w54-05-fresh-shared-open-{label}-is-clean-and-saves-without-keepmine"),
            r.view == ConflictView::Clean
                && r.banner.is_none()
                && r.save == Ok(false)
                && saved_text == format!("T{editor}"),
            format!("view={:?} banner={:?} save_overwrote={:?} disk_after={:?} saved_text={saved_text:?} encoding={:?} editor={:?}", r.view, r.banner, r.save, String::from_utf8_lossy(&r.disk_after), r.encoding, r.editor),
        );
    }
    let conflicts: Vec<(&str, &[u8], &str)> = vec![
        ("different-text", b"a\n", "b\n"),
        ("missing-final-newline-in-editor", b"a\n", "a"),
        ("bom-kept-in-the-editor-text", "\u{FEFF}a\n".as_bytes(), "\u{FEFF}a\n"),
    ];
    for (i, (label, disk, editor)) in conflicts.iter().enumerate() {
        let r = fresh_open(&format!("w54-eol-{label}"), 940 + i as u32, disk, editor, false);
        if *label == "bom-kept-in-the-editor-text" {
            info(
                "w54-05-bom-kept-in-the-editor-text",
                format!("view={:?} banner={:?} save={:?} disk_unchanged={} (whether the editor keeps U+FEFF in its buffer is a bridge fact not verified here)", r.view, r.banner, r.save, r.disk_after == *disk),
            );
            continue;
        }
        check(
            failures,
            &format!("attack-w54-05-fresh-shared-open-{label}-surfaces-the-conflict-and-refuses-the-save"),
            r.view == ConflictView::ChangedOnDisk && r.banner == Some(ConflictView::ChangedOnDisk) && r.save == Err(ErrorCode::Conflict) && r.disk_after == *disk,
            format!("view={:?} banner={:?} save={:?} disk_unchanged={}", r.view, r.banner, r.save, r.disk_after == *disk),
        );
    }
    let bytes = utf16le_bom("a\n");
    let r = fresh_open("w54-eol-utf16", 950, &bytes, &scode_workspace::decode(&bytes).text, true);
    check(
        failures,
        "control-w54-05-fresh-shared-open-of-a-utf16-file-with-the-decoded-editor-text-is-clean-and-keeps-the-bytes",
        r.view == ConflictView::Clean && r.binary == Some(false) && r.encoding == Encoding::Utf16Le && r.save.is_ok() && r.disk_after == utf16le_bom("Ta\n"),
        format!("view={:?} binary={:?} save={:?} encoding={:?} disk_after={:?} editor={:?}", r.view, r.binary, r.save, r.encoding, String::from_utf8_lossy(&r.disk_after), r.editor),
    );
    let r = fresh_open("w54-eol-utf16-lossy", 955, &bytes, &String::from_utf8_lossy(&bytes).into_owned(), true);
    info(
        "w54-05-utf16-file-with-a-lossy-utf8-editor-text",
        format!("view={:?} banner={:?} (same assumption as the Latin-1 row: the editor holds the app's decode() text)", r.view, r.banner),
    );
    let latin = b"caf\xE9\n";
    let decoded = scode_workspace::decode(latin);
    let r = fresh_open("w54-eol-latin1", 951, latin, &decoded.text, false);
    check(
        failures,
        "control-w54-05-fresh-shared-open-of-a-latin1-file-with-the-decoded-editor-text-is-clean",
        decoded.encoding == Encoding::Latin1 && r.view == ConflictView::Clean && r.save.is_ok() && scode_workspace::decode(&r.disk_after).text == format!("T{}", decoded.text),
        format!("encoding={:?} view={:?} save={:?} disk_after={:?}", decoded.encoding, r.view, r.save, String::from_utf8_lossy(&r.disk_after)),
    );
    let r = fresh_open("w54-eol-latin1-lossy", 952, latin, &String::from_utf8_lossy(latin).into_owned(), false);
    info(
        "w54-05-latin1-file-with-a-lossy-utf8-editor-text",
        format!("view={:?} banner={:?} (the compare assumes the editor holds the app's decode() text; a bridge loading the bytes as UTF-8 would see a conflict here, as the headless conversion already does since W48)", r.view, r.banner),
    );
    let (fx, app, p, path) = quiet_project("w54-eol-new", "new.txt", "x\n");
    std::fs::remove_file(&path).unwrap();
    let (fake, source, sink) = shared_pair(953, "typed before the file existed\n");
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).expect("open new");
    check(
        failures,
        "control-w54-05-fresh-shared-open-of-a-nonexistent-file-is-clean",
        conflict_of(&app, doc) == Some(ConflictView::Clean) && app.save_document(doc).is_ok() && disk_text(&path) == "typed before the file existed\n",
        format!("view={:?} disk={:?}", conflict_of(&app, doc), disk_text(&path)),
    );
}

// ---------------------------------------------------------------- 6. unexplained removals bounded by the root

fn late_pair_root_bounded(failures: &mut Vec<String>) {
    let (fx, app, p, x) = quiet_project("w54-root-rename", "x.rs", "fn x() {}\n");
    let y = write_text(&fx.root, "sub/y.rs", "fn y() {}\n");
    let dx = app.open_document(p, &x).unwrap();
    let dy = app.open_document(p, &y).unwrap();
    let elsewhere = fx.base.join("proj_r");
    std::fs::rename(&fx.root, &elsewhere).unwrap();
    let ev = seam::inject(&app, p, FsEventKind::Modified, &x, None);
    let ev_y = seam::inject(&app, p, FsEventKind::Modified, &y, None);
    let ev = [ev, ev_y].concat();
    let ix = app.document(dx).unwrap();
    let iy = app.document(dy).unwrap();
    let rescan = ev.iter().any(|e| matches!(e, AppEvent::RescanNeeded { project: q, .. } if *q == p));
    check(
        failures,
        "attack-w54-06-missing-root-at-replay-keeps-every-doc-inside-the-root-deleted-and-demands-a-rescan",
        ix.path == x && iy.path == y && ix.conflict == ConflictView::DeletedOnDisk && iy.conflict == ConflictView::DeletedOnDisk && rescan && ev.iter().all(|e| !matches!(e, AppEvent::FileChanged { path, .. } if path.starts_with(&elsewhere) && !path.starts_with(&fx.root))),
        format!("x_path_inside={} y_path_inside={} views={:?}/{:?} rescan={rescan} events={}", ix.path.starts_with(&fx.root), iy.path.starts_with(&fx.root), ix.conflict, iy.conflict, short(&ev, dx)),
    );
    let ev = seam::inject(&app, p, FsEventKind::Renamed, &elsewhere, Some(&fx.root));
    let ix = app.document(dx).unwrap();
    let iy = app.document(dy).unwrap();
    let rescan = ev.iter().any(|e| matches!(e, AppEvent::RescanNeeded { project: q, .. } if *q == p));
    let save = app.save_document(dx).map_err(|e| e.code);
    let api_rename = app.rename_file(p, &x, &fx.root.join("z.rs")).map_err(|e| e.code);
    check(
        failures,
        "attack-w54-06-injected-rename-of-the-root-marks-the-docs-deleted-and-demands-a-rescan-without-repathing",
        ix.path == x && iy.path == y && ix.conflict == ConflictView::DeletedOnDisk && iy.conflict == ConflictView::DeletedOnDisk && rescan && app.document_text(dx).unwrap_or_default() == "fn x() {}\n" && save == Err(ErrorCode::Conflict) && api_rename.is_err(),
        format!("x_path={} y_path={} views={:?}/{:?} rescan={rescan} save={save:?} api_rename={api_rename:?} events={}", ix.path.display(), iy.path.display(), ix.conflict, iy.conflict, short(&ev, dx)),
    );
    let ancestor = fx.base.parent().unwrap().to_path_buf();
    let ev = seam::inject(&app, p, FsEventKind::Renamed, &fx.base.join("elsewhere"), Some(&ancestor));
    let ix = app.document(dx).unwrap();
    let rescan = ev.iter().any(|e| matches!(e, AppEvent::RescanNeeded { project: q, .. } if *q == p));
    check(
        failures,
        "control-w54-06-injected-rename-of-an-ancestor-of-the-root-is-handled-like-a-root-rename",
        ix.path == x && rescan && ev.iter().all(|e| !matches!(e, AppEvent::FileChanged { .. })),
        format!("x_path={} rescan={rescan} events={}", ix.path.display(), short(&ev, dx)),
    );
    std::fs::rename(&elsewhere, &fx.root).unwrap();
    let (fx, app, p, x) = quiet_project("w54-root-control", "sub/x.rs", "fn x() {}\n");
    let doc = app.open_document(p, &x).unwrap();
    let sub = fx.root.join("sub");
    let sub_r = fx.root.join("sub_r");
    std::fs::rename(&sub, &sub_r).unwrap();
    let ev = seam::inject(&app, p, FsEventKind::Modified, &x, None);
    let info = app.document(doc).unwrap();
    let rescan = ev.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
    check(
        failures,
        "control-w54-06-folder-rename-inside-the-root-found-at-replay-is-not-repathed",
        info.path == x && info.conflict == ConflictView::DeletedOnDisk && rescan,
        format!("path={} view={:?} rescan={rescan} events={}", info.path.display(), info.conflict, short(&ev, doc)),
    );
    let (fx, app, outer, _x) = quiet_project("w54-nested", "sub/x.rs", "fn x() {}\n");
    let inner = app.open_project(&fx.root.join("sub"), TrustDecision::Untrusted).expect("nested project");
    wait_index_complete(&app, inner);
    settle(&app, 1);
    let x = fx.root.join("sub/x.rs");
    let d_outer = app.open_document(outer, &x).unwrap();
    let d_inner = app.open_document(inner, &x).unwrap();
    let y = fx.root.join("sub/y.rs");
    std::fs::rename(&x, &y).unwrap();
    let evi = seam::inject(&app, inner, FsEventKind::Modified, &x, None);
    let evo = seam::inject(&app, outer, FsEventKind::Modified, &x, None);
    let io = app.document(d_outer).unwrap();
    let ii = app.document(d_inner).unwrap();
    super::info(
        "w54-06-nested-projects-sharing-one-file-missing-at-replay",
        format!("outer_path={} outer_view={:?} inner_path={} inner_view={:?}", io.path.display(), io.conflict, ii.path.display(), ii.conflict),
    );
    check(
        failures,
        "control-w54-06-nested-projects-sharing-one-file-each-stay-deleted-within-their-own-project",
        io.path == x && ii.path == x && io.conflict == ConflictView::DeletedOnDisk && ii.conflict == ConflictView::DeletedOnDisk && io.project == outer && ii.project == inner
            && evo.iter().chain(evi.iter()).any(|e| matches!(e, AppEvent::RescanNeeded { .. })),
        format!("outer={} inner={:?}", io.path.display(), ii.path.display()),
    );
}

// ---------------------------------------------------------------- 2b. project doc, atomic replace via the real watcher

fn project_doc_atomic_replace(failures: &mut Vec<String>) {
    let (fx, app, p, path) = quiet_project("w54-project-replace", "a.txt", "v1\n");
    let (fake, source, sink) = shared_pair(960, "v1\n");
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).expect("open shared");
    let _ = settle(&app, 1);
    let ino_before = std::fs::metadata(&path).map(|m| m.ino()).ok();
    let tmp = fx.root.join("a.txt.tmp");
    std::fs::write(&tmp, "v2\n").unwrap();
    std::fs::rename(&tmp, &path).unwrap();
    let ev = poll_until(&app, Duration::from_secs(8), |e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc));
    let extra = settle_ms(&app, 600);
    let reloads = ev.iter().chain(extra.iter()).filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)).count();
    let text = app.document_text(doc).unwrap_or_default();
    let ino_after = std::fs::metadata(&path).map(|m| m.ino()).ok();
    check(
        failures,
        "attack-w54-02-project-doc-atomic-replace-reloads-exactly-once",
        reloads == 1 && text == "v2\n" && fake.text() == "v2\n" && conflict_of(&app, doc) == Some(ConflictView::Clean) && ino_before != ino_after,
        format!("reloads={reloads} text={text:?} view={:?} ino_before={ino_before:?} ino_after={ino_after:?} events={}", conflict_of(&app, doc), short(&ev, doc)),
    );
}

pub fn run_all(failures: &mut Vec<String>, _only: &Option<String>) {
    mark_saved_save_paths(failures);
    mark_saved_reload_paths(failures);
    detached_ro_parent_dir_watch(failures);
    detached_ro_ignored_component(failures);
    single_file_watcher_direct(failures);
    project_doc_atomic_replace(failures);
    conversion_rules(failures);
    refused_clean_reload(failures);
    fresh_shared_open_eol(failures);
    late_pair_root_bounded(failures);
}
