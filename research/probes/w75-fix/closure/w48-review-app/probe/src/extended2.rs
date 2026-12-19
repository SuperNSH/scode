use super::*;
use scode_app::testing::ShadowFakeDocument;
use scode_proto::DocumentSink;
use scode_workspace::ConflictView;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq)]
enum Script {
    RejectAll,
    TypeOnce,
    Delegate,
}

struct ScriptedSink {
    fake: ShadowFakeDocument,
    script: Arc<Mutex<Script>>,
}

impl DocumentSink for ScriptedSink {
    fn edit(&mut self, batch: scode_proto::EditBatch) -> scode_proto::ScodeResult<()> {
        let mut guard = self.script.lock().unwrap_or_else(|p| p.into_inner());
        match *guard {
            Script::RejectAll => Err(scode_proto::ScodeError::new(
                scode_proto::ErrorCode::Conflict,
                "scripted sink rejection",
            )),
            Script::Delegate => {
                drop(guard);
                return DocumentSink::edit(&mut self.fake, batch);
            }
            Script::TypeOnce => {
                *guard = Script::Delegate;
                drop(guard);
                let _ = self.fake.insert_utf16(0, "TYPED ");
                Err(scode_proto::ScodeError::new(
                    scode_proto::ErrorCode::Conflict,
                    "scripted stale base rejection",
                ))
            }
        }
    }
}

fn conflict_of(app: &App, doc: scode_app::DocHandle) -> Option<ConflictView> {
    app.document(doc).ok().map(|i| i.conflict)
}

fn plain_pair(doc_id: u32, text: &str) -> (ShadowFakeDocument, Arc<dyn scode_proto::DocumentSource>, scode_app::SharedSink) {
    let fake = ShadowFakeDocument::new(scode_proto::DocId::new(doc_id), text);
    let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
    let sink: scode_app::SharedSink = Arc::new(Mutex::new(fake.clone()));
    (fake, source, sink)
}

fn scripted_pair(doc_id: u32, text: &str, script: Script) -> (ShadowFakeDocument, Arc<dyn scode_proto::DocumentSource>, scode_app::SharedSink) {
    let fake = ShadowFakeDocument::new(scode_proto::DocId::new(doc_id), text);
    let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
    let sink: scode_app::SharedSink = Arc::new(Mutex::new(ScriptedSink {
        fake: fake.clone(),
        script: Arc::new(Mutex::new(script)),
    }));
    (fake, source, sink)
}

pub fn run_all(failures: &mut Vec<String>) {
    {
        let fx = fixture("w48-shared-resync-typing");
        let path = write_text(&fx.root, "a.txt", "disk\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = scripted_pair(230, "one\n", Script::TypeOnce);
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open scripted typing");
        let reopened = app.reopen_with_encoding(p, doc, Encoding::Guessed).map_err(|e| e.code);
        let text = fake.text();
        let dirty = app.document(doc).map(|i| i.dirty);
        let app_text = app.document_text(doc).unwrap_or_default();
        check(failures, "attack-shared-resync-retry-preserves-concurrent-typing", text.contains("TYPED"), format!("reopened={reopened:?} fake={text:?} dirty={dirty:?} app_text={app_text:?}"));
    }
    {
        let fx = fixture("w48-shared-watch-reject");
        let path = write_text(&fx.root, "a.txt", "one\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = scripted_pair(231, "one\n", Script::RejectAll);
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open scripted reject");
        std::fs::write(&path, "two\n").unwrap();
        for _ in 0..150 {
            let _ = app.poll_events(Duration::from_millis(20));
        }
        let conflict = conflict_of(&app, doc);
        let text = app.document_text(doc).unwrap_or_default();
        check(failures, "attack-shared-watcher-sink-rejection-surfaces-conflict", conflict == Some(ConflictView::ChangedOnDisk) || text == "two\n", format!("conflict={conflict:?} text={text:?} fake={:?}", fake.text()));
    }
    {
        let fx = fixture("w48-shared-replace");
        let path = write_text(&fx.root, "a.txt", "one one\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = plain_pair(232, "one one\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared replace");
        let replaced = app.replace_in_document(doc, &scode_app::FindQuery::literal("one"), "1", scode_app::ReplaceScope::All);
        check(failures, "attack-shared-replace-in-document-applies-via-sink", replaced.as_ref().map(|v| v.is_empty()) == Ok(true) && fake.text() == "1 1\n" && app.document_text(doc).unwrap_or_default() == "1 1\n", format!("replaced={replaced:?} fake={:?} text={:?}", fake.text(), app.document_text(doc).unwrap_or_default()));
    }
    {
        let fx = fixture("w48-shared-watch-crlf");
        let path = write_bytes(&fx.root, "a.txt", b"one\r\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let (fake, source, sink) = plain_pair(233, "one\r\n");
        let doc = app.open_document_shared(p, &path, &scode_app::OpenOpts::default(), source, sink).expect("open shared watch crlf");
        std::fs::write(&path, b"two\r\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let _ = app.poll_events(Duration::from_millis(20));
            let t = fake.text();
            if t == "two\r\n" || t == "two\n" {
                break;
            }
        }
        check(failures, "attack-shared-watcher-resync-keeps-editor-crlf-text", fake.text() == "two\r\n", format!("fake={:?} text={:?}", fake.text(), app.document_text(doc).unwrap_or_default()));
    }
    {
        let fx = fixture("w48-list-exclude-conflict");
        write_text(&fx.root, ".gitignore", "!deep.txt\n");
        write_text(&fx.root, ".git/info/exclude", "deep.txt\n");
        write_text(&fx.root, "sub/deep.txt", "d\n");
        write_text(&fx.root, "sub/keep.txt", "k\n");
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let got = app.list_dir(p, &fx.root.join("sub"), &ListOpts { show_hidden: false, use_ignore_rules: true }).expect("list").iter().map(|e| e.name.clone()).collect::<Vec<String>>();
        check(failures, "attack-list-dir-gitignore-negation-beats-info-exclude", got.contains(&"deep.txt".to_string()), format!("names={got:?}"));
    }
}