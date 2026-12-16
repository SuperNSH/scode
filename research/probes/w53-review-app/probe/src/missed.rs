use super::*;
use scode_app::EditOrigin;
use scode_app::OpenOpts;
use scode_proto::ByteRange;

fn quiet_project(label: &str, file: &str, text: &str) -> (Fx, App, ProjectHandle, PathBuf) {
    let fx = fixture(label);
    let path = write_text(&fx.root, file, text);
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    wait_index_complete(&app, p);
    settle(&app, 1);
    (fx, app, p, path)
}

fn tokens_dbg(r: &Result<scode_syntax::TokenBatch, ScodeError>) -> String {
    match r {
        Ok(b) => format!("complete={} {:?}", b.complete, b.tokens),
        Err(e) => format!("err={e:?}"),
    }
}

fn replace_edit(text: &str, from: &str, to: &str) -> TextEdit {
    let at = text.find(from).expect("from present");
    let start16 = u32::try_from(text[..at].encode_utf16().count()).unwrap();
    let end16 = start16 + u32::try_from(from.encode_utf16().count()).unwrap();
    TextEdit {
        start_utf16: start16,
        end_utf16: end16,
        new_text: std::sync::Arc::from(to),
    }
}

fn drain_order_interleave(failures: &mut Vec<String>) {
    let (fx, app, p, path) = quiet_project("missed-interleave", "a.rs", "fn main() {\n    let x = 1;\n}\n");
    let (fake, source, sink) = shared_pair(600, "fn main() {\n    let x = 1;\n}\n");
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).expect("open shared");
    fake.insert_utf16(3, "X").unwrap();
    let e1 = app.apply_edits(doc, &[TextEdit::insert(14, "    let z = 3;\n")], EditOrigin::Programmatic).expect("apply 1");
    fake.insert_utf16(0, "//").unwrap();
    let e2 = app.apply_edits(doc, &[replace_edit(&fake.text(), "let x", "let w")], EditOrigin::Programmatic).expect("apply 2");
    fake.insert_utf16(0, "/*").unwrap();
    let e3 = app.apply_edits(doc, &[replace_edit(&fake.text(), "}\n", "}\n// end\n")], EditOrigin::Programmatic).expect("apply 3");
    let text = app.document_text(doc).unwrap_or_default();
    let info = app.document(doc).unwrap();
    let final_text = fake.text();
    let oracle_path = write_text(&fx.root, "oracle.rs", &final_text);
    let oracle = app.open_document(p, &oracle_path).expect("open oracle");
    let range = ByteRange { start: 0, end: u32::try_from(final_text.len()).unwrap() };
    let (tok_shared, tok_oracle) = (app.highlight(doc, range, Duration::from_millis(500)), app.highlight(oracle, range, Duration::from_millis(500)));
    check(
        failures,
        "attack-missed-interleaved-typing-and-sink-edits-compose-to-the-editor-text",
        e1.is_empty() && e2.is_empty() && e3.is_empty() && text == final_text && info.revision == fake.revision() && tokens_dbg(&tok_shared) == tokens_dbg(&tok_oracle),
        format!("text==fake={} rev={:?}/{:?} highlight_eq={}", text == final_text, info.revision, fake.revision(), tokens_dbg(&tok_shared) == tokens_dbg(&tok_oracle)),
    );
    let bad = app.apply_edits(doc, &[TextEdit { start_utf16: 0, end_utf16: 1, new_text: "q".into() }, TextEdit { start_utf16: 0, end_utf16: 2, new_text: "r".into() }], EditOrigin::Programmatic).map_err(|e| e.code);
    let _ = app.poll_events(Duration::ZERO);
    check(
        failures,
        "attack-missed-shared-apply-edits-overlapping-refused-nothing-mutated",
        bad == Err(ErrorCode::Parse) && fake.text() == final_text,
        format!("apply={bad:?} fake==before={}", fake.text() == final_text),
    );
    let far = app.apply_edits(doc, &[TextEdit { start_utf16: 1, end_utf16: 0, new_text: "".into() }], EditOrigin::Programmatic).map_err(|e| e.code);
    check(failures, "attack-missed-shared-apply-edits-inverted-range-refused", far == Err(ErrorCode::Parse), format!("apply={far:?}"));
}

