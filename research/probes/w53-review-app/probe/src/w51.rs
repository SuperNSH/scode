use super::*;
use scode_app::OpenOpts;
use scode_workspace::Encoding;
use scode_app::SharedSink;
use std::sync::atomic::Ordering;

fn open_shared(app: &App, p: ProjectHandle, path: &Path, fake: &ShadowFakeDocument, source: Arc<dyn DocumentSource>, sink: SharedSink) -> DocHandle {
    let _ = (fake, &sink);
    app.open_document_shared(p, path, &OpenOpts::default(), source, sink).expect("open shared")
}

fn quiet_project(label: &str, file: &str, text: &str) -> (Fx, App, ProjectHandle, PathBuf) {
    let fx = fixture(label);
    let path = write_text(&fx.root, file, text);
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    wait_index_complete(&app, p);
    settle(&app, 1);
    (fx, app, p, path)
}

fn resync_abort_failing_sink(failures: &mut Vec<String>) {
    let (fx, app, p, path) = quiet_project("w51-resync-reject", "a.txt", "one\n");
    let (fake, source, sink, script, rejections) = scripted_pair(400, "one\n", Script::RejectAll);
    let doc = open_shared(&app, p, &path, &fake, source, sink);
    std::fs::write(&path, "two\n").unwrap();
    let reopened = app.reopen_with_encoding(p, doc, Encoding::Utf8).map_err(|e| e.code);
    let info = app.document(doc).expect("info");
    check(
        failures,
        "attack-w51-reopen-under-rejecting-sink-aborts-without-marksaved",
        reopened == Err(ErrorCode::Conflict) && fake.text() == "one\n" && !info.dirty && fake.saved_revision() == Revision(0) && rejections.load(Ordering::SeqCst) == 1,
        format!("reopened={reopened:?} fake={:?} dirty={} saved_rev={:?} rejections={}", fake.text(), info.dirty, fake.saved_revision(), rejections.load(Ordering::SeqCst)),
    );
    let events = settle(&app, 2);
    let conflicts = events.iter().filter(|e| matches!(e, AppEvent::Conflict { doc: d, view: ConflictView::ChangedOnDisk } if *d == doc)).count();
    let reloads = events.iter().filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)).count();
    check(
        failures,
        "attack-w51-watcher-resync-rejection-surfaces-conflict-once-no-reload",
        conflicts == 1 && reloads == 0 && fake.text() == "one\n" && conflict_of(&app, doc) == Some(ConflictView::ChangedOnDisk) && rejections.load(Ordering::SeqCst) == 2,
        format!("conflicts={conflicts} reloads={reloads} fake={:?} conflict={:?} rejections={}", fake.text(), conflict_of(&app, doc), rejections.load(Ordering::SeqCst)),
    );
    let typer = fake.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_t = stop.clone();
    let typed: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let typed_t = typed.clone();
    let handle = std::thread::spawn(move || {
        let mut n = 0u32;
        while !stop_t.load(Ordering::SeqCst) && n < 200 {
            let ch = char::from(b'a' + (n % 26) as u8).to_string();
            let at = u32::try_from(typer.text().encode_utf16().count()).unwrap_or(u32::MAX);
            let _ = typer.insert_utf16(at, &ch);
            let mut t = typed_t.lock().unwrap();
            t.push_str(&ch);
            n += 1;
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    for i in 0..5 {
        std::fs::write(&path, format!("ext{i}\n")).unwrap();
        settle_ms(&app, 400);
    }
    stop.store(true, Ordering::SeqCst);
    handle.join().unwrap();
    let _ = app.poll_events(Duration::ZERO);
    let typed_str = typed.lock().unwrap().clone();
    let info = app.document(doc).expect("info after typing");
    check(
        failures,
        "attack-w51-typing-while-sink-rejects-keeps-every-keystroke-dirty-never-marksaved",
        fake.text() == format!("one\n{typed_str}") && info.dirty && fake.saved_revision() == Revision(0) && conflict_of(&app, doc) == Some(ConflictView::ChangedOnDisk),
        format!("fake={:?} typed_len={} dirty={} saved_rev={:?} conflict={:?} rejections={}", fake.text(), typed_str.len(), info.dirty, fake.saved_revision(), conflict_of(&app, doc), rejections.load(Ordering::SeqCst)),
    );
    *script.lock().unwrap() = Script::Delegate;
    let kept = app.resolve_conflict(doc, ConflictResolution::KeepMine).map(|h| h == doc);
    let saved = app.save_document(doc).map(|r| (r.overwrote_external, r.consented));
    let info = app.document(doc).expect("info after save");
    check(
        failures,
        "control-w51-keepmine-then-save-writes-typed-text-and-marks-clean",
        kept == Ok(true) && saved == Ok((true, true)) && disk_text(&path) == fake.text() && !info.dirty && fake.saved_revision() == fake.revision(),
        format!("kept={kept:?} saved={saved:?} disk==fake={} dirty={} saved_rev={:?} rev={:?}", disk_text(&path) == fake.text(), info.dirty, fake.saved_revision(), fake.revision()),
    );
    drop(fx);
}

fn resync_mark_saved_race_save_path(failures: &mut Vec<String>) {
    let (_fx, app, p, path) = quiet_project("w51-marksaved-save", "a.txt", "base\n");
    let (fake, source, sink) = hooked_pair(401, "base\n");
    let source_dyn: Arc<dyn DocumentSource> = source.clone();
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source_dyn, sink).expect("open shared");
    fake.insert_utf16(0, "TYPED ").unwrap();
    let _ = app.save_document(doc).expect("control save");
    let info = app.document(doc).unwrap();
    check(
        failures,
        "control-w51-shared-save-without-typing-during-save-consistent",
        !info.dirty && disk_text(&path) == fake.text(),
        format!("dirty={} fake={:?} disk={:?}", info.dirty, fake.text(), disk_text(&path)),
    );
    fake.insert_utf16(0, "MORE ").unwrap();
    source.skip.store(1, Ordering::SeqCst);
    source.arm.store(true, Ordering::SeqCst);
    let report = app.save_document(doc).expect("race save");
    let fired = source.fired.load(Ordering::SeqCst);
    let info = app.document(doc).unwrap();
    let disk = disk_text(&path);
    check(
        failures,
        "attack-w51-save-marks-a-revision-saved-that-was-never-written-when-typing-lands-between-text-and-revision-read",
        fired == 1 && !(!info.dirty && fake.text() != disk),
        format!("fired={fired} dirty={} fake={:?} disk={:?} saved_rev={:?} rev={:?} report_rev={:?} bytes={}", info.dirty, fake.text(), disk, fake.saved_revision(), fake.revision(), report.revision, report.bytes_written),
    );
}

fn resync_mark_saved_race_watcher_path(failures: &mut Vec<String>) {
    let (_fx, app, p, path) = quiet_project("w51-marksaved-watch", "a.txt", "one\n");
    let (fake, source, sink) = hooked_pair(402, "one\n");
    let source_dyn: Arc<dyn DocumentSource> = source.clone();
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source_dyn, sink).expect("open shared");
    std::fs::write(&path, "two\n").unwrap();
    source.arm.store(true, Ordering::SeqCst);
    let events = poll_until(&app, Duration::from_secs(10), |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc));
    let fired = source.fired.load(Ordering::SeqCst);
    let _ = app.poll_events(Duration::ZERO);
    let info = app.document(doc).unwrap();
    let disk = disk_text(&path);
    check(
        failures,
        "attack-w51-clean-reload-marks-a-revision-saved-that-was-never-written-when-typing-lands-after-the-sink-edit",
        fired == 1 && !(!info.dirty && fake.text() != disk),
        format!("fired={fired} reload_events={} dirty={} fake={:?} disk={:?} saved_rev={:?} rev={:?}", events.iter().filter(|e| matches!(e, AppEvent::DocumentReloaded { .. })).count(), info.dirty, fake.text(), disk, fake.saved_revision(), fake.revision()),
    );
}

