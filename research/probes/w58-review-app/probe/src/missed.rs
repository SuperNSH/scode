use super::*;
use scode_workspace::FsEventKind;

/// An external editor that saves by renaming the original to a backup and
/// writing a new file under the original name (Emacs `backup-by-copying:nil`,
/// Vim `backupcopy=auto`): `Renamed(a -> a~)`, `Created(a)`, `Modified(a)`.
fn editor_backup_rename_then_rewrite(failures: &mut Vec<String>) {
    let (fx, app, p, path) = quiet_project("missed-vim-seam", "a.txt", "v1\n");
    let doc = app.open_document(p, &path).unwrap();
    let backup = fx.root.join("a.txt~");
    std::fs::rename(&path, &backup).unwrap();
    std::fs::write(&path, "v2\n").unwrap();
    seam::queue(&app, p, FsEventKind::Renamed, &backup, Some(&path));
    seam::queue_same_batch(&app, p, FsEventKind::Created, &path, None);
    seam::queue_same_batch(&app, p, FsEventKind::Modified, &path, None);
    let ev = app.poll_events(Duration::ZERO);
    let info = app.document(doc).unwrap();
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "attack-missed-external-editor-backup-rename-then-rewrite-keeps-the-document-on-the-real-file",
        info.path == path && text == "v2\n" && info.conflict == ConflictView::Clean && !info.dirty,
        format!(
            "doc_path={} text={text:?} view={:?} dirty={} real_file={:?} backup={:?} events={}",
            info.path.display(),
            info.conflict,
            info.dirty,
            disk_text(&path),
            disk_text(&backup),
            short(&ev, doc)
        ),
    );
    let saved = app.save_document(doc).map(|r| r.path).map_err(|e| e.code);
    check(
        failures,
        "attack-missed-after-the-backup-shape-a-save-writes-the-real-file",
        saved.as_ref().map(|p| p == &path).unwrap_or(false) && disk_text(&path) != "v1\n",
        format!(
            "saved_to={:?} real={:?} backup={:?}",
            saved
                .as_ref()
                .map(|p| p.display().to_string())
                .map_err(|c| *c),
            disk_text(&path),
            disk_text(&backup)
        ),
    );
    let (fx, app, p, path) = quiet_project("missed-vim-dirty", "a.txt", "v1\n");
    let doc = app.open_document(p, &path).unwrap();
    app.document_edited(doc, "USER EDITS\n").unwrap();
    let backup = fx.root.join("a.txt~");
    std::fs::rename(&path, &backup).unwrap();
    std::fs::write(&path, "EXTERNAL v2\n").unwrap();
    seam::queue(&app, p, FsEventKind::Renamed, &backup, Some(&path));
    seam::queue_same_batch(&app, p, FsEventKind::Created, &path, None);
    seam::queue_same_batch(&app, p, FsEventKind::Modified, &path, None);
    let ev = app.poll_events(Duration::ZERO);
    let info = app.document(doc).unwrap();
    let before_keep = app.save_document(doc).map(|r| r.path).map_err(|e| e.code);
    let kept = app
        .resolve_conflict(doc, ConflictResolution::KeepMine)
        .is_ok();
    let saved = app.save_document(doc).map(|r| r.path).map_err(|e| e.code);
    check(
        failures,
        "attack-missed-dirty-document-external-editor-backup-rename-then-rewrite-surfaces-the-conflict-and-saves-the-real-file",
        info.conflict == ConflictView::ChangedOnDisk
            && before_keep == Err(ErrorCode::Conflict)
            && kept
            && saved.as_ref().map(|p| p == &path).unwrap_or(false)
            && disk_text(&path) == "USER EDITS\n"
            && disk_text(&backup) == "v1\n",
        format!(
            "doc_path={} view={:?} dirty={} save_before_keep={:?} kept={} saved_to={:?} real_file={:?} backup={:?} events={}",
            info.path.display(),
            info.conflict,
            info.dirty,
            before_keep,
            kept,
            saved
                .as_ref()
                .map(|p| p.display().to_string())
                .map_err(|c| *c),
            disk_text(&path),
            disk_text(&backup),
            short(&ev, doc)
        ),
    );
    let (fx, app, p, path) = quiet_project("missed-vim-real", "b.txt", "v1\n");
    let doc = app.open_document(p, &path).unwrap();
    let backup = fx.root.join("b.txt~");
    let _ = settle(&app, 1);
    std::fs::rename(&path, &backup).unwrap();
    std::fs::write(&path, "v2\n").unwrap();
    let ev = settle(&app, 3);
    let info = app.document(doc).unwrap();
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "attack-missed-real-watcher-external-editor-backup-rename-then-rewrite-keeps-the-document-on-the-real-file",
        info.path == path && text == "v2\n" && info.conflict == ConflictView::Clean,
        format!(
            "doc_path={} text={text:?} view={:?} real_file={:?} backup={:?} events={}",
            info.path.display(),
            info.conflict,
            disk_text(&path),
            disk_text(&backup),
            short(&ev, doc)
        ),
    );
}