fn exactly_once_resync(failures: &mut Vec<String>) {
    let (fx, app, p, path) = quiet_project("missed-exactly-once", "a.rs", "fn a() {}\n");
    let (fake, source, sink) = shared_pair(601, "fn a() {}\n");
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).expect("open shared");
    std::fs::write(&path, "fn b() { let x = 1; }\n").unwrap();
    let events = settle(&app, 3);
    let reloads = events.iter().filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)).count();
    let rev_after_reload = fake.revision();
    let _ = settle(&app, 1);
    let info = app.document(doc).unwrap();
    let oracle_path = write_text(&fx.root, "oracle.rs", "fn b() { let x = 1; }\n");
    let oracle = app.open_document(p, &oracle_path).unwrap();
    let range = ByteRange { start: 0, end: 22 };
    let (tok_shared, tok_oracle) = (app.highlight(doc, range, Duration::from_millis(500)), app.highlight(oracle, range, Duration::from_millis(500)));
    let fake_after_reload = fake.text();
    fake.insert_utf16(0, "// ").unwrap();
    let _ = app.poll_events(Duration::ZERO);
    check(
        failures,
        "attack-missed-sink-resync-applies-exactly-one-revision-and-echo-is-skipped",
        reloads == 1 && rev_after_reload == Revision(1) && info.revision == Revision(1) && !info.dirty && fake_after_reload == "fn b() { let x = 1; }\n" && tokens_dbg(&tok_shared) == tokens_dbg(&tok_oracle) && app.document_text(doc).unwrap_or_default() == "// fn b() { let x = 1; }\n" && app.document(doc).unwrap().revision == Revision(2),
        format!("reloads={reloads} rev_after_reload={rev_after_reload:?} info_rev={:?} dirty={} fake={:?} highlight_eq={} text={:?} final_rev={:?}", info.revision, info.dirty, fake.text(), tokens_dbg(&tok_shared) == tokens_dbg(&tok_oracle), app.document_text(doc).unwrap_or_default(), app.document(doc).unwrap().revision),
    );
    let saved = app.save_document(doc).map(|r| r.bytes_written);
    check(failures, "control-missed-save-right-after-typing-without-poll-writes-latest-text", saved.is_ok() && disk_text(&path) == "// fn b() { let x = 1; }\n", format!("saved={saved:?} disk={:?}", disk_text(&path)));
}

fn revision_gap_with_sink_edit(failures: &mut Vec<String>) {
    use scode_app_seam as sapp;
    use scode_app_seam::w53_seam as seam;
    let fx = fixture("missed-gap");
    let path = write_text(&fx.root, "a.rs", "fn a() {}\n");
    let app = sapp::App::new(sapp::AppConfig::with_storage_root(fx.storage.clone())).unwrap();
    let p = app.open_project(&fx.root, scode_app_seam::TrustDecision::Untrusted).unwrap();
    let fake = sapp::testing::ShadowFakeDocument::new(DocId::new(610), "fn a() {}\n");
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let sink: scode_app_seam::SharedSink = Arc::new(Mutex::new(fake.clone()));
    let doc = app.open_document_shared(p, &path, &sapp::OpenOpts::default(), source, sink).unwrap();
    fake.insert_utf16(0, "A").unwrap();
    fake.insert_utf16(1, "B").unwrap();
    let pending = seam::pending_shared_len(&app, doc);
    let dropped = seam::drop_first_pending_shared(&app, doc);
    seam::drain(&app, doc);
    let after_gap = (app.document_text(doc).unwrap_or_default(), fake.text(), seam::pending_shared_len(&app, doc), seam::last_seen(&app, doc));
    fake.insert_utf16(0, "C").unwrap();
    seam::drain(&app, doc);
    let final_text = app.document_text(doc).unwrap_or_default();
    let info = app.document(doc).unwrap();
    check(
        failures,
        "attack-missed-revision-gap-dropped-batch-resyncs-from-snapshot-and-recovers",
        pending == 2 && dropped == Some((0, 1)) && after_gap.0 == after_gap.1 && after_gap.2 == 0 && after_gap.3 == Some(2) && final_text == fake.text() && info.revision == fake.revision() && seam::last_seen(&app, doc) == Some(3),
        format!("pending_before={pending} dropped={dropped:?} after_gap={after_gap:?} final==fake={} rev={:?}/{:?}", final_text == fake.text(), info.revision, fake.revision()),
    );
}