fn shared_open_convert_rules(failures: &mut Vec<String>) {
    {
        let fx = fixture("w51-convert-dirty-equal");
        let path = write_text(&fx.root, "a.rs", "fn a() {}\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &path).unwrap();
        app.document_edited(doc, "fn a() { let x = 1; }\n").unwrap();
        let (fake, source, sink) = shared_pair(410, "fn a() { let x = 1; }\n");
        let r = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).map_err(|e| e.code);
        let _ = app.poll_events(Duration::ZERO);
        let info = app.document(doc).unwrap();
        check(
            failures,
            "attack-w51-shared-open-over-dirty-headless-with-equal-text-keeps-dirty",
            r.is_err() || info.dirty,
            format!("opened={r:?} dirty={} text={:?} disk={:?}", info.dirty, app.document_text(doc).unwrap_or_default(), disk_text(&path)),
        );
    }
    {
        let fx = fixture("w51-convert-dirty-differs");
        let path = write_text(&fx.root, "a.rs", "fn a() {}\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &path).unwrap();
        app.document_edited(doc, "fn a() { let x = 1; }\n").unwrap();
        let before = app.document(doc).unwrap();
        let (fake, source, sink) = shared_pair(411, "fn a() {}\n");
        let r = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).map_err(|e| e.code);
        let after = app.document(doc).unwrap();
        let edited = app.document_edited(doc, "fn a() { let x = 2; }\n").map(|d| d.is_some());
        fake.insert_utf16(0, "Z").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        let text = app.document_text(doc).unwrap_or_default();
        check(
            failures,
            "attack-w51-shared-open-over-headless-mismatched-snapshot-conflicts-nothing-mutated",
            r == Err(ErrorCode::Conflict) && after.revision == before.revision && after.dirty == before.dirty && edited == Ok(true) && text == "fn a() { let x = 2; }\n",
            format!("opened={r:?} rev_before={:?} rev_after={:?} dirty={} edited={edited:?} text={text:?} fake={:?}", before.revision, after.revision, after.dirty, fake.text()),
        );
    }
    {
        let fx = fixture("w51-convert-clean-differs");
        let path = write_text(&fx.root, "a.rs", "fn a() {}\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &path).unwrap();
        let (fake, source, sink) = shared_pair(412, "fn a() { typed }\n");
        let r = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).map_err(|e| e.code);
        let info = app.document(doc).unwrap();
        let edited = app.document_edited(doc, "fn a() {}\n").map(|d| d.is_some());
        fake.insert_utf16(0, "Z").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        check(
            failures,
            "attack-w51-shared-open-over-clean-headless-with-editor-typing-conflicts-nothing-mutated",
            r == Err(ErrorCode::Conflict) && !info.dirty && app.document_text(doc).unwrap_or_default() == "fn a() {}\n" && edited.is_ok(),
            format!("opened={r:?} dirty={} text={:?} edited={edited:?}", info.dirty, app.document_text(doc).unwrap_or_default()),
        );
    }
    {
        let fx = fixture("w51-convert-shared-other-source");
        let path = write_text(&fx.root, "a.rs", "fn a() {}\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake1, source1, sink1) = shared_pair(413, "fn a() {}\n");
        let doc = open_shared(&app, p, &path, &fake1, source1, sink1);
        let (fake2, source2, sink2) = shared_pair(414, "fn a() {}\n");
        let r = app.open_document_shared(p, &path, &OpenOpts::default(), source2, sink2).map_err(|e| e.code);
        let same = app.open_document_shared(p, &path, &OpenOpts::default(), Arc::new(fake1.clone()), Arc::new(Mutex::new(fake1.clone()))).map(|h| h == doc);
        fake1.insert_utf16(3, "X").unwrap();
        fake2.insert_utf16(3, "Y").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        check(
            failures,
            "attack-w51-shared-open-other-source-conflicts-same-source-same-handle",
            r == Err(ErrorCode::Conflict) && same == Ok(true) && app.document_text(doc).unwrap_or_default() == "fn Xa() {}\n",
            format!("other={r:?} same={same:?} text={:?}", app.document_text(doc).unwrap_or_default()),
        );
    }
    {
        let fx = fixture("w51-convert-crlf-snapshot");
        let path = write_bytes(&fx.root, "a.txt", b"a\r\nb\r\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &path).unwrap();
        let (fake_crlf, source_crlf, sink_crlf) = shared_pair(415, "a\r\nb\r\n");
        let r_crlf = app.open_document_shared(p, &path, &OpenOpts::default(), source_crlf, sink_crlf).map_err(|e| e.code);
        let (fake_lf, source_lf, sink_lf) = shared_pair(416, "a\nb\n");
        let r_lf = app.open_document_shared(p, &path, &OpenOpts::default(), source_lf, sink_lf).map_err(|e| e.code);
        info(
            "observe-w51-headless-crlf-doc-attach-crlf-snapshot-vs-lf-snapshot",
            format!("crlf_snapshot={r_crlf:?} lf_snapshot={r_lf:?} mirror={:?} eol={:?}", app.document_text(doc).unwrap_or_default(), app.document(doc).unwrap().eol),
        );
        std::fs::write(&path, b"x\r\ny\r\n").unwrap();
        settle(&app, 3);
        let eol = app.document(doc).unwrap().eol;
        info(
            "observe-w51-lf-editor-over-crlf-file-gets-crlf-after-external-reload",
            format!("editor_line_endings_flipped={} fake_after_reload={:?} disk={:?} eol={eol:?}", fake_lf.text() == "x\r\ny\r\n", fake_lf.text(), disk_text(&path)),
        );
    }
    {
        let fx = fixture("w51-convert-ro");
        let path = write_text(&fx.root, "a.rs", "fn a() {}\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let ro = app.open_document_read_only(&path).unwrap();
        let (fake, source, sink) = shared_pair(417, "fn a() {}\n");
        let doc = open_shared(&app, p, &path, &fake, source, sink);
        let info = app.document(doc).unwrap();
        fake.insert_utf16(3, "X").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        let info = app.document(doc).unwrap();
        let text_after_typing = app.document_text(doc).unwrap_or_default();
        let save = app.save_document(doc).map_err(|e| e.code);
        let close_saveall = app.close_document(p, doc, DirtyPolicy::SaveAll).map_err(|e| e.code);
        let still_open = app.document(doc).is_ok();
        let close_discard = app.close_document(p, doc, DirtyPolicy::Discard).map_err(|e| e.code);
        check(
            failures,
            "attack-w51-shared-open-over-readonly-headless-keeps-ro-refuses-save-and-saveall-close",
            doc == ro && info.read_only && info.dirty && text_after_typing == "fn Xa() {}\n" && save == Err(ErrorCode::Permission) && close_saveall == Err(ErrorCode::Permission) && still_open && close_discard.is_ok(),
            format!("same_handle={} read_only={} dirty={} text={:?} save={save:?} close_saveall={close_saveall:?} still_open={still_open} close_discard={close_discard:?}", doc == ro, info.read_only, info.dirty, text_after_typing),
        );
    }
}

fn clean_resync_failure_overwrite_flag(failures: &mut Vec<String>) {
    {
        let (_fx, app, p, path) = quiet_project("w51-clean-reject-keepmine", "a.txt", "one\n");
        let (fake, source, sink, script, _rej) = scripted_pair(420, "one\n", Script::RejectAll);
        let doc = open_shared(&app, p, &path, &fake, source, sink);
        std::fs::write(&path, "two\n").unwrap();
        settle(&app, 2);
        let before = conflict_of(&app, doc);
        *script.lock().unwrap() = Script::Delegate;
        let kept = app.resolve_conflict(doc, ConflictResolution::KeepMine);
        let saved = app.save_document(doc).map(|r| (r.overwrote_external, r.consented));
        let disk = disk_text(&path);
        check(
            failures,
            "attack-w51-keepmine-save-after-refused-clean-reload-reports-the-overwrite",
            kept.is_ok() && before == Some(ConflictView::ChangedOnDisk) && disk == "one\n" && saved == Ok((true, true)),
            format!("before={before:?} saved={saved:?} disk={disk:?} (disk held two\\n before the save)"),
        );
    }
    {
        let (_fx, app, p, path) = quiet_project("w51-dirty-reject-keepmine", "a.txt", "one\n");
        let (fake, source, sink, _script, _rej) = scripted_pair(421, "one\n", Script::RejectAll);
        let doc = open_shared(&app, p, &path, &fake, source, sink);
        fake.insert_utf16(0, "T").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        std::fs::write(&path, "two\n").unwrap();
        settle(&app, 2);
        let kept = app.resolve_conflict(doc, ConflictResolution::KeepMine);
        let saved = app.save_document(doc).map(|r| (r.overwrote_external, r.consented));
        check(
            failures,
            "control-w51-keepmine-save-after-dirty-conflict-reports-the-overwrite",
            kept.is_ok() && saved == Ok((true, true)) && disk_text(&path) == "Tone\n",
            format!("saved={saved:?} disk={:?}", disk_text(&path)),
        );
    }
}

fn crlf_variants(failures: &mut Vec<String>) {
    {
        let fx = fixture("w51-newfile-cr");
        let path = fx.root.join("cr.txt");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(430, "a\rb\r");
        let doc = open_shared(&app, p, &path, &fake, source, sink);
        let eol = app.document(doc).unwrap().eol;
        let saved = app.save_document(doc).map_err(|e| e.code);
        check(
            failures,
            "attack-w51-shared-new-file-cr-only-saves-cr-bytes",
            saved.is_ok() && eol == Eol::Cr && std::fs::read(&path).unwrap_or_default() == b"a\rb\r",
            format!("eol={eol:?} saved={saved:?} bytes={:?}", std::fs::read(&path).unwrap_or_default()),
        );
    }
    {
        let fx = fixture("w51-newfile-mixed");
        let path = fx.root.join("mixed.txt");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(431, "a\r\nb\n");
        let doc = open_shared(&app, p, &path, &fake, source, sink);
        let eol = app.document(doc).unwrap().eol;
        let saved = app.save_document(doc).map_err(|e| e.code);
        let bytes = std::fs::read(&path).unwrap_or_default();
        info("observe-w51-shared-new-file-mixed-eol", format!("eol={eol:?} saved={saved:?} bytes={bytes:?} editor={:?}", fake.text()));
    }
    {
        let fx = fixture("w51-newfile-empty");
        let path = fx.root.join("empty.txt");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(432, "");
        let doc = open_shared(&app, p, &path, &fake, source, sink);
        let eol = app.document(doc).unwrap().eol;
        let saved = app.save_document(doc).map_err(|e| e.code);
        check(
            failures,
            "control-w51-shared-new-file-empty-saves-zero-bytes",
            saved.is_ok() && path.metadata().map(|m| m.len() == 0).unwrap_or(false),
            format!("eol={eol:?} saved={saved:?} dirty={}", app.document(doc).map(|i| i.dirty).unwrap_or(false)),
        );
    }
    {
        let fx = fixture("w51-cr-resync");
        let path = write_bytes(&fx.root, "a.txt", b"a\rb\r");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        wait_index_complete(&app, p);
        settle(&app, 1);
        let (fake, source, sink) = shared_pair(433, "a\rb\r");
        let doc = open_shared(&app, p, &path, &fake, source, sink);
        std::fs::write(&path, b"x\ry\r").unwrap();
        settle(&app, 3);
        check(
            failures,
            "attack-w51-shared-cr-only-editor-keeps-cr-after-external-reload",
            fake.text() == "x\ry\r" && conflict_of(&app, doc) == Some(ConflictView::Clean),
            format!("fake={:?} conflict={:?}", fake.text(), conflict_of(&app, doc)),
        );
    }
}

fn detached_ro_variants(failures: &mut Vec<String>) {
    {
        let fx = fixture("w51-ro-atomic");
        let path = write_text(&fx.base, "outside.txt", "v1\n");
        let app = new_app(&fx.storage);
        let ro = app.open_document_read_only(&path).unwrap();
        settle(&app, 2);
        let tmp = fx.base.join("outside.txt.tmp");
        std::fs::write(&tmp, "v2\n").unwrap();
        std::fs::rename(&tmp, &path).unwrap();
        let ev2 = settle(&app, 4);
        let after_v2 = (app.document_text(ro).unwrap_or_default(), conflict_of(&app, ro));
        std::fs::write(&path, "v3\n").unwrap();
        let ev3 = settle(&app, 4);
        let after_v3 = (app.document_text(ro).unwrap_or_default(), conflict_of(&app, ro));
        let kinds = |evs: &[AppEvent]| evs.iter().filter(|e| matches!(e, AppEvent::Conflict { .. } | AppEvent::DocumentReloaded { .. } | AppEvent::FileChanged { .. })).map(|e| format!("{e:?}")).collect::<Vec<_>>();
        check(
            failures,
            "attack-w51-detached-ro-sees-atomic-replace-and-later-writes",
            after_v2.0 == "v2\n" && after_v3.0 == "v3\n",
            format!("after_atomic_replace={after_v2:?} events={:?} after_v3={after_v3:?} events={:?}", kinds(&ev2), kinds(&ev3)),
        );
    }
    {
        let fx = fixture("w51-ro-single-event");
        let path = write_text(&fx.base, "outside.txt", "v1\n");
        let app = new_app(&fx.storage);
        let ro = app.open_document_read_only(&path).unwrap();
        std::fs::write(&path, "v2\n").unwrap();
        let events = settle(&app, 4);
        let conflicts = events.iter().filter(|e| matches!(e, AppEvent::Conflict { doc: d, .. } if *d == ro)).count();
        let reloads = events.iter().filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == ro)).count();
        check(
            failures,
            "control-w51-detached-ro-clean-external-change-at-open-reloads-exactly-once",
            conflicts == 0 && reloads == 1 && app.document_text(ro).unwrap_or_default() == "v2\n" && conflict_of(&app, ro) == Some(ConflictView::Clean),
            format!("conflicts={conflicts} reloads={reloads} text={:?} conflict={:?}", app.document_text(ro).unwrap_or_default(), conflict_of(&app, ro)),
        );
    }
    {
        let fx = fixture("w51-ro-shared-reload");
        let path = write_text(&fx.root, "a.rs", "fn a() {}\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let _ro = app.open_document_read_only(&path).unwrap();
        let (fake, source, sink) = shared_pair(440, "fn a() {}\n");
        let doc = open_shared(&app, p, &path, &fake, source, sink);
        std::fs::write(&path, "fn b() {}\n").unwrap();
        settle(&app, 3);
        let info = app.document(doc).unwrap();
        check(
            failures,
            "attack-w51-shared-readonly-doc-reloads-through-sink-stays-readonly",
            fake.text() == "fn b() {}\n" && info.read_only && info.conflict == ConflictView::Clean,
            format!("fake={:?} read_only={} conflict={:?}", fake.text(), info.read_only, info.conflict),
        );
    }
}

fn ignore_precedence(failures: &mut Vec<String>) {
    let names = |app: &App, p: ProjectHandle, dir: &Path| -> Vec<String> {
        app.list_dir(p, dir, &ListOpts { show_hidden: false, use_ignore_rules: true }).expect("list").iter().map(|e| e.name.clone()).collect()
    };
    {
        let fx = fixture("w51-ignore-3way");
        write_text(&fx.root, ".git/info/exclude", "x.txt\n");
        write_text(&fx.root, ".gitignore", "x.txt\n");
        write_text(&fx.root, ".ignore", "!x.txt\n");
        write_text(&fx.root, "x.txt", "x\n");
        write_text(&fx.root, ".git/info/exclude", "y.txt\n!z.txt\n");
        write_text(&fx.root, ".gitignore", "z.txt\n");
        write_text(&fx.root, "y.txt", "y\n");
        write_text(&fx.root, "z.txt", "z\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let got = names(&app, p, &fx.root);
        check(
            failures,
            "attack-w51-ignore-precedence-dotignore-beats-gitignore-beats-info-exclude",
            got.contains(&"x.txt".to_string()) && !got.contains(&"y.txt".to_string()) && !got.contains(&"z.txt".to_string()),
            format!("names={got:?}"),
        );
    }
    {
        let fx = fixture("w51-ignore-dir-3way");
        write_text(&fx.root, ".git/info/exclude", "a.txt\n!b.txt\n");
        write_text(&fx.root, "sub/.gitignore", "b.txt\nc.txt\n");
        write_text(&fx.root, "sub/.ignore", "!c.txt\n");
        for f in ["a.txt", "b.txt", "c.txt", "keep.txt"] {
            write_text(&fx.root, &format!("sub/{f}"), "x\n");
        }
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        wait_index_complete(&app, p);
        let got = names(&app, p, &fx.root.join("sub"));
        let quick = app.quick_open(p, "txt", 50).map(|v| v.iter().map(|m| m.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect::<Vec<_>>());
        check(
            failures,
            "attack-w51-ignore-dir-builder-precedence-and-index-agreement",
            got == vec!["c.txt".to_string(), "keep.txt".to_string()] && quick.as_ref().map(|q| q.contains(&"c.txt".to_string()) && !q.iter().any(|n| n == "b.txt") && !q.iter().any(|n| n == "a.txt")).unwrap_or(false),
            format!("names={got:?} quick={quick:?}"),
        );
    }
}

pub fn prepfalse_rename() -> bool {
    prep_rename_modes(&["false", "objfalse", "true", "objtrue", "range", "null"])
}

pub fn prepnull_rename() -> bool {
    prep_rename_modes(&["null"])
}

fn prep_rename_modes(modes: &[&str]) -> bool {
    use scode_lsp::router::{Recipe, Recipes};
    use scode_proto::LineCol;
    let root = tmp_base().join(format!("w53-preprename-{}-{}", std::process::id(), nanos()));
    std::fs::create_dir_all(&root).unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("fake_server.py");
    let mut ok_all = true;
    for &mode in modes {
        let dir = root.join(mode);
        std::fs::create_dir_all(&dir).unwrap();
        let record = dir.join("record.txt");
        let mut recipe = Recipe::new("fake", "/usr/bin/python3", &["rust"]);
        recipe.args = vec![script.to_string_lossy().into_owned().into()];
        recipe.env.insert("FAKE_PREPARE".into(), Box::from(mode));
        recipe.env.insert("FAKE_RECORD".into(), record.to_string_lossy().into_owned().into());
        let mut recipes = Recipes::empty();
        recipes.upsert(recipe);
        let mut config = scode_lsp::ClientConfig::new(dir.clone());
        config.recipes = recipes;
        config.supervisor_config.backoff_base = Duration::from_millis(20);
        config.supervisor_config.init_timeout = Duration::from_secs(5);
        config.supervisor_config.request_timeout = Duration::from_secs(5);
        config.request_timeout = Duration::from_secs(5);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let client = Arc::new(scode_lsp::Client::start(config, scode_lsp::WorkspaceTrust::Trusted, rt.handle().clone()).unwrap());
        let doc = DocId::new(9953);
        let _opened = client.open_document(doc, "file:///prep.rs", "rust", "hello world\n");
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if client.status().iter().any(|s| s.server_id.as_ref() == "fake" && s.state == scode_lsp::ServerState::Ready) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let prep = rt.block_on(client.prepare_rename(doc, LineCol::new(0, 3)));
        let renamed = rt.block_on(client.rename(doc, LineCol::new(0, 3), "renamed2"));
        std::thread::sleep(Duration::from_millis(150));
        let record_text = std::fs::read_to_string(&record).unwrap_or_default();
        let frame_sent = record_text.contains("textDocument/rename");
        let prep_frame = record_text.contains("textDocument/prepareRename");
        println!("preprename mode={mode} prepare_frame={prep_frame} rename_frame_sent={frame_sent} prepare={prep:?} rename={renamed:?}");
        let ok = match mode {
            "false" | "objfalse" | "null" => {
                !frame_sent
                    && renamed.as_ref().is_err_and(|e| e.code == ErrorCode::Lsp)
                    && prep.as_ref().is_err_and(|e| e.code == ErrorCode::Lsp)
            }
            "true" | "objtrue" | "range" => frame_sent,
            _ => true,
        };
        ok_all = ok_all && ok;
        drop(client);
        rt.shutdown_timeout(Duration::from_secs(2));
    }
    ok_all
}

pub fn run_all(failures: &mut Vec<String>) {
    resync_abort_failing_sink(failures);
    resync_mark_saved_race_save_path(failures);
    resync_mark_saved_race_watcher_path(failures);
    shared_open_convert_rules(failures);
    clean_resync_failure_overwrite_flag(failures);
    crlf_variants(failures);
    detached_ro_variants(failures);
    ignore_precedence(failures);
    check(failures, "attack-w51-rename-stops-on-not-renameable-prepare-no-frame", prepfalse_rename(), "see preprename lines".to_string());
    check(failures, "attack-w51-null-preparerename-stops-rename-no-frame", prepnull_rename(), "see preprename mode=null line".to_string());
}
