use super::*;
use scode_app::testing::ShadowFakeDocument;
use scode_workspace::ConflictView;
use std::sync::Arc;

fn settle_until(app: &App, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        let _ = app.poll_events(Duration::from_millis(20));
    }
}

fn conflict_of(app: &App, doc: scode_app::DocHandle) -> Option<ConflictView> {
    app.document(doc).ok().map(|i| i.conflict)
}

fn utf16be_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFEu8, 0xFF];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_be_bytes());
    }
    out
}

fn shared_pair(doc_id: u32, text: &str) -> (ShadowFakeDocument, Arc<dyn scode_proto::DocumentSource>, scode_app::SharedSink) {
    let fake = ShadowFakeDocument::new(scode_proto::DocId::new(doc_id), text);
    let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
    let sink: scode_app::SharedSink = Arc::new(std::sync::Mutex::new(fake.clone()));
    (fake, source, sink)
}

fn doc_is_shared(app: &App, doc: scode_app::DocHandle) -> bool {
    let text = app.document_text(doc).unwrap_or_default();
    matches!(app.document_edited(doc, &text), Err(e) if e.code == ErrorCode::Conflict)
}

fn extended_ro(failures: &mut Vec<String>) {
    {
        let fx = fixture("w48-ro-watch");
        let path = write_text(&fx.root, "a.txt", "one\n");
        let app = new_app(&fx.storage);
        let _p = open_untrusted(&app, &fx.root);
        let ro = app.open_document_read_only(&path).expect("ro open inside");
        settle_until(&app, || app.document_text(ro).map(|t| t == "one\n").unwrap_or(false));
        std::fs::write(&path, "two\n").unwrap();
        settle_until(&app, || app.document_text(ro).map(|t| t == "two\n").unwrap_or(false));
        let info = app.document(ro).expect("info after watcher reload");
        let save = app.save_document(ro).map_err(|e| e.code);
        let bytes = std::fs::read(&path).unwrap_or_default();
        check(failures, "attack-ro-watcher-clean-reload-stays-readonly", info.read_only && save == Err(ErrorCode::Permission) && bytes == b"two\n", format!("read_only={} save={save:?} bytes={bytes:?} text={:?}", info.read_only, app.document_text(ro).unwrap_or_default()));
    }
    {
        let fx = fixture("w48-ro-folder-rename");
        let path = write_text(&fx.root, "sub/f.txt", "f\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let ro = app.open_document_read_only(&path).expect("ro open in sub");
        let renamed = app.rename_file(p, &fx.root.join("sub"), &fx.root.join("sub2"));
        let info = app.document(ro).expect("info after folder rename");
        let save = app.save_document(ro).map_err(|e| e.code);
        let closed = app.close_document(p, ro, DirtyPolicy::Discard);
        let fresh = write_text(&fx.root, "sub/f.txt", "fresh\n");
        let reopened = app.open_document(p, &fresh).expect("reopen recreated");
        let ro_after = app.document(reopened).map(|i| i.read_only);
        check(failures, "attack-ro-folder-rename-flag-follows-and-clears", renamed.is_ok() && info.read_only && info.path.ends_with("sub2/f.txt") && save == Err(ErrorCode::Permission) && closed.is_ok() && ro_after == Ok(false), format!("rename_ok={} read_only={} path={} save={save:?} closed={closed:?} recreated_read_only={ro_after:?}", renamed.is_ok(), info.read_only, info.path.display()));
    }
    {
        let fx = fixture("w48-ro-delete-file");
        let path = write_text(&fx.root, "a.txt", "a\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let _ro = app.open_document_read_only(&path).expect("ro open delete case");
        let del = app.delete_file(p, &path, DirtyPolicy::Discard).map_err(|e| e.code);
        let gone = !path.exists();
        let fresh = write_text(&fx.root, "a.txt", "fresh\n");
        let reopened = app.open_document(p, &fresh).expect("reopen after delete_file");
        let ro_after = app.document(reopened).map(|i| i.read_only);
        check(failures, "attack-ro-delete-file-then-recreate-editable", del.is_ok() && gone && ro_after == Ok(false), format!("delete={del:?} gone={gone} recreated_read_only={ro_after:?}"));
    }
    {
        let fx = fixture("w48-ext-delete3");
        let path = write_text(&fx.root, "c.txt", "c\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &path).expect("open c");
        for _ in 0..25 {
            let _ = app.poll_events(Duration::from_millis(20));
        }
        let mut seen: Vec<bool> = Vec::new();
        for _episode in 0..3 {
            std::fs::remove_file(&path).unwrap();
            settle_until(&app, || conflict_of(&app, doc) == Some(ConflictView::DeletedOnDisk));
            seen.push(conflict_of(&app, doc) == Some(ConflictView::DeletedOnDisk));
            app.resolve_conflict(doc, ConflictResolution::KeepMine).expect("keep mine");
            if app.save_document(doc).is_err() {
                seen.push(false);
                break;
            }
        }
        check(failures, "attack-ext-delete-three-episodes-via-save-recreate", seen == vec![true, true, true] && conflict_of(&app, doc) == Some(ConflictView::Clean) && path.exists(), format!("episodes={seen:?} final_conflict={:?} exists={}", conflict_of(&app, doc), path.exists()));
    }
    {
        let fx = fixture("w48-ro-outside-resolve");
        let outside = fx.base.join("outside.txt");
        std::fs::write(&outside, "out1\n").unwrap();
        let app = new_app(&fx.storage);
        let ro = app.open_document_read_only(&outside).expect("ro outside");
        let edited = app.document_edited(ro, "out-edited\n").map_err(|e| e.code);
        std::fs::write(&outside, "out2\n").unwrap();
        settle_until(&app, || conflict_of(&app, ro) == Some(ConflictView::ChangedOnDisk));
        let before = conflict_of(&app, ro);
        let resolved = app.resolve_conflict(ro, ConflictResolution::Reload);
        let (ro_after, save_after, text_after) = match &resolved {
            Ok(h) => (app.document(*h).map(|i| i.read_only).map_err(|e| e.code), app.save_document(*h).map_err(|e| e.code), app.document_text(*h).unwrap_or_default()),
            Err(e) => (Err(e.code), Err(e.code), String::new()),
        };
        check(failures, "attack-detached-ro-external-change-surfaces-conflict", before == Some(ConflictView::ChangedOnDisk), format!("edited={edited:?} before={before:?} text={:?}", app.document_text(ro).unwrap_or_default()));
        check(failures, "attack-ro-outside-resolve-reload-stays-readonly", edited.is_ok() && resolved.is_ok() && ro_after == Ok(true) && save_after == Err(ErrorCode::Permission) && text_after == "out2\n", format!("edited={edited:?} before={before:?} resolved={resolved:?} read_only_after={ro_after:?} save_after={save_after:?} text_after={text_after:?}"));
    }
}

fn shared_cases(failures: &mut Vec<String>) {
    {
        let fx = fixture("w48-shared-ghost-crlf");
        let path = fx.root.join("ghost.rs");
        let text = "fn a() {}\r\nfn b() {}\r\n";
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (_fake, source, sink) = shared_pair(201, text);
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared ghost");
        let eol = app.document(doc).map(|i| i.eol);
        let saved = app.save_document(doc).map_err(|e| e.code);
        let bytes = std::fs::read(&path).unwrap_or_default();
        check(failures, "attack-shared-nonexistent-crlf-open-save-keeps-crlf-bytes", eol == Ok(Eol::Crlf) && saved.is_ok() && bytes == text.as_bytes(), format!("eol={eol:?} save={saved:?} bytes={bytes:?} expected={:?}", text.as_bytes()));
    }
    {
        let fx = fixture("w48-shared-ghost-lf");
        let path = fx.root.join("ghost.rs");
        let text = "fn a() {}\nfn b() {}\n";
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (_fake, source, sink) = shared_pair(202, text);
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared ghost lf");
        let saved = app.save_document(doc).map_err(|e| e.code);
        let bytes = std::fs::read(&path).unwrap_or_default();
        check(failures, "control-shared-nonexistent-lf-open-save-keeps-lf-bytes", saved.is_ok() && bytes == text.as_bytes(), format!("save={saved:?} bytes={bytes:?}"));
    }
    {
        let fx = fixture("w48-shared-over-ro");
        let path = write_text(&fx.root, "a.rs", "fn a() {}\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let _ro = app.open_document_read_only(&path).expect("ro open first");
        let (fake, source, sink) = shared_pair(203, "fn a() {}\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("shared over ro");
        let shared_after = doc_is_shared(&app, doc);
        fake.insert_utf16(3, "X").expect("fake insert");
        let _ = app.poll_events(Duration::ZERO);
        let text = app.document_text(doc).unwrap_or_default();
        check(failures, "attack-shared-open-over-readonly-headless-attaches", shared_after && text == "fn Xa() {}\n", format!("shared={shared_after} text={text:?} same_handle={}", doc == _ro));
    }
    {
        let fx = fixture("w48-shared-over-editable");
        let path = write_text(&fx.root, "a.rs", "fn a() {}\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let first = app.open_document(p, &path).expect("normal open first");
        let (fake, source, sink) = shared_pair(204, "fn a() {}\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("shared over editable");
        let shared_after = doc_is_shared(&app, doc);
        fake.insert_utf16(3, "X").expect("fake insert");
        let _ = app.poll_events(Duration::ZERO);
        let text = app.document_text(doc).unwrap_or_default();
        check(failures, "attack-shared-open-over-editable-headless-attaches", shared_after && text == "fn Xa() {}\n", format!("shared={shared_after} text={text:?} same_handle={}", doc == first));
    }
    {
        let fx = fixture("w48-shared-saveas");
        let path = write_text(&fx.root, "a.rs", "fn a() {}\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(205, "fn a() {}\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared saveas");
        fake.insert_utf16(3, "X").expect("insert1");
        let target = fx.root.join("copy.rs");
        let saved_as = app.save_as(p, doc, &target, false).map_err(|e| e.code);
        fake.insert_utf16(0, "//").expect("insert2");
        let _ = app.poll_events(Duration::ZERO);
        let text = app.document_text(doc).unwrap_or_default();
        let shared_after = doc_is_shared(&app, doc);
        let save = app.save_document(doc).map_err(|e| e.code);
        let bytes = std::fs::read(&target).unwrap_or_default();
        let info_path = app.document(doc).map(|i| i.path).unwrap_or_default();
        check(failures, "attack-shared-save-as-keeps-sharing-and-writes-new-path", saved_as.is_ok() && shared_after && text == "//fn Xa() {}\n" && save.is_ok() && bytes == b"//fn Xa() {}\n" && info_path == target, format!("save_as={saved_as:?} shared={shared_after} text={text:?} save={save:?} bytes={bytes:?} path={}", info_path.display()));
    }
    {
        let fx = fixture("w48-shared-rename");
        let path = write_text(&fx.root, "a.rs", "fn a() {}\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(206, "fn a() {}\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared rename");
        let newpath = fx.root.join("renamed.rs");
        let renamed = app.rename_file(p, &path, &newpath).map_err(|e| e.code);
        fake.insert_utf16(3, "X").expect("insert after rename");
        let _ = app.poll_events(Duration::ZERO);
        let text = app.document_text(doc).unwrap_or_default();
        let shared_after = doc_is_shared(&app, doc);
        let save = app.save_document(doc).map_err(|e| e.code);
        let bytes = std::fs::read(&newpath).unwrap_or_default();
        check(failures, "attack-shared-rename-keeps-sharing", renamed.is_ok() && shared_after && text == "fn Xa() {}\n" && save.is_ok() && bytes == b"fn Xa() {}\n", format!("rename={renamed:?} shared={shared_after} text={text:?} save={save:?} bytes={bytes:?} old_exists={}", path.exists()));
    }
    {
        let fx = fixture("w48-shared-watch-clean");
        let path = write_text(&fx.root, "a.txt", "one\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(207, "one\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared watch clean");
        std::fs::write(&path, "two\n").unwrap();
        settle_until(&app, || app.document_text(doc).map(|t| t == "two\n").unwrap_or(false));
        let info = app.document(doc).expect("info");
        check(failures, "control-shared-watcher-clean-external-resyncs-editor", fake.text() == "two\n" && !info.dirty, format!("fake={:?} dirty={} text={:?}", fake.text(), info.dirty, app.document_text(doc).unwrap_or_default()));
    }
    {
        let fx = fixture("w48-shared-watch-dirty");
        let path = write_text(&fx.root, "a.txt", "one\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(208, "one\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared watch dirty");
        fake.insert_utf16(0, "X").expect("editor insert");
        std::fs::write(&path, "ext\n").unwrap();
        settle_until(&app, || conflict_of(&app, doc) == Some(ConflictView::ChangedOnDisk));
        check(failures, "attack-shared-watcher-dirty-external-does-not-overwrite-editor", fake.text() == "Xone\n" && app.document_text(doc).unwrap_or_default() == "Xone\n", format!("fake={:?} conflict={:?} text={:?}", fake.text(), conflict_of(&app, doc), app.document_text(doc).unwrap_or_default()));
    }
    {
        let fx = fixture("w48-shared-watch-delete");
        let path = write_text(&fx.root, "a.txt", "one\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(209, "one\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared watch delete");
        std::fs::remove_file(&path).unwrap();
        settle_until(&app, || conflict_of(&app, doc) == Some(ConflictView::DeletedOnDisk));
        let seen1 = conflict_of(&app, doc) == Some(ConflictView::DeletedOnDisk);
        std::fs::write(&path, "one\n").unwrap();
        settle_until(&app, || conflict_of(&app, doc) == Some(ConflictView::Clean));
        let seen_clean = conflict_of(&app, doc) == Some(ConflictView::Clean);
        std::fs::remove_file(&path).unwrap();
        settle_until(&app, || conflict_of(&app, doc) == Some(ConflictView::DeletedOnDisk));
        let seen2 = conflict_of(&app, doc) == Some(ConflictView::DeletedOnDisk);
        check(failures, "attack-shared-external-delete-recreate-delete-episodes", seen1 && seen_clean && seen2 && fake.text() == "one\n", format!("seen1={seen1} clean={seen_clean} seen2={seen2} fake={:?}", fake.text()));
    }
    {
        let fx = fixture("w48-shared-seteol");
        let path = write_text(&fx.root, "a.txt", "a\nb\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(210, "a\nb\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared seteol");
        let r1 = app.set_eol(p, doc, Eol::Crlf);
        let fake1 = fake.text();
        let save1 = app.save_document(doc).map_err(|e| e.code);
        let bytes1 = std::fs::read(&path).unwrap_or_default();
        let r2 = app.set_eol(p, doc, Eol::Crlf);
        let fake2 = fake.text();
        let save2 = app.save_document(doc).map_err(|e| e.code);
        let bytes2 = std::fs::read(&path).unwrap_or_default();
        check(failures, "attack-shared-set-eol-crlf-via-sink-no-double-cr", r1.as_ref().map(|v| v.is_empty()) == Ok(true) && fake1 == "a\r\nb\r\n" && save1.is_ok() && bytes1 == b"a\r\nb\r\n" && r2.as_ref().map(|v| v.is_empty()) == Ok(true) && fake2 == "a\r\nb\r\n" && save2.is_ok() && bytes2 == b"a\r\nb\r\n", format!("r1={r1:?} fake1={fake1:?} bytes1={bytes1:?} r2={r2:?} fake2={fake2:?} bytes2={bytes2:?}"));
    }
    {
        let fx = fixture("w48-shared-reopen-guessed");
        let bytes0 = utf16le_bom("a\r\nb\r\n");
        let path = write_bytes(&fx.root, "x.txt", &bytes0);
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(211, "a\r\nb\r\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared reopen");
        let reopened = app.reopen_with_encoding(p, doc, Encoding::Guessed).map_err(|e| e.code);
        let save = app.save_document(doc).map_err(|e| e.code);
        let bytes = std::fs::read(&path).unwrap_or_default();
        check(failures, "attack-shared-reopen-guessed-utf16le-keeps-bytes", reopened.is_ok() && save.is_ok() && bytes == bytes0 && fake.text() == "a\r\nb\r\n", format!("reopened={reopened:?} save={save:?} bytes={bytes:?} original={bytes0:?} fake={:?}", fake.text()));
    }
    {
        let fx = fixture("w48-shared-drain-find-save");
        let path = write_text(&fx.root, "a.txt", "alpha\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(212, "alpha\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared drain");
        fake.insert_utf16(0, "needle ").expect("insert needle");
        let found = app.find_in_document(doc, &scode_app::FindQuery::literal("needle")).map(|v| v.len());
        fake.insert_utf16(0, "beta ").expect("insert beta");
        let save = app.save_document(doc).map_err(|e| e.code);
        let bytes = std::fs::read(&path).unwrap_or_default();
        check(failures, "attack-shared-find-and-save-drain-pending-batches", found == Ok(1) && save.is_ok() && bytes == b"beta needle alpha\n", format!("found={found:?} save={save:?} bytes={bytes:?} fake={:?}", fake.text()));
    }
    {
        let fx = fixture("w48-shared-reload");
        let path = write_text(&fx.root, "a.txt", "one\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(213, "one\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared reload");
        let h2 = app.reload_document(doc).expect("reload shared");
        let shared_after = doc_is_shared(&app, h2);
        fake.insert_utf16(0, "X").expect("insert after reload");
        let _ = app.poll_events(Duration::ZERO);
        let text = app.document_text(h2).unwrap_or_default();
        check(failures, "control-shared-reload-document-recreates-headless-documented", !shared_after && text == "one\n", format!("shared_after={shared_after} text={text:?} fake={:?} same_handle={}", fake.text(), h2 == doc));
    }
    {
        let initial = "fn main() {\n    let x = 1;\n}\n";
        let final_text = "fn Xmain() {\n    let z = 3;\n    let x = 1;\n}\n";
        let fx = fixture("w48-shared-multiedit");
        let path_a = write_text(&fx.root, "a.rs", initial);
        let path_b = write_text(&fx.root, "b.rs", final_text);
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(214, initial);
        let doc = app.open_document_shared(p, &path_a, &scode_app::OpenOpts::default(), source, sink).expect("open shared multiedit");
        let oracle = app.open_document(p, &path_b).expect("open oracle");
        fake.insert_utf16(3, "X").expect("insert X");
        fake.insert_utf16(13, "    let z = 3;\n").expect("insert line");
        let _info = app.document(doc).expect("info drains both batches");
        let text = app.document_text(doc).unwrap_or_default();
        let range = scode_proto::ByteRange { start: 0, end: final_text.len() as u32 };
        let tok_shared = app.highlight(doc, range, Duration::from_millis(500));
        let tok_oracle = app.highlight(oracle, range, Duration::from_millis(500));
        let dbg = |r: &Result<scode_syntax::TokenBatch, scode_proto::ScodeError>| match r { Ok(b) => format!("complete={} {:?}", b.complete, b.tokens), Err(e) => format!("err={e:?}") };
        check(failures, "attack-shared-two-batch-window-highlight-matches-fresh-open", text == final_text && dbg(&tok_shared) == dbg(&tok_oracle), format!("text={text:?} shared={} oracle={}", dbg(&tok_shared), dbg(&tok_oracle)));
    }
    {
        let initial = "fn a() {}\rfn b() {}\r";
        let final_text = "fn Xa() {}\rfn b() {}\r";
        let fx = fixture("w48-shared-cr");
        let path_a = write_bytes(&fx.root, "a.rs", initial.as_bytes());
        let path_b = write_bytes(&fx.root, "b.rs", final_text.as_bytes());
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(215, initial);
        let doc = app.open_document_shared(p, &path_a, &scode_app::OpenOpts::default(), source, sink).expect("open shared cr");
        let oracle = app.open_document(p, &path_b).expect("open oracle cr");
        fake.insert_utf16(3, "X").expect("insert X cr");
        let _ = app.poll_events(Duration::ZERO);
        let text = app.document_text(doc).unwrap_or_default();
        let range = scode_proto::ByteRange { start: 0, end: final_text.len() as u32 };
        let tok_shared = app.highlight(doc, range, Duration::from_millis(500));
        let tok_oracle = app.highlight(oracle, range, Duration::from_millis(500));
        let dbg = |r: &Result<scode_syntax::TokenBatch, scode_proto::ScodeError>| match r { Ok(b) => format!("complete={} {:?}", b.complete, b.tokens), Err(e) => format!("err={e:?}") };
        check(failures, "attack-shared-cr-only-highlight-matches-fresh-open", text == final_text && dbg(&tok_shared) == dbg(&tok_oracle), format!("text={text:?} shared={} oracle={}", dbg(&tok_shared), dbg(&tok_oracle)));
    }
    {
        let fx = fixture("w48-shared-close");
        let path = write_text(&fx.root, "a.txt", "one\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = shared_pair(216, "one\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared close");
        let closed = app.close_document(p, doc, DirtyPolicy::Discard).map_err(|e| e.code);
        fake.insert_utf16(0, "X").expect("insert after close");
        let _ = app.poll_events(Duration::ZERO);
        let reopened = app.open_document(p, &path).expect("reopen after shared close");
        let text = app.document_text(reopened).unwrap_or_default();
        check(failures, "attack-shared-close-unsubscribes-editor-batches", closed.is_ok() && text == "one\n", format!("closed={closed:?} text={text:?} fake={:?}", fake.text()));
    }
}

fn eol_extended(failures: &mut Vec<String>) {
    {
        let bytes0 = utf16be_bom("a\r\nb\r\n");
        let fx = fixture("w48-eol-guessed-be");
        let path = write_bytes(&fx.root, "x.txt", &bytes0);
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &path).expect("open be");
        let reopened = app.reopen_with_encoding(p, doc, Encoding::Guessed).map_err(|e| e.code);
        let eol = app.document(doc).map(|i| i.eol);
        let save = app.save_document(doc).map_err(|e| e.code);
        let bytes = std::fs::read(&path).unwrap_or_default();
        check(failures, "attack-eol-reopen-guessed-utf16be-keeps-crlf-bytes", reopened.is_ok() && eol == Ok(Eol::Crlf) && save.is_ok() && bytes == bytes0, format!("reopened={reopened:?} eol={eol:?} save={save:?} bytes={bytes:?} original={bytes0:?}"));
    }
    {
        let mut bytes0 = vec![0xEFu8, 0xBB, 0xBF];
        bytes0.extend_from_slice(b"a\r\nb\r\n");
        let fx = fixture("w48-eol-guessed-utf8bom");
        let path = write_bytes(&fx.root, "x.txt", &bytes0);
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &path).expect("open utf8bom");
        let reopened = app.reopen_with_encoding(p, doc, Encoding::Guessed).map_err(|e| e.code);
        let save = app.save_document(doc).map_err(|e| e.code);
        let bytes = std::fs::read(&path).unwrap_or_default();
        check(failures, "attack-eol-reopen-guessed-utf8bom-keeps-crlf-bytes", reopened.is_ok() && save.is_ok() && bytes == bytes0, format!("reopened={reopened:?} save={save:?} bytes={bytes:?} original={bytes0:?}"));
    }
    {
        let bytes0 = utf16le_bom("a\r\nb\r\n");
        let fx = fixture("w48-eol-u16-setlf");
        let path = write_bytes(&fx.root, "x.txt", &bytes0);
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &path).expect("open u16 setlf");
        let reopened = app.reopen_with_encoding(p, doc, Encoding::Utf16Le).map_err(|e| e.code);
        let seteol = app.set_eol(p, doc, Eol::Lf).map_err(|e| e.code);
        let save = app.save_document(doc).map_err(|e| e.code);
        let bytes = std::fs::read(&path).unwrap_or_default();
        check(failures, "attack-eol-reopen-utf16le-then-set-eol-lf-exact-bytes", reopened.is_ok() && seteol.is_ok() && save.is_ok() && bytes == utf16le_bom("a\nb\n"), format!("reopened={reopened:?} seteol={seteol:?} save={save:?} bytes={bytes:?} expected={:?}", utf16le_bom("a\nb\n")));
    }
    {
        let bytes0 = utf16be_bom("a\r\nb\r\n");
        let fx = fixture("w48-eol-saveas-be");
        let path = write_bytes(&fx.root, "x.txt", &bytes0);
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &path).expect("open be saveas");
        app.reopen_with_encoding(p, doc, Encoding::Guessed).expect("reopen be saveas");
        let target = fx.root.join("copy.txt");
        let saved = app.save_as(p, doc, &target, false).map_err(|e| e.code);
        let bytes = std::fs::read(&target).unwrap_or_default();
        check(failures, "attack-eol-save-as-after-guessed-utf16be-exact", saved.is_ok() && bytes == bytes0, format!("save_as={saved:?} bytes={bytes:?} original={bytes0:?}"));
    }
}

fn listdir_extended(failures: &mut Vec<String>) {
    let names = |app: &App, p: ProjectHandle, dir: &Path| -> Vec<String> {
        app.list_dir(p, dir, &ListOpts { show_hidden: false, use_ignore_rules: true }).expect("list").iter().map(|e| e.name.clone()).collect()
    };
    {
        let fx = fixture("w48-list-deep");
        write_text(&fx.root, ".gitignore", "*.log\n");
        write_text(&fx.root, "a/.gitignore", "!keep.log\nignored-a.txt\n");
        write_text(&fx.root, "a/b/.gitignore", "ignored-b.txt\nkeep.log\n");
        for f in ["keep.txt", "keep.log", "ignored-b.txt", "ignored-a.txt", "x.log"] {
            write_text(&fx.root, &format!("a/b/{f}"), "x\n");
        }
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let got = names(&app, p, &fx.root.join("a/b"));
        check(failures, "attack-list-dir-deep3-nested-stack-precedence", got == vec!["keep.txt".to_string()], format!("names={got:?}"));
    }
    {
        let fx = fixture("w48-list-dotignore");
        write_text(&fx.root, "d1/x.txt", "x\n");
        write_text(&fx.root, "d1/.gitignore", "x.txt\n");
        write_text(&fx.root, "d1/.ignore", "!x.txt\n");
        write_text(&fx.root, "d2/y.txt", "y\n");
        write_text(&fx.root, "d2/.gitignore", "!y.txt\n");
        write_text(&fx.root, "d2/.ignore", "y.txt\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let d1 = names(&app, p, &fx.root.join("d1"));
        let d2 = names(&app, p, &fx.root.join("d2"));
        check(failures, "attack-list-dir-dotignore-precedence-over-gitignore", d1.contains(&"x.txt".to_string()) && !d2.contains(&"y.txt".to_string()), format!("d1={d1:?} d2={d2:?}"));
    }
    {
        let fx = fixture("w48-list-edit");
        write_text(&fx.root, "sub/.gitignore", "first.txt\n");
        write_text(&fx.root, "sub/first.txt", "f\n");
        write_text(&fx.root, "sub/keep.txt", "k\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let before = names(&app, p, &fx.root.join("sub"));
        write_text(&fx.root, "sub/.gitignore", "first.txt\nkeep.txt\n");
        let after = names(&app, p, &fx.root.join("sub"));
        check(failures, "attack-list-dir-gitignore-edit-visible-on-next-call", !before.contains(&"first.txt".to_string()) && before.contains(&"keep.txt".to_string()) && !after.contains(&"keep.txt".to_string()), format!("before={before:?} after={after:?}"));
    }
    {
        let fx = fixture("w48-list-exclude");
        write_text(&fx.root, ".git/info/exclude", "deep-excl.txt\n");
        write_text(&fx.root, "sub/deep-excl.txt", "d\n");
        write_text(&fx.root, "sub/keep.txt", "k\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let got = names(&app, p, &fx.root.join("sub"));
        check(failures, "attack-list-dir-root-info-exclude-applies-in-subdir", !got.contains(&"deep-excl.txt".to_string()) && got.contains(&"keep.txt".to_string()), format!("names={got:?}"));
    }
    {
        let fx = fixture("w48-list-index-agree");
        write_text(&fx.root, ".gitignore", "*.log\n");
        write_text(&fx.root, "sub/.gitignore", "!keep.log\nignored.txt\n");
        write_text(&fx.root, "sub/keep.log", "k\n");
        write_text(&fx.root, "sub/ignored.txt", "i\n");
        write_text(&fx.root, "sub/keep.txt", "k\n");
        write_text(&fx.root, "top.log", "t\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        wait_index_complete(&app, p);
        let got = names(&app, p, &fx.root.join("sub"));
        let quick = app.quick_open(p, "keep", 50).map(|v| v.iter().map(|m| m.path.to_string_lossy().into_owned()).collect::<Vec<String>>());
        let quick_str = format!("{quick:?}");
        check(failures, "attack-list-dir-and-index-agree-on-nested-rules", got.contains(&"keep.log".to_string()) && !got.contains(&"ignored.txt".to_string()) && quick_str.contains("keep.log") && !quick_str.contains("ignored.txt") && !quick_str.contains("top.log"), format!("list={got:?} quick={quick_str}"));
    }
}

fn streamed_extended(failures: &mut Vec<String>) {
    {
        let fx = stream_fixture("w48-stream-delrefuse", 8, 50);
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        wait_index_complete(&app, p);
        let h = app.search_workspace_streamed(p, &needle_query()).expect("stream delrefuse");
        let del = app.delete_project(p, false).map_err(|e| e.code);
        let (rows, done) = collect_streamed(&app, h, Duration::from_secs(30));
        check(failures, "attack-stream-delete-project-unconfirmed-stream-completes", del == Err(ErrorCode::Permission) && done && rows > 0, format!("delete={del:?} done={done} rows={rows}"));
    }
    {
        let fx = stream_fixture("w48-stream-saveall", 8, 50);
        let rofile = write_text(&fx.root, "rofile.txt", "ro\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        wait_index_complete(&app, p);
        let ro = app.open_document_read_only(&rofile).expect("ro in stream saveall");
        let _ = app.document_edited(ro, "ro-changed\n");
        let h = app.search_workspace_streamed(p, &needle_query()).expect("stream saveall");
        let close = app.close_project(p, DirtyPolicy::SaveAll).map_err(|e| e.code);
        let (rows, done) = collect_streamed(&app, h, Duration::from_secs(30));
        check(failures, "attack-stream-close-saveall-blocked-by-readonly-stream-completes", close.is_err() && done && rows > 0, format!("close={close:?} done={done} rows={rows}"));
    }
    {
        let fx = stream_fixture("w48-stream-revoke-cancel", 8, 50);
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        wait_index_complete(&app, p);
        let h = app.search_workspace_streamed(p, &needle_query()).expect("stream revoke cancel");
        app.revoke_trust(&fx.root).expect("revoke");
        let cancel = app.cancel_search(h);
        let (_rows, done) = collect_streamed(&app, h, Duration::from_secs(30));
        check(failures, "attack-stream-revoke-then-cancel-delivers-done", cancel && done && app.trust_state(&fx.root) == TrustState::Untrusted, format!("cancel={cancel} done={done} trust_state={:?}", app.trust_state(&fx.root)));
    }
    {
        let fa = stream_fixture("w48-stream-two-a", 6, 50);
        let fb = stream_fixture("w48-stream-two-b", 6, 50);
        let app = new_app(&fa.storage);
        let pa = open_untrusted(&app, &fa.root);
        let pb = open_untrusted(&app, &fb.root);
        wait_index_complete(&app, pa);
        wait_index_complete(&app, pb);
        let ha = app.search_workspace_streamed(pa, &needle_query()).expect("stream a");
        let hb = app.search_workspace_streamed(pb, &needle_query()).expect("stream b");
        let closed = app.close_project(pa, DirtyPolicy::Discard).map_err(|e| e.code);
        let (done_a, done_b) = collect_two_streamed(&app, ha, hb, Duration::from_secs(30));
        let b_ok = app.open_document(pb, &fb.root.join("f0000.txt")).map(|d| app.document(d).is_ok()).unwrap_or(false);
        check(failures, "attack-stream-close-one-project-other-stream-completes", closed.is_ok() && done_a && done_b && b_ok, format!("closed={closed:?} done_a={done_a} done_b={done_b} b_usable={b_ok}"));
    }
}

fn trust_extended(failures: &mut Vec<String>) {
    {
        let fx = fixture("w48-trust-shared-open");
        let path = write_text(&fx.root, "a.rs", "fn a() {}\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let before = app.trust_state(&fx.root);
        let (_fake, source, sink) = shared_pair(220, "fn a() {}\n");
        let _doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("shared untrusted");
        let _ = app.poll_events(Duration::ZERO);
        let after = app.trust_state(&fx.root);
        check(failures, "attack-trust-shared-open-on-untrusted-grants-nothing", before == TrustState::Untrusted && after == TrustState::Untrusted && !app.capabilities(&fx.root).lsp, format!("before={before:?} after={after:?} caps_lsp={}", app.capabilities(&fx.root).lsp));
    }
    {
        let fx = fixture("w48-trust-ops");
        let path = write_text(&fx.root, "a.txt", "a\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &path).expect("open ops");
        let bad_lang = app.set_language(p, doc, "klingon").map_err(|e| e.code);
        let reopened = app.reopen_with_encoding(p, doc, Encoding::Guessed).map_err(|e| e.code);
        let _ = app.poll_events(Duration::ZERO);
        let ts = app.trust_state(&fx.root);
        check(failures, "attack-trust-ordinary-ops-on-untrusted-keep-untrusted", bad_lang == Err(ErrorCode::Parse) && reopened.is_ok() && ts == TrustState::Untrusted, format!("set_language={bad_lang:?} reopen={reopened:?} trust_state={ts:?}"));
    }
}

pub fn prepfalse_rename() -> bool {
    use scode_lsp::router::{Recipe, Recipes};
    use scode_proto::{DocId, LineCol};
    let base = std::env::var_os("TMPDIR").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"));
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let root = base.join(format!("w48-preprename-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let script = format!("{}/fake_server.py", env!("CARGO_MANIFEST_DIR"));
    let script = Path::new(&script).parent().unwrap().parent().unwrap().join("fake_server.py");
    let mut ok_all = true;
    for mode in ["false", "objfalse", "true"] {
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
        let doc = DocId::new(9951);
        let opened = client.open_document(doc, "file:///prep.rs", "rust", "hello world\n");
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if client.status().iter().any(|s| s.server_id.as_ref() == "fake" && s.state == scode_lsp::ServerState::Ready) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let prep = rt.block_on(client.prepare_rename(doc, LineCol::new(0, 3)));
        let renamed = rt.block_on(client.rename(doc, LineCol::new(0, 3), "renamed2"));
        std::thread::sleep(Duration::from_millis(100));
        let record_text = std::fs::read_to_string(&record).unwrap_or_default();
        let frame_sent = record_text.contains("textDocument/rename");
        println!("preprename mode={mode} open_ok={} prepare={prep:?} rename={renamed:?} rename_frame_sent={frame_sent}", opened.is_ok());
        let ok = if mode == "true" { frame_sent } else { !frame_sent && matches!(&renamed, Err(e) if e.code == ErrorCode::Lsp) };
        ok_all = ok_all && ok;
        drop(client);
        rt.shutdown_timeout(Duration::from_secs(2));
    }
    ok_all
}

pub fn run_all(failures: &mut Vec<String>) {
    extended_ro(failures);
    shared_cases(failures);
    eol_extended(failures);
    listdir_extended(failures);
    streamed_extended(failures);
    trust_extended(failures);
}