fn concurrent_poll_vs_typing(failures: &mut Vec<String>) {
    let (_fx, app, p, path) = quiet_project("missed-concurrent", "a.txt", "start\n");
    let (fake, source, sink) = shared_pair(620, "start\n");
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).expect("open shared");
    let conformance = scode_app::testing::document_source_conformance(|text| {
        let (_f, source, sink) = shared_pair(621, text);
        Ok((source, sink))
    });
    let typer = fake.clone();
    let n = 4000usize;
    let t = std::thread::spawn(move || {
        for i in 0..n {
            let text = typer.text();
            let at = u32::try_from(text.encode_utf16().count()).unwrap();
            typer.insert_utf16(at, if i % 2 == 0 { "x" } else { "y" }).expect("insert");
        }
    });
    let mut polls = 0usize;
    let mut mismatches = 0usize;
    while !t.is_finished() {
        let _ = app.poll_events(Duration::ZERO);
        polls += 1;
        if app.document_text(doc).unwrap_or_default() != fake.text() {
            mismatches += 1;
        }
        if polls % 64 == 0 {
            std::thread::sleep(Duration::from_micros(200));
        }
    }
    t.join().unwrap();
    let _ = app.poll_events(Duration::ZERO);
    let text = app.document_text(doc).unwrap_or_default();
    let info = app.document(doc).unwrap();
    check(
        failures,
        "attack-missed-concurrent-poll-versus-typing-thread-final-state-consistent",
        conformance.is_ok() && text == fake.text() && info.revision == fake.revision(),
        format!("conformance={conformance:?} polls={polls} mid_flight_mismatches={mismatches} rev={:?}/{:?} text==fake={}", info.revision, fake.revision(), text == fake.text()),
    );
}

fn session_restore_shared(failures: &mut Vec<String>) {
    let fx = fixture("missed-restore");
    let a = write_text(&fx.root, "a.rs", "fn a() {}\n");
    let b = write_text(&fx.root, "b.txt", "b\n");
    let storage = fx.storage.clone();
    let root = fx.root.clone();
    let (fake_a_text, handle_a) = {
        let app = new_app(&storage);
        let p = open_untrusted(&app, &root);
        wait_index_complete(&app, p);
        settle(&app, 1);
        let (fake_a, source_a, sink_a) = shared_pair(630, "fn a() {}\n");
        let doc_a = app.open_document_shared(p, &a, &OpenOpts::default(), source_a, sink_a).unwrap();
        let (fake_b, source_b, sink_b) = shared_pair(631, "b\n");
        let doc_b = app.open_document_shared(p, &b, &OpenOpts::default(), source_b, sink_b).unwrap();
        fake_a.insert_utf16(3, "X").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        let prompt = app.close_project(p, DirtyPolicy::Prompt).map(|r| r.closed).map_err(|e| e.code);
        let still = app.document(doc_a).is_ok() && app.document(doc_b).is_ok();
        let discard = app.close_project(p, DirtyPolicy::Discard).map(|r| r.closed).map_err(|e| e.code);
        check(
            failures,
            "control-missed-close-project-prompt-refuses-dirty-shared-docs-discard-closes",
            prompt == Ok(false) && still && discard == Ok(true),
            format!("prompt={prompt:?} still_open={still} discard={discard:?}"),
        );
        (fake_a.text(), doc_a)
    };
    let app = new_app(&storage);
    let p = app.open_project(&root, TrustDecision::UseStored).expect("reopen project");
    wait_index_complete(&app, p);
    let docs = app.documents(p);
    let restored_a = docs.iter().find(|d| d.path == a).map(|d| d.handle);
    let restored_b = docs.iter().find(|d| d.path == b).map(|d| d.handle);
    let (fake_a2, source_a2, sink_a2) = shared_pair(632, "fn a() {}\n");
    let attach_a = restored_a.map(|h| app.open_document_shared(p, &a, &OpenOpts::default(), source_a2, sink_a2).map(|nh| nh == h)).unwrap_or(Err(ScodeError::new(ErrorCode::NotFound, "a not restored")));
    let (fake_b2, source_b2, sink_b2) = shared_pair(633, "b typed\n");
    let attach_b = restored_b.map(|h| (app.open_document_shared(p, &b, &OpenOpts::default(), source_b2, sink_b2).map_err(|e| e.code), h)).unwrap_or((Err(ErrorCode::NotFound), DocHandle::new(0)));
    let b_info = app.document(attach_b.1);
    let a_shared = restored_a.map(|h| doc_is_shared(&app, h)).unwrap_or(false);
    check(
        failures,
        "attack-missed-session-restored-headless-docs-reattach-on-equal-text-conflict-on-different",
        docs.len() == 2 && attach_a == Ok(true) && a_shared && attach_b.0 == Err(ErrorCode::Conflict) && b_info.as_ref().map(|i| i.path == b && !i.dirty).unwrap_or(false) && app.document_text(attach_b.1).unwrap_or_default() == "b\n",
        format!("restored={} attach_a={attach_a:?} a_shared={a_shared} attach_b={:?} b_info={:?}", docs.len(), attach_b.0, b_info.as_ref().map(|i| (i.path.clone(), i.dirty))),
    );
    let closed = app.close_document(p, attach_b.1, DirtyPolicy::Discard).map_err(|e| e.code);
    let sink_b3: SharedSink = Arc::new(Mutex::new(fake_b2.clone()));
    let fresh = app.open_document_shared(p, &b, &OpenOpts::default(), Arc::new(fake_b2.clone()), sink_b3).map_err(|e| e.code);
    let fresh_info = fresh.as_ref().ok().and_then(|h| app.document(*h).ok());
    let fresh_handle = fresh.unwrap();
    let text_at_open = app.document_text(fresh_handle).unwrap_or_default();
    let conflict_at_open = conflict_of(&app, fresh_handle);
    let dirty_at_open = fresh_info.as_ref().map(|i| i.dirty).unwrap_or(false);
    fake_b2.insert_utf16(0, "T").unwrap();
    let _ = app.poll_events(Duration::ZERO);
    let save_before_consent = app.save_document(fresh_handle).map(|r| (r.overwrote_external, r.consented)).map_err(|e| e.code);
    let disk_before_consent = disk_text(&b);
    let kept = app.resolve_conflict(fresh_handle, ConflictResolution::KeepMine).map(|h| h == fresh_handle);
    let saved = app.save_document(fresh_handle).map(|r| (r.overwrote_external, r.consented)).map_err(|e| e.code);
    let disk_after_save = disk_text(&b);
    std::fs::write(&b, "b2\n").unwrap();
    let ev = settle(&app, 3);
    let reloads = ev.iter().filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == fresh_handle)).count();
    check(
        failures,
        "attack-missed-fresh-shared-open-over-a-clean-editor-buffer-that-differs-from-disk",
        closed.is_ok() && fresh_handle != attach_b.1 && text_at_open == "b typed\n" && conflict_at_open == Some(ConflictView::ChangedOnDisk) && save_before_consent == Err(ErrorCode::Conflict) && disk_before_consent == "b\n",
        format!("closed={closed:?} fresh_handle={fresh_handle:?} doc_dirty_at_open={dirty_at_open} disk_at_open={:?} editor_text_at_open={text_at_open:?} conflict_at_open={conflict_at_open:?} save_after_typing={save_before_consent:?} disk_after_that_save={disk_before_consent:?} editor_text_after_later_external_write={:?} reload_events={reloads}", "b\n", fake_b2.text()),
    );
    check(
        failures,
        "attack-missed-keepmine-save-after-fresh-shared-conflict-reports-the-overwrite",
        kept == Ok(true) && saved == Ok((true, true)) && disk_after_save == "Tb typed\n",
        format!("kept={kept:?} saved={saved:?} disk={disk_after_save:?}"),
    );
    let _ = (fake_a_text, handle_a, fake_a2);
}