fn save_pending_refusal_window(failures: &mut Vec<String>) {
    let (_fx, app, p, path) = quiet_project("missed-pending", "a.txt", "base\n");
    let (fake, source, sink) = hooked_pair(970, "base\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
        .expect("open shared");
    fake.insert_utf16(0, "TYPED ").unwrap();
    let _ = app.poll_events(Duration::ZERO);
    source.arm.store(true, Ordering::SeqCst);
    let refused = app
        .save_document(doc)
        .map_err(|e| (e.code, e.message.clone()));
    let fired = source.fired.load(Ordering::SeqCst);
    let disk = disk_text(&path);
    let info = app.document(doc).unwrap();
    let retry = app.poll_events(Duration::ZERO).is_empty();
    let again = app.save_document(doc).map(|r| r.bytes_written);
    check(
        failures,
        "attack-missed-shared-save-keystroke-between-the-drain-and-the-pending-guard",
        fired == 1 && refused.is_ok() && disk == "TYPED base\n",
        format!(
            "fired={fired} refused={:?} disk_after_refusal={disk:?} dirty={} retry_save={again:?} disk_after_retry={:?} message={:?}",
            refused
                .as_ref()
                .err()
                .map(|(_, m)| m.chars().take(110).collect::<String>()),
            info.dirty,
            disk_text(&path),
            refused
                .as_ref()
                .err()
                .map(|(_, m)| m.chars().take(110).collect::<String>())
        ),
    );
    let _ = retry;
}

fn reload_detaches_shared(failures: &mut Vec<String>) {
    let (_fx, app, p, path) = quiet_project("missed-reload", "a.txt", "one\n");
    let (fake, source, sink) = shared_pair(971, "one\n");
    let doc = app
        .open_document_shared(p, &path, &OpenOpts::default(), source, sink)
        .expect("open shared");
    fake.insert_utf16(0, "T").unwrap();
    let _ = app.poll_events(Duration::ZERO);
    std::fs::write(&path, "two\n").unwrap();
    let _ = poll_until(
        &app,
        Duration::from_secs(8),
        |e| matches!(e, AppEvent::Conflict { doc: d, .. } if *d == doc),
    );
    let view = conflict_of(&app, doc);
    let reloaded = app.resolve_conflict(doc, ConflictResolution::Reload);
    let (new_handle, new_shared, old_valid, text) = match &reloaded {
        Ok(h) => (
            *h,
            doc_is_shared(&app, *h),
            app.document(doc).is_ok(),
            app.document_text(*h).unwrap_or_default(),
        ),
        Err(_) => (DocHandle::new(0), false, true, String::new()),
    };
    let editor_text = fake.text();
    let (_f2, stale_source, stale_sink) = shared_pair(972, &editor_text);
    let reattach_stale = app
        .open_document_shared(p, &path, &OpenOpts::default(), stale_source, stale_sink)
        .map_err(|e| e.code);
    let (_f3, fresh_source, fresh_sink) = shared_pair(973, "two\n");
    let reattach_fresh = app
        .open_document_shared(p, &path, &OpenOpts::default(), fresh_source, fresh_sink)
        .map(|h| h == new_handle)
        .map_err(|e| e.code);
    info(
        "missed-reload-of-a-conflicted-shared-doc",
        format!(
            "view_before={view:?} reload={:?} new_handle_shared_before_reattach={new_shared} old_handle_valid={old_valid} new_text={text:?} editor_still_holds={editor_text:?} reattach_with_the_stale_editor_text={reattach_stale:?} reattach_with_the_disk_text={reattach_fresh:?} (W43 note: a shared doc loses sharing on reload_document; the bridge must re-attach)",
            reloaded.as_ref().map(|h| *h != doc)
        ),
    );
    check(
        failures,
        "control-missed-reload-of-a-shared-doc-recreates-a-headless-mirror-with-the-disk-text-and-reattaches-on-equal-text",
        view == Some(ConflictView::ChangedOnDisk)
            && reloaded.is_ok()
            && !new_shared
            && !old_valid
            && text == "two\n"
            && reattach_stale == Err(ErrorCode::Conflict)
            && reattach_fresh == Ok(true),
        format!(
            "view={view:?} reload={reloaded:?} new_shared={new_shared} old_valid={old_valid} text={text:?} reattach_stale={reattach_stale:?} reattach_fresh={reattach_fresh:?}"
        ),
    );
}

/// Every `SaveAll` consumer (`close_document`, `close_project`, `delete_file`) saves and then
/// closes without looking at the document again; a shared document whose editor typed during the
/// write is honestly dirty after W54 and is closed all the same.
fn save_all_close_keystroke_window(failures: &mut Vec<String>) {
    {
        let (_fx, app, p, path) = quiet_project("missed-close-doc-saveall", "a.txt", "base\n");
        let (fake, source, sink) = hooked_pair(980, "base\n");
        let doc = app
            .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
            .expect("open shared");
        fake.insert_utf16(0, "TYPED ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        super::w54::arm_after_pending_guard(&source);
        let closed = app
            .close_document(p, doc, DirtyPolicy::SaveAll)
            .map_err(|e| e.code);
        let fired = source.fired.load(Ordering::SeqCst);
        let gone = app.document(doc).is_err();
        let disk = disk_text(&path);
        check(
            failures,
            "attack-missed-close-document-saveall-keystroke-during-the-write-is-not-discarded",
            fired == 1 && !(gone && disk != fake.text()),
            format!(
                "fired={fired} closed={closed:?} doc_gone={gone} disk={disk:?} editor={:?} (closed with the keystroke unwritten = discarded)",
                fake.text()
            ),
        );
    }
    {
        let (_fx, app, p, path) = quiet_project("missed-close-project-saveall", "a.txt", "base\n");
        let (fake, source, sink) = hooked_pair(981, "base\n");
        let doc = app
            .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
            .expect("open shared");
        fake.insert_utf16(0, "TYPED ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        super::w54::arm_after_pending_guard(&source);
        let report = app
            .close_project(p, DirtyPolicy::SaveAll)
            .map(|r| (r.closed, r.saved.len(), r.dirty_blocked.len()))
            .map_err(|e| e.code);
        let fired = source.fired.load(Ordering::SeqCst);
        let gone = app.document(doc).is_err();
        let disk = disk_text(&path);
        check(
            failures,
            "attack-missed-close-project-saveall-keystroke-during-the-write-is-not-discarded",
            fired == 1 && !(report.map(|r| r.0).unwrap_or(false) && disk != fake.text()),
            format!(
                "fired={fired} report={report:?} doc_gone={gone} disk={disk:?} editor={:?} (project closed with the keystroke unwritten = discarded)",
                fake.text()
            ),
        );
    }
    {
        let (_fx, app, p, path) = quiet_project("missed-save-all-report", "a.txt", "base\n");
        let (fake, source, sink) = hooked_pair(982, "base\n");
        let doc = app
            .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
            .expect("open shared");
        fake.insert_utf16(0, "TYPED ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        super::w54::arm_after_pending_guard(&source);
        let report = app.save_all(p).map(|r| (r.saved.len(), r.failed.len()));
        let info = app.document(doc).unwrap();
        super::info(
            "missed-save-all-report-lists-a-document-that-is-still-dirty",
            format!(
                "report={report:?} dirty_after={} editor={:?} disk={:?}",
                info.dirty,
                fake.text(),
                disk_text(&path)
            ),
        );
    }
    {
        let (fx, app, p, path) = quiet_project("missed-delete-file-saveall", "a.txt", "base\n");
        let (fake, source, sink) = hooked_pair(983, "base\n");
        let doc = app
            .open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink)
            .expect("open shared");
        fake.insert_utf16(0, "TYPED ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        super::w54::arm_after_pending_guard(&source);
        let deleted = app
            .delete_file(p, &path, DirtyPolicy::SaveAll)
            .map_err(|e| e.code);
        let fired = source.fired.load(Ordering::SeqCst);
        let gone = app.document(doc).is_err();
        let exists = path.exists();
        check(
            failures,
            "attack-missed-delete-file-saveall-keystroke-during-the-write-is-not-discarded",
            fired == 1 && !(deleted == Ok(()) && gone),
            format!(
                "fired={fired} deleted={deleted:?} doc_gone={gone} file_exists={exists} editor={:?} (deleted with the keystroke unwritten = discarded)",
                fake.text()
            ),
        );
        let _ = fx;
    }
}

pub fn run_all(failures: &mut Vec<String>) {
    editor_backup_rename_then_rewrite(failures);
    save_all_close_keystroke_window(failures);
    save_pending_refusal_window(failures);
    reload_detaches_shared(failures);
}