fn ro_shared_dirty_external(failures: &mut Vec<String>) {
    let (fx, app, p, path) = quiet_project("missed-ro-shared", "a.rs", "fn a() {}\n");
    let _ro = app.open_document_read_only(&path).unwrap();
    let (fake, source, sink) = shared_pair(640, "fn a() {}\n");
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).unwrap();
    fake.insert_utf16(0, "T").unwrap();
    let _ = app.poll_events(Duration::ZERO);
    std::fs::write(&path, "fn b() {}\n").unwrap();
    settle(&app, 3);
    let conflict_before = conflict_of(&app, doc);
    let kept = app.resolve_conflict(doc, ConflictResolution::KeepMine).map(|h| h == doc);
    let save = app.save_document(doc).map_err(|e| e.code);
    let info = app.document(doc).unwrap();
    let save_as = app.save_as(p, doc, &fx.root.join("c.rs"), false).map_err(|e| e.code);
    check(
        failures,
        "attack-missed-readonly-shared-dirty-doc-external-change-conflicts-and-stays-unsaveable",
        fake.text() == "Tfn a() {}\n" && conflict_before == Some(ConflictView::ChangedOnDisk) && kept == Ok(true) && save == Err(ErrorCode::Permission) && save_as == Err(ErrorCode::Permission) && info.read_only && disk_text(&path) == "fn b() {}\n",
        format!("fake={:?} conflict={:?} kept={kept:?} save={save:?} save_as={save_as:?} disk={:?}", fake.text(), info.conflict, disk_text(&path)),
    );
}

pub fn run_all(failures: &mut Vec<String>) {
    drain_order_interleave(failures);
    exactly_once_resync(failures);
    revision_gap_with_sink_edit(failures);
    concurrent_poll_vs_typing(failures);
    session_restore_shared(failures);
    ro_shared_dirty_external(failures);
}
