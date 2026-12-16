//! Headless end-to-end tests for `scode-app` (W13 brief tests
//! 1-7). The mock LSP is this test binary spawned via
//! `current_exe` (see `mock_server_entry`); fixtures live under
//! `$TMPDIR` (`$HOME/cache/tmp`, never `/tmp`).

use scode_app::{
    App, AppConfig, AppEvent, ApplyCodeAction, CompletedResult, ConflictResolution, DirtyPolicy,
    DocHandle, EditOrigin, FindCase, FindQuery, ProjectHandle, ReplaceScope, TrustDecision,
};
use scode_lsp::mock_server::{mock_args, mock_exe, read_record, wait_for_record};
use scode_lsp::router::{Recipe, Recipes};
use scode_proto::{ErrorCode, LineCol, LineColRange, TextEdit};
use scode_search::{CancelToken, TextQuery};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[test]
fn mock_server_entry() {
    scode_lsp::mock_server::maybe_run_mock_server();
}

fn tmp_base() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("cache/tmp")))
        .unwrap_or_else(|| PathBuf::from("target/w13-app-tests"));
    std::fs::create_dir_all(&base).expect("create tmp base");
    base
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    storage: PathBuf,
    record: PathBuf,
}

fn write_file(root: &Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(&path, content).expect("write fixture file");
    path
}

fn mock_recipes(record: &Path, script: &str) -> Recipes {
    let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), script.into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into_boxed_str(),
    );
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    recipes
}

fn make_app(storage: &Path, record: &Path, script: &str) -> App {
    let config = AppConfig::with_storage_root(storage.to_path_buf())
        .with_recipes(mock_recipes(record, script));
    App::new(config).expect("App::new")
}

fn make_fixture(label: &str, files: &[(&str, &str)], script: &str) -> (App, Fixture) {
    let dir = tempfile::Builder::new()
        .prefix(label)
        .tempdir_in(tmp_base())
        .expect("tempdir under TMPDIR");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("create project root");
    std::fs::create_dir_all(&storage).expect("create storage root");
    for (rel, content) in files {
        write_file(&root, rel, content);
    }
    let record = dir.path().join("mock-record.txt");
    let app = make_app(&storage, &record, script);
    (
        app,
        Fixture {
            _dir: dir,
            root,
            storage,
            record,
        },
    )
}

fn collect_until<F: Fn(&AppEvent) -> bool>(
    app: &App,
    timeout: Duration,
    what: &str,
    pred: F,
) -> Vec<AppEvent> {
    let deadline = Instant::now() + timeout;
    let mut all: Vec<AppEvent> = Vec::new();
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        if batch.iter().any(&pred) {
            all.extend(batch);
            return all;
        }
        all.extend(batch);
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}; events so far: {all:?}"
        );
    }
}

fn wait_completed(app: &App, req: scode_proto::RequestId, timeout: Duration) -> CompletedResult {
    let deadline = Instant::now() + timeout;
    let mut seen: Vec<AppEvent> = Vec::new();
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        for ev in &batch {
            if let AppEvent::StaleDropped { request, .. } = ev
                && *request == req
            {
                panic!("request {req} was stale-dropped; events: {batch:?}");
            }
            if let AppEvent::Completed(c) = ev
                && c.request == req
            {
                return c.result.clone();
            }
        }
        seen.extend(batch);
        assert!(
            Instant::now() < deadline,
            "timed out waiting for Completed {req}; events: {seen:?}"
        );
    }
}

fn wait_diagnostics(app: &App, doc: DocHandle, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let _ = app.poll_events(Duration::from_millis(50));
        if !app.diagnostics(doc).is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "no diagnostics for {doc:?}");
    }
}

fn wait_index_ready(app: &App, timeout: Duration) {
    collect_until(app, timeout, "IndexReady complete", |ev| {
        matches!(ev, AppEvent::IndexReady { complete: true, .. })
    });
}

fn utf16_len(s: &str) -> u32 {
    u32::try_from(s.encode_utf16().count()).unwrap_or(u32::MAX)
}

/// Brief test 1: the D1 headless script, in order.
#[test]
fn d1_headless_script() {
    let (app, fx) = make_fixture(
        "w13-d1-",
        &[
            ("src/lib.rs", "x fn helper() {}\nfn main() { helper(); }\n"),
            ("src/main.rs", "x fn main() { helper(); }\nfn other() {}\n"),
            ("data.json", "{\"a\": 1}\n"),
        ],
        "rename_multi",
    );
    let main_path = fx.root.join("src/main.rs");
    let lib_path = fx.root.join("src/lib.rs");

    // open project
    let project: ProjectHandle = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open project");
    wait_index_ready(&app, Duration::from_secs(10));

    // quick_open("lib") finds the file
    let hits = app.quick_open(project, "lib", 10).expect("quick_open");
    assert!(
        hits.iter().any(|h| h.path == lib_path),
        "quick_open lib misses {lib_path:?}: {hits:?}"
    );

    // open document
    let doc = app
        .open_document(project, &main_path)
        .expect("open main.rs");
    wait_diagnostics(&app, doc, Duration::from_secs(10));

    // document_edited typing
    let before = app.document_text(doc).expect("text");
    let typed = format!("{before}// typed\n");
    let delta = app
        .document_edited(doc, &typed)
        .expect("document_edited")
        .expect("typing delta");
    assert!(delta.to.as_u64() > delta.from.as_u64());

    // diagnostics arrive (mock publishes on didChange): the mock
    // republishes identical content; since W14 that arrives as a
    // DiagnosticsUpdated with changed=false (see the dedicated
    // regression test), so prove the round-trip via the mock
    // record + snapshot here.
    assert!(
        wait_for_record(&fx.record, "method=didChange", Duration::from_secs(10)),
        "mock never saw didChange: {}",
        read_record(&fx.record)
    );
    let _ = app.poll_events(Duration::from_millis(200));
    assert!(!app.diagnostics(doc).is_empty());

    // find_in_document
    let found = app
        .find_in_document(doc, &FindQuery::literal("fn main"))
        .expect("find");
    assert!(!found.is_empty(), "find fn main empty");

    // replace_in_document all
    let edits = app
        .replace_in_document(
            doc,
            &FindQuery::literal("helper"),
            "renamed_helper",
            ReplaceScope::All,
        )
        .expect("replace all");
    assert!(!edits.is_empty());
    let after_replace = app.document_text(doc).expect("text after replace");
    assert!(after_replace.contains("renamed_helper"), "{after_replace}");
    // Editor echo reconciles with no second delta.
    assert!(
        app.document_edited(doc, &after_replace)
            .expect("echo")
            .is_none()
    );

    // save_document
    let report = app.save_document(doc).expect("save");
    assert_eq!(report.path, main_path);
    let on_disk = std::fs::read_to_string(&main_path).expect("read saved");
    assert_eq!(on_disk, after_replace);
    let saved_text = on_disk.clone();

    // close -> reopen: bytes + encoding/EOL preserved
    app.close_document(project, doc, DirtyPolicy::Discard)
        .expect("close doc");
    let doc2 = app.open_document(project, &main_path).expect("reopen");
    assert_eq!(app.document_text(doc2).expect("text2"), saved_text);
    let info = app.document(doc2).expect("info2");
    assert_eq!(info.encoding, scode_workspace::Encoding::Utf8);
    assert_eq!(info.eol, scode_workspace::Eol::Lf);
    assert!(!info.dirty);

    // rename_symbol: mock touches open main.rs + closed lib.rs
    let pending = app
        .rename_symbol(doc2, LineCol::new(0, 0), "renamed")
        .expect("rename_symbol issue");
    let result = wait_completed(&app, pending.id(), Duration::from_secs(15));
    let rename_report = match result {
        CompletedResult::Rename(rep) => rep,
        other => panic!("expected Rename completed, got {other:?}"),
    };
    assert!(
        rename_report.files_edited.contains(&lib_path),
        "closed lib.rs not edited: {rename_report:?}"
    );
    assert!(
        rename_report
            .open_edits
            .iter()
            .any(|(h, e)| *h == doc2 && !e.is_empty()),
        "open doc edits missing: {rename_report:?}"
    );
    let renamed_open = app.document_text(doc2).expect("renamed open text");
    assert!(
        renamed_open.starts_with("renamed fn main"),
        "{renamed_open}"
    );
    let renamed_closed = std::fs::read_to_string(&lib_path).expect("read lib");
    assert!(
        renamed_closed.starts_with("renamed fn helper"),
        "{renamed_closed}"
    );
    // open doc echo reconciles (no rev bump, no delta)
    let rev_before = app.document(doc2).expect("info").revision;
    assert!(
        app.document_edited(doc2, &renamed_open)
            .expect("echo2")
            .is_none()
    );
    assert_eq!(app.document(doc2).expect("info").revision, rev_before);

    // search_workspace("fn main") finds both
    let q = TextQuery {
        pattern: "fn main".to_string(),
        ..TextQuery::default()
    };
    let outcome = app
        .search_workspace(project, &q, CancelToken::new())
        .expect("search_workspace");
    let paths: Vec<PathBuf> = outcome.matches.iter().map(|m| m.path.clone()).collect();
    assert!(
        paths.contains(&main_path),
        "main not in search paths {paths:?}"
    );
    assert!(
        paths.contains(&lib_path),
        "lib not in search paths {paths:?}"
    );

    // delete_file -> LSP got didClose/didDeleteFiles
    app.delete_file(project, &main_path, DirtyPolicy::Discard)
        .expect("delete_file");
    assert!(!main_path.exists());
    assert!(
        wait_for_record(&fx.record, "method=didClose", Duration::from_secs(5)),
        "mock never saw didClose: {}",
        read_record(&fx.record)
    );
    assert!(
        wait_for_record(&fx.record, "method=didDeleteFiles", Duration::from_secs(5)),
        "mock never saw didDeleteFiles: {}",
        read_record(&fx.record)
    );

    // close_project -> reopen: session restored with same open tabs.
    let lib_doc = app.open_document(project, &lib_path).expect("open lib tab");
    let _ = lib_doc;
    let close = app
        .close_project(project, DirtyPolicy::SaveAll)
        .expect("close_project");
    assert!(close.closed, "{close:?}");
    let project2 = app
        .open_project(&fx.root, TrustDecision::UseStored)
        .expect("reopen project");
    let events = collect_until(&app, Duration::from_secs(10), "SessionRestored", |ev| {
        matches!(ev, AppEvent::SessionRestored { .. })
    });
    let restored_tabs = events.iter().find_map(|ev| match ev {
        AppEvent::SessionRestored { tabs, .. } => Some(tabs.clone()),
        _ => None,
    });
    let tabs = restored_tabs.expect("session restored event");
    assert!(tabs.contains(&lib_path), "restored tabs {tabs:?} miss lib");
    let docs = app.documents(project2);
    assert!(
        docs.iter().any(|d| d.path == lib_path),
        "restored documents miss lib: {docs:?}"
    );
    let _ = app.close_project(project2, DirtyPolicy::Discard);
}
fn find_in_tree(dir: &Path, file_name: &str) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().is_some_and(|n| n == file_name) {
                return Some(p);
            }
        }
    }
    None
}

/// Brief test 2: project lifecycle (trust, delete, dirty policies).
#[test]
fn project_lifecycle_trust_delete_and_dirty_policies() {
    // Untrusted: zero LSP spawns, capabilities all false.
    let (app, fx) = make_fixture("w13-life-", &[("src/main.rs", "fn main() {}\n")], "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open untrusted");
    let caps = app.capabilities(&fx.root);
    assert!(!caps.lsp && !caps.extensions && !caps.tasks && !caps.autosave_outside_workspace);
    let doc = app
        .open_document(p, &fx.root.join("src/main.rs"))
        .expect("open doc");
    let _ = app.poll_events(Duration::from_millis(400));
    let record = read_record(&fx.record);
    assert!(
        !record.contains("method=initialize"),
        "untrusted project spawned the mock: {record}"
    );
    let err = app.completion(doc, LineCol::new(0, 0)).unwrap_err();
    assert_eq!(err.code, ErrorCode::Permission);
    app.close_project(p, DirtyPolicy::Discard)
        .expect("close untrusted");

    // delete_project moves the folder to trash (confirm required).
    let (app2, fx2) = make_fixture(
        "w13-delproj-",
        &[("keep.txt", "precious\n"), ("src/lib.rs", "fn f() {}\n")],
        "default",
    );
    let p2 = app2
        .open_project(&fx2.root, TrustDecision::Trusted)
        .expect("open2");
    assert_eq!(
        app2.delete_project(p2, false).unwrap_err().code,
        ErrorCode::Permission
    );
    app2.delete_project(p2, true).expect("delete project");
    assert!(!fx2.root.exists(), "project folder still at original path");
    let trashed = find_in_tree(&fx2.storage.join("trash"), "keep.txt").expect("keep.txt in trash");
    assert_eq!(
        std::fs::read_to_string(&trashed).expect("read trash"),
        "precious\n"
    );

    // close_project dirty policies: Prompt blocks, SaveAll saves, Discard drops.
    let (app3, fx3) = make_fixture("w13-dirty-", &[("main.rs", "fn main() {}\n")], "default");
    let main_path = fx3.root.join("main.rs");
    let p3 = app3
        .open_project(&fx3.root, TrustDecision::Trusted)
        .expect("open3");
    let doc3 = app3.open_document(p3, &main_path).expect("open doc3");
    let edited = format!("{}// dirty1\n", app3.document_text(doc3).expect("t3"));
    app3.document_edited(doc3, &edited).expect("edit1");
    let blocked = app3
        .close_project(p3, DirtyPolicy::Prompt)
        .expect("close prompt");
    assert!(!blocked.closed);
    assert_eq!(blocked.dirty_blocked, vec![main_path.clone()]);
    assert!(
        app3.document(doc3).is_ok(),
        "Prompt close must keep the doc"
    );
    let saved = app3
        .close_project(p3, DirtyPolicy::SaveAll)
        .expect("close saveall");
    assert!(saved.closed);
    assert!(
        std::fs::read_to_string(&main_path)
            .expect("disk3")
            .contains("// dirty1")
    );
    // Reopen, edit again, Discard leaves disk untouched.
    let p3b = app3
        .open_project(&fx3.root, TrustDecision::UseStored)
        .expect("reopen3");
    let doc3b = app3.open_document(p3b, &main_path).expect("open doc3b");
    let edited2 = format!("{}// dirty2\n", app3.document_text(doc3b).expect("t3b"));
    app3.document_edited(doc3b, &edited2).expect("edit2");
    let dropped = app3
        .close_project(p3b, DirtyPolicy::Discard)
        .expect("close discard");
    assert!(dropped.closed);
    let disk3 = std::fs::read_to_string(&main_path).expect("disk3b");
    assert!(
        disk3.contains("// dirty1") && !disk3.contains("// dirty2"),
        "{disk3}"
    );
}

/// Brief test 3: file operations.
#[test]
fn files_new_create_rename_delete_policies() {
    let (app, fx) = make_fixture(
        "w13-files-",
        &[("src/main.rs", "fn main() {}\n")],
        "default",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    wait_index_ready(&app, Duration::from_secs(10));
    let main_path = fx.root.join("src/main.rs");
    // new_file exclusive
    let err = app.new_file(p, &main_path, "x").unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    let new_path = fx.root.join("src/new.rs");
    let doc = app
        .new_file(p, &new_path, "fn fresh() {}\n")
        .expect("new_file");
    assert_eq!(
        std::fs::read_to_string(&new_path).expect("disk new"),
        "fn fresh() {}\n"
    );
    assert_eq!(app.document_text(doc).expect("text new"), "fn fresh() {}\n");
    // create_folder
    let deep = fx.root.join("src/deep/nested");
    app.create_folder(p, &deep).expect("create_folder");
    assert!(deep.is_dir());
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    // rename_file updates open doc + LSP (didRenameFiles)
    let target = fx.root.join("src/renamed.rs");
    let rep = app.rename_file(p, &new_path, &target).expect("rename_file");
    assert_eq!(rep.from.as_deref(), Some(new_path.as_path()));
    assert_eq!(rep.to.as_deref(), Some(target.as_path()));
    assert!(
        rep.did_rename_notified,
        "didRenameFiles not delivered: {rep:?}"
    );
    assert!(!new_path.exists() && target.exists());
    assert_eq!(app.document(doc).expect("info").path, target);
    assert!(
        wait_for_record(&fx.record, "method=didRenameFiles", Duration::from_secs(5)),
        "mock never saw didRenameFiles: {}",
        read_record(&fx.record)
    );
    // Edits after rename still reach the server at the new URI.
    let edited = format!("{}// after rename\n", app.document_text(doc).expect("t"));
    app.document_edited(doc, &edited)
        .expect("edit after rename");
    assert!(
        wait_for_record(&fx.record, "method=didChange", Duration::from_secs(10)),
        "no didChange after rename: {}",
        read_record(&fx.record)
    );
    // delete_file dirty under Prompt refuses, Discard deletes.
    let edited2 = format!("{}// dirty\n", app.document_text(doc).expect("t2"));
    app.document_edited(doc, &edited2).expect("edit dirty");
    assert_eq!(
        app.delete_file(p, &target, DirtyPolicy::Prompt)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert!(target.exists() && app.document(doc).is_ok());
    app.delete_file(p, &target, DirtyPolicy::Discard)
        .expect("delete discard");
    assert!(!target.exists());
    assert_eq!(app.document(doc).unwrap_err().code, ErrorCode::NotFound);
    // delete_file dirty under SaveAll saves then trashes.
    let bpath = fx.root.join("src/b.rs");
    let bdoc = app.new_file(p, &bpath, "fn b() {}\n").expect("new b");
    let bedited = format!("{}// b dirty\n", app.document_text(bdoc).expect("tb"));
    app.document_edited(bdoc, &bedited).expect("edit b");
    app.delete_file(p, &bpath, DirtyPolicy::SaveAll)
        .expect("delete saveall");
    assert!(!bpath.exists());
    assert!(app.document(bdoc).is_err());
}

/// Brief test 4: conflicts via the real watcher + faulty save.
#[test]
fn conflicts_real_watcher_and_faulty_save() {
    let (app, fx) = make_fixture(
        "w13-conflict-",
        &[("clean.rs", "clean v1\n"), ("dirty.rs", "dirty v1\n")],
        "default",
    );
    let clean_path = fx.root.join("clean.rs");
    let dirty_path = fx.root.join("dirty.rs");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    wait_index_ready(&app, Duration::from_secs(10));
    let clean_doc = app.open_document(p, &clean_path).expect("open clean");
    let dirty_doc = app.open_document(p, &dirty_path).expect("open dirty");
    let _ = app.poll_events(Duration::from_millis(300));

    // External modify of a clean doc -> silent reload.
    std::fs::write(&clean_path, "clean v2\n").expect("external write clean");
    collect_until(
        &app,
        Duration::from_secs(15),
        "DocumentReloaded clean",
        |ev| matches!(ev, AppEvent::DocumentReloaded { doc, .. } if *doc == clean_doc),
    );
    assert_eq!(
        app.document_text(clean_doc).expect("clean text"),
        "clean v2\n"
    );

    // Dirty doc + external modify -> Conflict ChangedOnDisk.
    let mine = format!(
        "{}// mine\n",
        app.document_text(dirty_doc).expect("dirty text")
    );
    app.document_edited(dirty_doc, &mine).expect("make dirty");
    let _ = app.poll_events(Duration::from_millis(300));
    std::fs::write(&dirty_path, "external v2\n").expect("external write dirty");
    collect_until(
        &app,
        Duration::from_secs(15),
        "Conflict ChangedOnDisk",
        |ev| matches!(ev, AppEvent::Conflict { doc, view: scode_workspace::ConflictView::ChangedOnDisk } if *doc == dirty_doc),
    );
    assert_eq!(
        app.document(dirty_doc).expect("info").conflict,
        scode_workspace::ConflictView::ChangedOnDisk
    );
    assert_eq!(app.document_text(dirty_doc).expect("mine kept"), mine);
    assert_eq!(
        app.save_document(dirty_doc).unwrap_err().code,
        ErrorCode::Conflict
    );
    app.resolve_conflict(dirty_doc, ConflictResolution::KeepMine)
        .expect("keep mine");
    let rep = app.save_document(dirty_doc).expect("save after keepmine");
    assert!(rep.overwrote_external && rep.consented, "{rep:?}");
    assert_eq!(
        std::fs::read_to_string(&dirty_path).expect("disk dirty"),
        mine
    );

    // External delete -> DeletedOnDisk; KeepMine + save recreates.
    let mine2 = format!("{}// mine2\n", mine.clone());
    app.document_edited(dirty_doc, &mine2).expect("edit mine2");
    let _ = app.poll_events(Duration::from_millis(300));
    std::fs::remove_file(&dirty_path).expect("external delete");
    collect_until(
        &app,
        Duration::from_secs(15),
        "Conflict DeletedOnDisk",
        |ev| matches!(ev, AppEvent::Conflict { doc, view: scode_workspace::ConflictView::DeletedOnDisk } if *doc == dirty_doc),
    );
    assert_eq!(
        app.document(dirty_doc).expect("info2").conflict,
        scode_workspace::ConflictView::DeletedOnDisk
    );
    app.resolve_conflict(dirty_doc, ConflictResolution::KeepMine)
        .expect("keep mine2");
    app.save_document(dirty_doc).expect("save recreates");
    assert_eq!(
        std::fs::read_to_string(&dirty_path).expect("recreated"),
        mine2
    );
}

#[test]
fn faulty_save_preserves_original_and_takes_backup() {
    use scode_workspace::{FaultAction, FaultInjectingFs, FaultStep, LocalFs};
    use std::sync::Arc;
    let dir = tempfile::Builder::new()
        .prefix("w13-fault-")
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    let file_path = write_file(&root, "main.rs", "original\n");
    let record = dir.path().join("mock-record.txt");
    let local = LocalFs::with_trash_root(storage.join("trash"));
    let fault = Arc::new(FaultInjectingFs::disarmed(local));
    let config = AppConfig::with_storage_root(storage.clone())
        .with_recipes(mock_recipes(&record, "default"))
        .with_fs(fault.clone());
    let app = App::new(config).expect("app with fault fs");
    let p = app
        .open_project(&root, TrustDecision::Trusted)
        .expect("open");
    let doc = app.open_document(p, &file_path).expect("open doc");
    let edited = format!("{}// new content\n", app.document_text(doc).expect("t"));
    app.document_edited(doc, &edited).expect("edit");
    fault.arm(Some(FaultStep::BeforeRename), FaultAction::Fail);
    let err = app.save_document(doc).unwrap_err();
    assert_eq!(err.code, ErrorCode::Io, "{err:?}");
    assert_eq!(
        std::fs::read_to_string(&file_path).expect("original intact"),
        "original\n"
    );
    let backups_dir = storage.join("backups");
    let bak_count = std::fs::read_dir(&backups_dir)
        .expect("backups dir")
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".bak"))
        .count();
    assert!(bak_count >= 1, "no backup taken before the failed save");
    fault.arm(None, FaultAction::Fail);
    app.save_document(doc).expect("save after disarm");
    assert_eq!(std::fs::read_to_string(&file_path).expect("saved"), edited);
}

/// Brief test 5 (part A): cursor capabilities against the mock.
#[test]
fn cursor_capabilities_round_trip_mock() {
    let cjk =
        "// \u{4e2d}\u{6587}\u{65e5}\u{672c}\u{8bed} test\nfn main() {\n    let value = 1;\n}\n";
    let (app, fx) = make_fixture(
        "w13-cursor-",
        &[("cjk.rs", cjk), ("notes.txt", "hello\n")],
        "default",
    );
    let cjk_path = fx.root.join("cjk.rs");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    wait_index_ready(&app, Duration::from_secs(10));
    let doc = app.open_document(p, &cjk_path).expect("open cjk");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let text = app.document_text(doc).expect("cjk text");
    // highlight / folds / bracket
    let batch = app
        .highlight(
            doc,
            scode_proto::ByteRange {
                start: 0,
                end: u32::try_from(text.len()).expect("len"),
            },
            Duration::from_millis(100),
        )
        .expect("highlight");
    assert!(!batch.tokens.is_empty(), "empty highlight batch");
    let folds = app.folds(doc).expect("folds");
    assert!(!folds.is_empty(), "no folds");
    let brace_at = u32::try_from(text.find('{').expect("brace")).expect("brace off");
    let pair = app.bracket_at(doc, brace_at).expect("bracket_at");
    assert!(pair.is_some(), "no bracket pair at {{");
    // completion / hover / definition / references
    let pend = app
        .completion(doc, LineCol::new(1, 10))
        .expect("completion issue");
    match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::Completion { items, .. } => {
            assert!(
                items.iter().any(|i| i.label.as_ref() == "mock_item"),
                "{items:?}"
            )
        }
        other => panic!("expected Completion, got {other:?}"),
    }
    let pend = app.hover(doc, LineCol::new(1, 3)).expect("hover issue");
    match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::Hover(Some(h)) => assert_eq!(h.text.as_ref(), "mock hover"),
        other => panic!("expected Hover, got {other:?}"),
    }
    let pend = app
        .definition(doc, LineCol::new(1, 3))
        .expect("definition issue");
    match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::Definition(locs) => assert!(!locs.is_empty(), "empty definition"),
        other => panic!("expected Definition, got {other:?}"),
    }
    let pend = app
        .references(doc, LineCol::new(1, 3))
        .expect("references issue");
    match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::References(locs) => assert!(!locs.is_empty(), "empty references"),
        other => panic!("expected References, got {other:?}"),
    }
    // format applies mock edits to the mirror
    let pend = app.format_document(doc).expect("format issue");
    match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::Format(edits) => assert!(!edits.is_empty(), "empty format edits"),
        other => panic!("expected Format, got {other:?}"),
    }
    assert!(
        app.document_text(doc)
            .expect("formatted")
            .starts_with("formatted\n")
    );
    // code actions round-trip (apply is a documented no-edit limitation)
    let range = LineColRange {
        start: LineCol::new(1, 0),
        end: LineCol::new(1, 5),
    };
    let pend = app.code_actions(doc, range).expect("code_actions issue");
    match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::CodeActions(actions) => {
            assert!(
                actions.iter().any(|a| a.title.as_ref() == "quick fix"),
                "{actions:?}"
            )
        }
        other => panic!("expected CodeActions, got {other:?}"),
    }
    // Title-only mock action: no edit/command payload, empty edits.
    match app.apply_code_action(doc, 0).expect("apply action") {
        ApplyCodeAction::Edits(edits) => {
            assert!(edits.is_empty(), "title-only action edits {edits:?}")
        }
        other => panic!("expected Edits, got {other:?}"),
    }
    assert_eq!(
        app.apply_code_action(doc, 99).unwrap_err().code,
        ErrorCode::Parse
    );
    // UTF-16 position on CJK (now line 1 after the format insert):
    // col 4 (UTF-16) -> byte col 6 on the wire.
    let pend = app
        .completion(doc, LineCol::new(1, 4))
        .expect("cjk completion");
    let _ = wait_completed(&app, pend.id(), Duration::from_secs(15));
    assert!(
        wait_for_record(&fx.record, "position=1:6", Duration::from_secs(5)),
        "CJK UTF-16->byte conversion missing: {}",
        read_record(&fx.record)
    );
    // structural search + palette
    let mut registry = scode_syntax::Registry::new();
    scode_languages::register_all(&mut registry).expect("register packs");
    let rust_id = registry.by_path(Path::new("x.rs")).expect("rust id");
    let sq = scode_search::StructuralQuery::new(rust_id, "fn main() { $$$B }");
    let sout = app
        .structural_search(p, &sq, CancelToken::new())
        .expect("structural");
    assert!(
        sout.matches.iter().any(|m| m.path == cjk_path),
        "structural misses cjk.rs: {:?}",
        sout.matches
    );
    let hits = app.palette(
        &["Format Document", "find file", "toggle terminal"],
        "fd",
        10,
    );
    assert!(hits.iter().any(|(i, _)| *i == 0), "palette hits {hits:?}");
    // unknown language -> plain text
    let notes = app
        .open_document(p, &fx.root.join("notes.txt"))
        .expect("open notes");
    let batch = app
        .highlight(
            notes,
            scode_proto::ByteRange { start: 0, end: 3 },
            Duration::from_millis(10),
        )
        .expect("plain highlight");
    assert!(batch.tokens.is_empty() && batch.complete);
    assert!(app.folds(notes).expect("plain folds").is_empty());
    assert!(app.bracket_at(notes, 0).expect("plain bracket").is_none());
    assert_eq!(
        app.completion(notes, LineCol::new(0, 0)).unwrap_err().code,
        ErrorCode::Unsupported
    );
}

/// Brief test 5 (part B): stale drop + cancel with a slow mock.
#[test]
fn stale_completion_dropped_and_cancel_works() {
    let (app, fx) = make_fixture(
        "w13-stale-",
        &[("main.rs", "fn main() {}\n")],
        "delay_completion",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    // Stale: edit after issuing (mock delays 500ms).
    let pend = app
        .completion(doc, LineCol::new(0, 3))
        .expect("issue stale");
    let edited = format!("{}// edit\n", app.document_text(doc).expect("t"));
    app.document_edited(doc, &edited)
        .expect("edit during flight");
    collect_until(
        &app,
        Duration::from_secs(15),
        "StaleDropped stale",
        |ev| matches!(ev, AppEvent::StaleDropped { request, .. } if *request == pend.id()),
    );
    let direct = pend.wait(Duration::from_secs(5)).expect("direct result");
    assert_eq!(direct.unwrap_err().code, ErrorCode::Cancelled);
    // Cancel: issue then cancel before the delayed reply.
    let pend2 = app
        .completion(doc, LineCol::new(0, 3))
        .expect("issue cancel");
    assert!(app.cancel(pend2.id()), "cancel returned false");
    collect_until(
        &app,
        Duration::from_secs(15),
        "StaleDropped cancel",
        |ev| matches!(ev, AppEvent::StaleDropped { request, .. } if *request == pend2.id()),
    );
    let direct2 = pend2.wait(Duration::from_secs(5)).expect("direct2 result");
    assert_eq!(direct2.unwrap_err().code, ErrorCode::Cancelled);
    let _ = fx;
}

/// Brief tests 6+7 helpers live in the next functions.
#[test]
fn find_replace_regex_literal_case_whole_word_and_groups() {
    let line1 = "\u{4e2d}\u{6587} abc ABC abcabc \u{1f600}x";
    let content = format!("{line1}\nsecond abc\n");
    let (app, fx) = make_fixture("w13-find-", &[("find.txt", &content)], "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let path = fx.root.join("find.txt");
    let doc = app.open_document(p, &path).expect("open find doc");
    let sensitive = FindQuery {
        case: FindCase::Sensitive,
        ..FindQuery::literal("abc")
    };
    let found = app
        .find_in_document(doc, &sensitive)
        .expect("find sensitive");
    assert_eq!(found.len(), 4, "sensitive abc matches: {found:?}");
    assert_eq!(found[0].range.start, utf16_len("\u{4e2d}\u{6587} "));
    assert_eq!(found[0].range.end, utf16_len("\u{4e2d}\u{6587} abc"));
    let insensitive = FindQuery {
        case: FindCase::Insensitive,
        ..FindQuery::literal("ABC")
    };
    assert_eq!(
        app.find_in_document(doc, &insensitive)
            .expect("find ins")
            .len(),
        5
    );
    let whole = FindQuery {
        whole_word: true,
        ..sensitive.clone()
    };
    assert_eq!(
        app.find_in_document(doc, &whole).expect("find whole").len(),
        2
    );
    let emoji = app
        .find_in_document(doc, &FindQuery::literal("\u{1f600}"))
        .expect("find emoji");
    assert_eq!(emoji.len(), 1);
    let prefix = "\u{4e2d}\u{6587} abc ABC abcabc ";
    assert_eq!(emoji[0].range.start, utf16_len(prefix));
    assert_eq!(
        emoji[0].range.end,
        utf16_len(prefix) + 2,
        "emoji is a surrogate pair"
    );
    // Replace One (exact range from the first match).
    let first = found[0].range;
    let edits = app
        .replace_in_document(doc, &sensitive, "XYZ", ReplaceScope::One { range: first })
        .expect("replace one");
    assert_eq!(edits.len(), 1);
    let text = app.document_text(doc).expect("after one");
    assert!(text.starts_with("\u{4e2d}\u{6587} XYZ "), "{text}");
    // Regex $1 expansion over all remaining matches.
    let rx = FindQuery {
        case: FindCase::Sensitive,
        ..FindQuery::regex("a(b)c")
    };
    let edits = app
        .replace_in_document(doc, &rx, "$1!", ReplaceScope::All)
        .expect("replace regex");
    assert_eq!(edits.len(), 3, "{edits:?}");
    let text = app.document_text(doc).expect("after regex");
    assert!(text.contains("b!b!"), "{text}");
    assert!(text.contains("second b!"), "{text}");
    // Invalid regex -> E_PARSE.
    let bad = app
        .find_in_document(doc, &FindQuery::regex("["))
        .unwrap_err();
    assert_eq!(bad.code, ErrorCode::Parse);
    // Cap at 10 000.
    let big_path = fx.root.join("big.txt");
    let big = "a".repeat(10_005);
    let big_doc = app.new_file(p, &big_path, &big).expect("big doc");
    let capped = app
        .find_in_document(
            big_doc,
            &FindQuery {
                case: FindCase::Sensitive,
                ..FindQuery::regex(".")
            },
        )
        .expect("capped find");
    assert_eq!(capped.len(), 10_000);
}

/// Brief test 7: session restore after drop+new App; corrupt recovery.
#[test]
fn session_restore_after_new_app_and_corrupt_recovery() {
    let (app1, fx) = make_fixture(
        "w13-session-",
        &[("a.rs", "fn a() {}\n"), ("b.rs", "fn b() {}\n")],
        "default",
    );
    let a_path = fx.root.join("a.rs");
    let b_path = fx.root.join("b.rs");
    let storage = fx.storage.clone();
    let record = fx.record.clone();
    {
        let app = app1;
        let p = app
            .open_project(&fx.root, TrustDecision::Trusted)
            .expect("open1");
        app.open_document(p, &a_path).expect("open a");
        app.open_document(p, &b_path).expect("open b");
        app.close_project(p, DirtyPolicy::SaveAll).expect("close1");
    } // app dropped here (session persisted on close)
    let app2 = make_app(&storage, &record, "default");
    let p2 = app2
        .open_project(&fx.root, TrustDecision::UseStored)
        .expect("open2");
    let events = collect_until(
        &app2,
        Duration::from_secs(10),
        "SessionRestored recovered",
        |ev| {
            matches!(
                ev,
                AppEvent::SessionRestored {
                    recovered: true,
                    ..
                }
            )
        },
    );
    let tabs = events
        .iter()
        .find_map(|ev| match ev {
            AppEvent::SessionRestored { tabs, .. } => Some(tabs.clone()),
            _ => None,
        })
        .expect("restored tabs");
    assert!(tabs.contains(&a_path) && tabs.contains(&b_path), "{tabs:?}");
    let docs: Vec<PathBuf> = app2.documents(p2).iter().map(|d| d.path.clone()).collect();
    assert!(docs.contains(&a_path) && docs.contains(&b_path), "{docs:?}");
    app2.close_project(p2, DirtyPolicy::Discard)
        .expect("close2");
    // Corrupt the session file -> clean start, recovered=false.
    let sessions_dir = storage.join("sessions");
    let mut corrupted = 0usize;
    for entry in std::fs::read_dir(&sessions_dir)
        .expect("sessions dir")
        .flatten()
    {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "json") {
            std::fs::write(&path, "not json at all").expect("corrupt session");
            corrupted += 1;
        }
    }
    assert!(corrupted >= 1, "no session file to corrupt");
    let p3 = app2
        .open_project(&fx.root, TrustDecision::UseStored)
        .expect("open3 corrupt");
    collect_until(
        &app2,
        Duration::from_secs(10),
        "SessionRestored recovered=false",
        |ev| {
            matches!(
                ev,
                AppEvent::SessionRestored {
                    recovered: false,
                    ..
                }
            )
        },
    );
    assert!(app2.documents(p3).is_empty());
    app2.close_project(p3, DirtyPolicy::Discard)
        .expect("close3");
}

#[test]
fn apply_edits_programmatic_echo_and_undo_boundary() {
    let (app, fx) = make_fixture("w13-apply-", &[("doc.rs", "hello world\n")], "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("doc.rs"))
        .expect("open doc");
    let edits = vec![TextEdit::replace(0, 5, "world").expect("edit")];
    let applied = app
        .apply_edits(doc, &edits, EditOrigin::Lsp)
        .expect("apply_edits");
    assert_eq!(applied.len(), 1);
    assert_eq!(app.document_text(doc).expect("text"), "world world\n");
    let rev = app.document(doc).expect("info").revision;
    // Editor echo of the programmatic edit reconciles silently.
    assert!(
        app.document_edited(doc, &app.document_text(doc).expect("text2"))
            .expect("echo")
            .is_none()
    );
    assert_eq!(app.document(doc).expect("info2").revision, rev);
    app.undo_boundary(doc).expect("undo boundary");
    let bad = app
        .apply_edits(
            doc,
            &[TextEdit::replace(0, 9999, "x").expect("bad edit")],
            EditOrigin::Programmatic,
        )
        .unwrap_err();
    assert_eq!(bad.code, ErrorCode::Parse);
    assert_eq!(app.document_text(doc).expect("unchanged"), "world world\n");
}

#[test]
fn encoding_and_eol_preserved_on_save() {
    let (app, fx) = make_fixture("w13-enc-", &[("plain.txt", "placeholder\n")], "default");
    let path = fx.root.join("plain.txt");
    // UTF-16LE with BOM and CRLF line endings.
    let original_text = "first line\r\nsecond\r\n";
    let mut bytes: Vec<u8> = vec![0xFF, 0xFE];
    for unit in original_text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(&path, &bytes).expect("write utf16 fixture");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app.open_document(p, &path).expect("open utf16 doc");
    let info = app.document(doc).expect("info");
    assert_eq!(info.encoding, scode_workspace::Encoding::Utf16Le);
    assert_eq!(info.eol, scode_workspace::Eol::Crlf);
    assert_eq!(
        app.document_text(doc).expect("text"),
        "first line\nsecond\n"
    );
    let edited = format!("{}third\n", app.document_text(doc).expect("text2"));
    app.document_edited(doc, &edited).expect("edit");
    app.save_document(doc).expect("save utf16");
    let saved = std::fs::read(&path).expect("read saved");
    assert_eq!(&saved[0..2], &[0xFF, 0xFE], "BOM lost");
    let decoded = scode_workspace::decode(&saved);
    assert_eq!(decoded.encoding, scode_workspace::Encoding::Utf16Le);
    assert_eq!(decoded.dominant_eol, scode_workspace::Eol::Crlf);
    assert_eq!(decoded.text, "first line\nsecond\nthird\n");
    // Raw bytes contain CRLF pairs (0x0D 0x00 0x0A 0x00 in UTF-16LE).
    assert!(
        saved.windows(4).any(|w| w == [0x0D, 0x00, 0x0A, 0x00]),
        "CRLF not preserved"
    );
}

/// W14 task 1 regression (red on pre-fix code): an edit-bearing
/// code action must apply its TextEdit (pre-fix apply_code_action
/// returned an empty list for a valid edit-bearing action).
#[test]
fn w14_code_action_edit_applies_regression() {
    let (app, fx) = make_fixture(
        "w14-ca-",
        &[("main.rs", "hello world\nfn main() {}\n")],
        "code_actions",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let range = LineColRange {
        start: LineCol::new(0, 0),
        end: LineCol::new(0, 5),
    };
    let pend = app.code_actions(doc, range).expect("code_actions issue");
    let actions = match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::CodeActions(actions) => actions,
        other => panic!("expected CodeActions, got {other:?}"),
    };
    assert_eq!(actions.len(), 2, "{actions:?}");
    // Payloads are carried (W14 task 1): edit on the quick fix,
    // command (no edit) on the second action.
    assert!(actions[0].edit.is_some(), "{actions:?}");
    assert!(actions[0].command.is_none(), "{actions:?}");
    assert!(actions[1].edit.is_none(), "{actions:?}");
    assert!(actions[1].command.is_some(), "{actions:?}");
    let applied = app.apply_code_action(doc, 0).expect("apply edit action");
    let edits = match applied {
        ApplyCodeAction::Edits(edits) => edits,
        other => panic!("expected Edits, got {other:?}"),
    };
    assert!(
        !edits.is_empty(),
        "W14 regression: edit-bearing code action applied no edits (pre-fix returns empty)"
    );
    assert_eq!(edits.len(), 1);
    let text = app.document_text(doc).expect("text after fix");
    assert!(text.starts_with("FIXEDello world"), "{text}");
    // Command-only action: no text change, command handed over.
    let applied = app.apply_code_action(doc, 1).expect("apply command action");
    match applied {
        ApplyCodeAction::Command(cmd) => {
            assert_eq!(cmd.title.as_ref(), "run command");
            assert_eq!(cmd.command.as_ref(), "mock.run");
            assert_eq!(cmd.arguments.len(), 3, "{cmd:?}");
            assert_eq!(cmd.arguments[0].as_i64(), Some(1));
            assert_eq!(cmd.arguments[1].as_str(), Some("x"));
            assert_eq!(cmd.arguments[2].as_bool(), Some(true));
        }
        other => panic!("expected Command, got {other:?}"),
    }
    assert_eq!(
        app.document_text(doc).expect("text unchanged by command"),
        text
    );
    let _ = fx;
}
/// W14 task 2 regression (red on pre-fix code): a didChange
/// republish of identical diagnostics must still produce a
/// DiagnosticsUpdated arrival event (pre-fix it produced none).
#[test]
fn w14_diagnostics_identical_republish_still_arrives_regression() {
    let (app, fx) = make_fixture("w14-diag-", &[("main.rs", "fn main() {}\n")], "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    // First arrival (didOpen publish).
    let first = collect_until(
        &app,
        Duration::from_secs(10),
        "first DiagnosticsUpdated",
        |ev| matches!(ev, AppEvent::DiagnosticsUpdated { doc: d, .. } if *d == doc),
    );
    let first_diags = first.iter().find_map(|ev| match ev {
        AppEvent::DiagnosticsUpdated {
            diagnostics,
            changed,
            generation,
            ..
        } => {
            assert!(
                *changed,
                "first publish must report changed=true: {first:?}"
            );
            assert!(*generation >= 1, "first generation must be >= 1: {first:?}");
            Some((diagnostics.clone(), *generation))
        }
        _ => None,
    });
    assert!(
        first_diags.as_ref().is_some_and(|(d, _)| !d.is_empty()),
        "first DiagnosticsUpdated missing diagnostics: {first:?}"
    );
    // Typing makes the mock republish byte-identical diagnostics.
    let typed = format!("{}// typed\n", app.document_text(doc).expect("text"));
    app.document_edited(doc, &typed).expect("edit");
    let second = collect_until(
        &app,
        Duration::from_secs(5),
        "second DiagnosticsUpdated (identical republish)",
        |ev| matches!(ev, AppEvent::DiagnosticsUpdated { doc: d, .. } if *d == doc),
    );
    let second_diags = second.iter().find_map(|ev| match ev {
        AppEvent::DiagnosticsUpdated {
            diagnostics,
            changed,
            generation,
            ..
        } => {
            assert!(
                !*changed,
                "identical republish must report changed=false: {second:?}"
            );
            Some((diagnostics.clone(), *generation))
        }
        _ => None,
    });
    let (second_snapshot, second_gen) = second_diags.expect("second event fields");
    let (first_snapshot, first_gen) = first_diags.expect("first event fields");
    assert_eq!(
        second_snapshot, first_snapshot,
        "republished diagnostics should be identical to the first batch"
    );
    assert!(
        second_gen > first_gen,
        "W14 regression: generation must increase on identical republish ({first_gen} -> {second_gen})"
    );
    let _ = fx;
}
/// W14 task 3 equivalence fuzz (>= 200 random edit sequences):
/// after every edit, the app's incremental highlight tokens and
/// folds must equal a fresh Document::open oracle on the same
/// text (rust-fast-path-equivalence standard: the slow path is
/// the oracle, forced on the same fixture). Corpus covers
/// insert/delete/replace, multi-byte UTF-8 and CRLF. Pre-fix the
/// app full-reparsed (oracle-equal by construction); the
/// discriminating pre-fix evidence is the pending-edit unit test
/// in src/features.rs plus the bench before/after.
#[test]
fn w14_incremental_syntax_matches_fresh_open_200_sequences() {
    let (app, fx) = make_fixture("w14-incr-", &[("main.rs", "fn main() {}\n")], "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open untrusted (syntax only)");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    let mut oracle_registry = scode_syntax::Registry::new();
    scode_languages::register_all(&mut oracle_registry).expect("register packs");
    let rust_id = oracle_registry.by_path(Path::new("x.rs")).expect("rust id");
    let bases: [&str; 4] = [
        "fn main() {\n    let alpha = 1;\n    let beta = \"text\";\n}\nfn helper() { alpha(); }\n",
        "// \u{4e2d}\u{6587}\u{6ce8}\u{91ca}\nfn caf\u{e9}() { let s = \"\u{df}\u{1f680}\"; }\n",
        "fn a() {\r\n    let x = 1;\r\n}\r\n",
        "struct S { f: i32 }\nimpl S { fn get(&self) -> i32 { self.f } }\n",
    ];
    let snippets: [&str; 12] = [
        "x",
        "\u{e9}",
        "\u{4e2d}\u{6587}",
        "\u{1f680}",
        " ",
        "\r\n",
        "\n",
        "fn zz() {}\n",
        "}",
        "{",
        "//c\n",
        "let q = 2;",
    ];
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040881693407);
        (state >> 33) as usize
    };
    let mut sequences = 0usize;
    for seq in 0..200usize {
        let mut current = bases[seq % bases.len()].to_string();
        app.document_edited(doc, &current).expect("reset edit");
        for _step in 0..6 {
            let bounds: Vec<usize> = current
                .char_indices()
                .map(|(i, _)| i)
                .chain(std::iter::once(current.len()))
                .collect();
            let pick = |next: &mut dyn FnMut() -> usize| bounds[next() % bounds.len()];
            let op = next() % 3;
            let snippet = snippets[next() % snippets.len()];
            match op {
                0 => {
                    let at = pick(&mut next);
                    current.insert_str(at, snippet);
                }
                1 => {
                    let a = pick(&mut next);
                    let b = pick(&mut next);
                    let (lo, hi) = (a.min(b), a.max(b));
                    if lo < hi {
                        current.replace_range(lo..hi, "");
                    } else {
                        current.insert_str(lo, snippet);
                    }
                }
                _ => {
                    let a = pick(&mut next);
                    let b = pick(&mut next);
                    let (lo, hi) = (a.min(b), a.max(b));
                    current.replace_range(lo..hi, snippet);
                }
            }
            app.document_edited(doc, &current).expect("fuzz edit");
            let full = scode_proto::ByteRange {
                start: 0,
                end: u32::try_from(current.len()).expect("len"),
            };
            let batch = app
                .highlight(doc, full, Duration::from_secs(2))
                .expect("app highlight");
            assert!(
                batch.complete,
                "seq {seq}: incomplete app highlight for {current:?}"
            );
            let oracle = scode_syntax::Document::open(&oracle_registry, rust_id, &current)
                .expect("oracle open");
            let oracle_batch = oracle.highlight(full, Duration::from_secs(2));
            assert!(
                oracle_batch.complete,
                "seq {seq}: incomplete oracle highlight for {current:?}"
            );
            assert_eq!(
                batch.tokens, oracle_batch.tokens,
                "seq {seq}: incremental tokens diverge from fresh open on {current:?}"
            );
            assert_eq!(
                app.folds(doc).expect("app folds"),
                oracle.folds().expect("oracle folds"),
                "seq {seq}: incremental folds diverge from fresh open on {current:?}"
            );
        }
        sequences += 1;
    }
    assert_eq!(sequences, 200);
    let _ = fx;
}
/// W14 task 4 regression (red on pre-fix code): workspace search
/// must search the mirror text of open dirty documents, not the
/// on-disk content. After discard (revert), the in-memory-only
/// needle must no longer be found.
#[test]
fn w14_dirty_buffer_workspace_search_regression() {
    let (app, fx) = make_fixture("w14-dirty-", &[("main.rs", "fn main() {}\n")], "default");
    let path = fx.root.join("main.rs");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    wait_index_ready(&app, Duration::from_secs(10));
    let doc = app.open_document(p, &path).expect("open doc");
    let edited = format!(
        "{}// w14needleinmemory\n",
        app.document_text(doc).expect("text")
    );
    app.document_edited(doc, &edited).expect("make dirty");
    assert!(
        !std::fs::read_to_string(&path)
            .expect("disk")
            .contains("w14needleinmemory"),
        "precondition: needle must exist only in memory"
    );
    let q = TextQuery {
        pattern: "w14needleinmemory".to_string(),
        ..TextQuery::default()
    };
    let outcome = app
        .search_workspace(p, &q, CancelToken::new())
        .expect("search dirty");
    assert!(
        outcome.matches.iter().any(|m| m.path == path),
        "W14 regression: dirty-buffer needle not found by workspace search: {:?}",
        outcome.matches
    );
    assert!(
        outcome
            .matches
            .iter()
            .any(|m| m.line_text.contains("w14needleinmemory")),
        "dirty match line text wrong: {:?}",
        outcome.matches
    );
    // Discard the buffer (revert to disk): needle is gone again.
    let doc2 = app.revert_document(doc).expect("revert/discard");
    assert!(
        !app.document_text(doc2)
            .expect("reverted text")
            .contains("w14needleinmemory")
    );
    let outcome2 = app
        .search_workspace(p, &q, CancelToken::new())
        .expect("search after discard");
    assert!(
        !outcome2.matches.iter().any(|m| m.path == path),
        "needle still found after discard: {:?}",
        outcome2.matches
    );
    let _ = fx;
}
/// W14 task 5 regression (red on pre-fix code): a failing
/// `willRenameFiles` plan application was swallowed (best-effort),
/// so the rename proceeded and the server edits were silently
/// lost. Post-fix the rename fails before anything moves.
#[test]
fn w14_will_rename_bad_plan_fails_without_moving_regression() {
    let (app, fx) = make_fixture(
        "w14-wrbad-",
        &[("main.rs", "fn main() {}\n"), ("lib.rs", "fn lib() {}\n")],
        "will_rename_bad",
    );
    let main_path = fx.root.join("main.rs");
    let lib_path = fx.root.join("lib.rs");
    let moved = fx.root.join("moved.rs");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app.open_document(p, &main_path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let result = app.rename_file(p, &main_path, &moved);
    assert!(
        result.is_err(),
        "W14 regression: willRenameFiles plan failure was swallowed and the rename proceeded: {result:?}"
    );
    assert!(
        main_path.exists(),
        "source file must not move on plan failure"
    );
    assert!(
        !moved.exists(),
        "target must not be created on plan failure"
    );
    assert_eq!(
        std::fs::read_to_string(&main_path).expect("main intact"),
        "fn main() {}\n"
    );
    assert_eq!(
        std::fs::read_to_string(&lib_path).expect("lib intact"),
        "fn lib() {}\n"
    );
    assert_eq!(app.document(doc).expect("info").path, main_path);
    let _ = fx;
}

/// W14 task 5 (good plan): willRename edits apply before the move,
/// including the renamed file itself (edited content travels to
/// the new path).
#[test]
fn w14_will_rename_edit_applies_before_move() {
    let (app, fx) = make_fixture(
        "w14-wredit-",
        &[("main.rs", "fn main() {}\n"), ("lib.rs", "fn lib() {}\n")],
        "will_rename_edit",
    );
    let main_path = fx.root.join("main.rs");
    let lib_path = fx.root.join("lib.rs");
    let moved = fx.root.join("moved.rs");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app.open_document(p, &main_path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let rep = app
        .rename_file(p, &main_path, &moved)
        .expect("rename with good willRename plan");
    assert!(rep.will_rename_ops >= 1, "plan edits not counted: {rep:?}");
    assert!(
        rep.open_edits
            .iter()
            .any(|(h, e)| *h == doc && !e.is_empty()),
        "renamed file's plan edits must surface in open_edits for the Editor: {rep:?}"
    );
    assert!(!main_path.exists() && moved.exists());
    // The renamed file was open: its plan edit went to the mirror
    // (Editor-owned text, dirty until save) — the moved on-disk
    // bytes still carry the saved content until save_document.
    let moved_before_save = std::fs::read_to_string(&moved).expect("moved content");
    assert_eq!(moved_before_save, "fn main() {}\n");
    assert!(
        app.document_text(doc)
            .expect("mirror")
            .starts_with("renamed-edit\nfn main"),
        "mirror lost the renamed file's own plan edit"
    );
    assert!(
        app.document(doc).expect("info").dirty,
        "plan edit must leave the renamed doc dirty until save"
    );
    app.save_document(doc).expect("save renamed doc");
    let moved_text = std::fs::read_to_string(&moved).expect("moved content after save");
    assert!(
        moved_text.starts_with("renamed-edit\nfn main"),
        "renamed file's own plan edit lost after save: {moved_text:?}"
    );
    let sibling = std::fs::read_to_string(&lib_path).expect("sibling content");
    assert!(sibling.starts_with("sibling-edit\nfn lib"), "{sibling:?}");
    assert_eq!(app.document(doc).expect("info").path, moved);
    let _ = fx;
}

/// W14 task 5 (fallback path): without didRenameFiles support the
/// app falls back to didClose/didOpen plus a synthetic realign
/// delta. Characterizes that path end to end (W13 noted it was
/// exercised only via the supported path).
#[test]
fn w14_fallback_rename_realign_without_did_rename_support() {
    let (app, fx) = make_fixture(
        "w14-fallback-",
        &[("main.rs", "fn main() {}\n")],
        "no_did_rename",
    );
    let main_path = fx.root.join("main.rs");
    let moved = fx.root.join("moved.rs");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app.open_document(p, &main_path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let rep = app
        .rename_file(p, &main_path, &moved)
        .expect("fallback rename");
    assert!(
        !rep.did_rename_notified,
        "mock advertises no didRenameFiles: {rep:?}"
    );
    assert_eq!(app.document(doc).expect("info").path, moved);
    // The fallback didOpen (new uri) is a notification; wait
    // until the mock has actually processed a frame naming the
    // moved path (the initial didOpen names main.rs only).
    assert!(
        wait_for_record(&fx.record, "moved.rs", Duration::from_secs(10)),
        "fallback reopen at new uri never reached the mock: {}",
        read_record(&fx.record)
    );
    let record = read_record(&fx.record);
    assert!(
        record
            .lines()
            .any(|l| l.contains("method=didOpen") && l.contains("moved.rs")),
        "fallback didOpen must target the new uri: {record}"
    );
    assert!(
        !record.contains("method=didRenameFiles"),
        "didRenameFiles must not be sent without support: {record}"
    );
    // Mirror continuity: edits after the fallback rename save to
    // the new path.
    let edited = format!("{}// after fallback\n", app.document_text(doc).expect("t"));
    app.document_edited(doc, &edited)
        .expect("edit after rename");
    app.save_document(doc).expect("save after fallback rename");
    assert_eq!(
        std::fs::read_to_string(&moved).expect("moved content"),
        edited
    );
    let _ = fx;
}

// ---- W15-fix regressions (red on pre-fix code; see
// research/notes/W15-fix-app.md for the failing assertions) ----

/// H1: revoke_trust must stop an open project's LSP immediately
/// (PRD 090 section 11). Pre-fix it only updated the store, so
/// completion() still issued against the live client.
#[test]
fn w15_h1_revoke_trust_stops_open_lsp_regression() {
    let (app, fx) = make_fixture("w15-h1-", &[("main.rs", "fn main() {}\n")], "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    app.revoke_trust(&fx.root).expect("revoke");
    match app.completion(doc, LineCol::new(0, 3)) {
        Ok(_) => panic!("W15 H1 regression: completion() issued after revoke_trust"),
        Err(e) => assert_eq!(e.code, ErrorCode::Permission, "{e:?}"),
    }
    assert!(!app.capabilities(&fx.root).lsp, "capabilities must be off");
    let _ = fx;
}

/// H2: reload of a deleted file must fail AND keep the buffer.
/// Pre-fix it closed first, so the doc (and buffer) vanished.
#[test]
fn w15_h2_reload_deleted_keeps_buffer_regression() {
    let (app, fx) = make_fixture("w15-h2-", &[("a.rs", "hello\n")], "default");
    let path = fx.root.join("a.rs");
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let doc = app.open_document(p, &path).expect("open doc");
    std::fs::remove_file(&path).expect("delete on disk");
    let res = app.reload_document(doc);
    assert!(res.is_err(), "reload of deleted file must err: {res:?}");
    assert!(
        app.document(doc).is_ok(),
        "W15 H2 regression: document gone after failed reload of deleted file"
    );
    assert_eq!(app.document_text(doc).expect("text kept"), "hello\n");
    // resolve_conflict Reload on DeletedOnDisk keeps the buffer too.
    let res2 = app.resolve_conflict(doc, ConflictResolution::Reload);
    assert!(res2.is_err(), "Reload on deleted file must err: {res2:?}");
    assert!(
        app.document(doc).is_ok(),
        "W15 H2 regression: document gone after failed conflict Reload"
    );
    assert_eq!(app.document_text(doc).expect("text kept2"), "hello\n");
    let _ = fx;
}

/// H3: renaming a folder must re-path descendant open documents.
/// Pre-fix only an exact path match was re-pathed.
#[test]
fn w15_h3_folder_rename_repaths_descendants_regression() {
    let (app, fx) = make_fixture(
        "w15-h3-",
        &[("sub/a.rs", "fn a() {}\n"), ("sub/b.rs", "fn b() {}\n")],
        "default",
    );
    let sub = fx.root.join("sub");
    let sub2 = fx.root.join("sub2");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &sub.join("a.rs"))
        .expect("open descendant");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    app.rename_file(p, &sub, &sub2).expect("folder rename");
    assert_eq!(
        app.document(doc).expect("info").path,
        sub2.join("a.rs"),
        "W15 H3 regression: descendant doc kept stale path after folder rename"
    );
    assert!(sub2.join("a.rs").exists());
    let edited = format!(
        "{}// after folder rename\n",
        app.document_text(doc).expect("t")
    );
    app.document_edited(doc, &edited).expect("edit");
    app.save_document(doc).expect("save");
    assert_eq!(
        std::fs::read_to_string(sub2.join("a.rs")).expect("saved at new path"),
        edited,
        "save must write under the renamed folder, not resurrect the old tree"
    );
    assert!(!sub.exists(), "old folder must not be resurrected");
    let _ = fx;
}

/// H3 (delete side): deleting a folder closes descendant docs.
#[test]
fn w15_h3_folder_delete_closes_descendants_regression() {
    let (app, fx) = make_fixture("w15-h3d-", &[("sub/a.rs", "fn a() {}\n")], "default");
    let sub = fx.root.join("sub");
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let doc = app
        .open_document(p, &sub.join("a.rs"))
        .expect("open descendant");
    app.delete_file(p, &sub, DirtyPolicy::Discard)
        .expect("folder delete");
    assert!(
        app.document(doc).is_err(),
        "W15 H3 regression: descendant doc still open after folder delete"
    );
    assert!(!sub.exists());
    let _ = fx;
}

/// M1: PendingRequest results are repeatable (try_result then
/// wait, and again). Pre-fix the mpsc was consumed one-shot.
#[test]
fn w15_m1_pending_request_repeatable_regression() {
    let (app, fx) = make_fixture("w15-m1-", &[("main.rs", "fn main() {}\n")], "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let pend = app.completion(doc, LineCol::new(0, 3)).expect("issue");
    // First poll via try_result.
    let deadline = Instant::now() + Duration::from_secs(10);
    let first = loop {
        if let Some(r) = pend.try_result() {
            break r;
        }
        assert!(Instant::now() < deadline, "try_result never ready");
        std::thread::sleep(Duration::from_millis(10));
    };
    let first_items = first.expect("first try_result ok").items.len();
    // wait() after try_result() must return the same result.
    let waited = pend.wait(Duration::from_millis(500));
    assert!(
        waited.is_some(),
        "W15 M1 regression: wait() after try_result() returned None (one-shot consumed)"
    );
    assert_eq!(
        waited.expect("waited").expect("wait ok").items.len(),
        first_items
    );
    // And try_result() again must not yield a bogus disconnected Err.
    let again = pend.try_result();
    assert!(
        again.is_some(),
        "W15 M1 regression: second try_result() returned None"
    );
    let again = again
        .expect("again")
        .expect("second try_result must be the cached Ok, not a bogus task-dropped Err");
    assert_eq!(again.items.len(), first_items);
    let _ = fx;
}

/// M2: a rename plan whose closed-file write fails must roll
/// back the already-applied open-doc edit and surface as
/// Completed(Error), not StaleDropped. Pre-fix the open text
/// was left renamed and poll masked the error as stale.
#[test]
fn w15_m2_rename_partial_failure_rolls_back_regression() {
    let (app, fx) = make_fixture(
        "w15-m2-",
        &[
            ("ro/main.rs", "fn main() {}\n"),
            ("ro/lib.rs", "fn lib() {}\n"),
        ],
        "rename_multi",
    );
    let ro = fx.root.join("ro");
    let main_path = ro.join("main.rs");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555))
            .expect("make sibling dir read-only");
    }
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app.open_document(p, &main_path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let pend = app
        .rename_symbol(doc, LineCol::new(0, 0), "RENAMED")
        .expect("rename issue");
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut saw_completed_error = false;
    let mut saw_stale = false;
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        for ev in &batch {
            if let AppEvent::Completed(c) = ev
                && c.request == pend.id()
                && matches!(c.result, CompletedResult::Error(_))
            {
                saw_completed_error = true;
            }
            if let AppEvent::StaleDropped { request, .. } = ev
                && *request == pend.id()
            {
                saw_stale = true;
            }
        }
        if saw_completed_error || saw_stale {
            break;
        }
        assert!(Instant::now() < deadline, "rename never resolved");
    }
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755));
    }
    assert_eq!(
        app.document_text(doc)
            .expect("open text after failed rename"),
        "fn main() {}\n",
        "W15 M2 regression: open-doc edit left applied after closed-file write failed (no rollback)"
    );
    assert!(
        saw_completed_error && !saw_stale,
        "W15 M2 regression: rename apply error masked (completed_error={saw_completed_error} stale={saw_stale})"
    );
    let _ = fx;
}

/// M3: without didRenameFiles support the fallback must close
/// by the OLD uri. Pre-fix the sync mirror was repointed
/// unconditionally, so didClose carried the new uri (never
/// opened) and the old uri stayed open in the server.
#[test]
fn w15_m3_fallback_rename_closes_old_uri_regression() {
    let (app, fx) = make_fixture("w15-m3-", &[("main.rs", "fn main() {}\n")], "no_did_rename");
    let main_path = fx.root.join("main.rs");
    let moved = fx.root.join("moved.rs");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app.open_document(p, &main_path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let rep = app
        .rename_file(p, &main_path, &moved)
        .expect("fallback rename");
    assert!(!rep.did_rename_notified, "{rep:?}");
    assert!(
        wait_for_record(&fx.record, "moved.rs", Duration::from_secs(10)),
        "fallback reopen never reached mock: {}",
        read_record(&fx.record)
    );
    let record = read_record(&fx.record);
    assert!(
        record.lines().any(|l| l.contains("method=didClose")
            && l.contains("main.rs")
            && !l.contains("moved.rs")),
        "W15 M3 regression: fallback didClose must carry the OLD uri (main.rs); record:\n{record}"
    );
    let _ = fx;
}

/// L2: delete_file on a closed file still notifies
/// didDeleteFiles; new_file sends didCreateFiles.
#[test]
fn w15_l2_delete_closed_and_create_notify_regression() {
    let (app, fx) = make_fixture("w15-l2-", &[("main.rs", "fn main() {}\n")], "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10)); // server Ready now
    // new_file -> didCreateFiles
    let created = fx.root.join("created.rs");
    let _cdot = app
        .new_file(p, &created, "fn created() {}\n")
        .expect("new_file");
    assert!(
        wait_for_record(&fx.record, "didCreateFiles", Duration::from_secs(5)),
        "W15 L2 regression: new_file sent no didCreateFiles; record:\n{}",
        read_record(&fx.record)
    );
    // delete closed file -> didDeleteFiles (file was opened by
    // new_file, so close it first, then delete while closed)
    app.close_document(p, _cdot, DirtyPolicy::Discard)
        .expect("close created");
    let _ = app.poll_events(Duration::from_millis(100));
    let before = read_record(&fx.record).len();
    app.delete_file(p, &created, DirtyPolicy::Discard)
        .expect("delete closed");
    assert!(
        wait_for_record(&fx.record, "didDeleteFiles", Duration::from_secs(5)),
        "W15 L2 regression: delete of closed file sent no didDeleteFiles; record:\n{}",
        read_record(&fx.record)
    );
    let after = read_record(&fx.record);
    assert!(after.len() > before, "no new frames recorded");
    let _ = fx;
}

/// L3: save_all must not rewrite clean documents.
#[test]
fn w15_l3_save_all_dirty_only_regression() {
    let (app, fx) = make_fixture(
        "w15-l3-",
        &[("clean.rs", "clean\n"), ("dirty.rs", "dirty\n")],
        "default",
    );
    let clean_path = fx.root.join("clean.rs");
    let dirty_path = fx.root.join("dirty.rs");
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let _clean = app.open_document(p, &clean_path).expect("open clean");
    let dirty_doc = app.open_document(p, &dirty_path).expect("open dirty");
    let edited = format!("{}// edit\n", app.document_text(dirty_doc).expect("t"));
    app.document_edited(dirty_doc, &edited).expect("make dirty");
    let rep = app.save_all(p).expect("save_all");
    assert!(
        rep.saved.iter().any(|r| r.path == dirty_path),
        "dirty doc must be saved: {rep:?}"
    );
    assert!(
        !rep.saved.iter().any(|r| r.path == clean_path),
        "W15 L3 regression: save_all rewrote the clean document: {rep:?}"
    );
    let _ = fx;
}

/// L4: diagnostics() must reflect the live client store, not
/// only what poll_events has refreshed into the cache.
#[test]
fn w15_l4_diagnostics_without_poll_regression() {
    let (app, fx) = make_fixture("w15-l4-", &[("main.rs", "fn main() {}\n")], "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    // NO poll_events calls before this point.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !app.has_diagnostics(doc) {
        assert!(Instant::now() < deadline, "diagnostics never arrived");
        std::thread::sleep(Duration::from_millis(10));
    }
    let diags = app.diagnostics(doc);
    assert!(
        !diags.is_empty(),
        "W15 L4 regression: has_diagnostics=true but diagnostics() empty without poll"
    );
    let _ = fx;
}

/// L6: after KeepMine on DeletedOnDisk the banner view clears
/// (consent given). Pre-fix the view stayed DeletedOnDisk.
#[test]
fn w15_l6_keepmine_deleted_view_clears_regression() {
    let (app, fx) = make_fixture("w15-l6-", &[("a.rs", "v1\n")], "default");
    let path = fx.root.join("a.rs");
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let doc = app.open_document(p, &path).expect("open doc");
    // W15 M6: watchers install on a background thread; wait
    // for index readiness (same critical section installs the
    // workspace watcher) before mutating files externally.
    wait_index_ready(&app, Duration::from_secs(15));
    let mine = format!("{}// mine\n", app.document_text(doc).expect("t"));
    app.document_edited(doc, &mine).expect("make dirty");
    let _ = app.poll_events(Duration::from_millis(300));
    std::fs::remove_file(&path).expect("external delete");
    collect_until(
        &app,
        Duration::from_secs(15),
        "Conflict DeletedOnDisk",
        |ev| matches!(ev, AppEvent::Conflict { doc: d, view: scode_workspace::ConflictView::DeletedOnDisk } if *d == doc),
    );
    app.resolve_conflict(doc, ConflictResolution::KeepMine)
        .expect("keep mine");
    assert_eq!(
        app.document(doc).expect("info").conflict,
        scode_workspace::ConflictView::Clean,
        "W15 L6 regression: DeletedOnDisk view persists after KeepMine consent"
    );
    assert!(
        app.document(doc).expect("info2").consented,
        "W15 L6/M5: consented flag must be visible in DocumentInfo after KeepMine"
    );
    app.save_document(doc)
        .expect("save recreates after consent");
    assert_eq!(std::fs::read_to_string(&path).expect("recreated"), mine);
    let _ = fx;
}

/// L8: a rename plan must apply to the doc in the issuing
/// project, not whichever project a global path search finds
/// first (overlapping/nested projects).
#[test]
fn w15_l8_rename_scoped_to_project_regression() {
    let (app, fx) = make_fixture("w15-l8-", &[("sub/main.rs", "fn main() {}\n")], "default");
    let main_path = fx.root.join("sub/main.rs");
    let pa = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open outer");
    let doc_a = app.open_document(pa, &main_path).expect("open in outer");
    let pb = app
        .open_project(&fx.root.join("sub"), TrustDecision::Trusted)
        .expect("open nested");
    let doc_b = app.open_document(pb, &main_path).expect("open in nested");
    assert_ne!(doc_a, doc_b);
    wait_diagnostics(&app, doc_b, Duration::from_secs(10));
    let pend = app
        .rename_symbol(doc_b, LineCol::new(0, 0), "RENAMED")
        .expect("rename in nested");
    let _ = wait_completed(&app, pend.id(), Duration::from_secs(15));
    assert!(
        app.document_text(doc_b)
            .expect("nested text")
            .starts_with("RENAMED"),
        "nested project's doc must receive its own rename"
    );
    assert_eq!(
        app.document_text(doc_a).expect("outer text"),
        "fn main() {}\n",
        "W15 L8 regression: rename applied to the WRONG project's document (global path lookup)"
    );
    let _ = fx;
}

/// M6/L1: IndexReady must emit a partial (complete=false)
/// event before the complete one. Pre-fix open_project blocked
/// on watch() under the lock so the first event was already
/// complete (and the else-if coalescing dropped the pair).
#[test]
fn w15_m6_partial_index_ready_before_complete_regression() {
    let (app, fx) = make_fixture("w15-m6-", &[], "default");
    // 80 dirs x 75 files = 6000 files: scan takes long enough
    // for partial rows to be observable.
    for d in 0..80 {
        let dir = fx.root.join(format!("pkg{d}"));
        std::fs::create_dir_all(&dir).expect("dir");
        for f in 0..75 {
            std::fs::write(dir.join(format!("m{f}.rs")), "fn f() {}\n").expect("file");
        }
    }
    let started = Instant::now();
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let open_elapsed = started.elapsed();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut saw_partial_false = false;
    let mut saw_complete = false;
    while !saw_complete {
        let batch = app.poll_events(Duration::from_millis(5));
        for ev in &batch {
            if let AppEvent::IndexReady {
                complete: false,
                project,
                ..
            } = ev
                && *project == p
            {
                saw_partial_false = true;
            }
            if let AppEvent::IndexReady {
                complete: true,
                project,
                ..
            } = ev
                && *project == p
            {
                saw_complete = true;
            }
        }
        assert!(Instant::now() < deadline, "index never completed");
    }
    assert!(
        saw_partial_false,
        "W15 M6/L1 regression: no partial IndexReady (complete=false) before complete \
         (open_elapsed={open_elapsed:?}); first-rows unobservable"
    );
    let _ = fx;
}

/// M7: workspace search must not hold the app lock for the
/// whole scan (poll_events/typing stall). Poll during a long
/// search must return promptly.
#[test]
fn w15_m7_search_does_not_block_poll_regression() {
    let (app, fx) = make_fixture("w15-m7-", &[], "default");
    // 400 files x ~64KB so a full scan takes well over 300ms.
    let filler = "x".repeat(64 * 1024);
    for i in 0..400 {
        std::fs::write(
            fx.root.join(format!("f{i}.txt")),
            format!("{filler}\nneedle_m7\n"),
        )
        .expect("search fixture file");
    }
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    wait_index_ready(&app, Duration::from_secs(15));
    let app2 = std::sync::Arc::new(app);
    let handle = {
        let app2 = app2.clone();
        std::thread::spawn(move || {
            let q = TextQuery {
                pattern: "needle_m7".to_string(),
                ..TextQuery::default()
            };
            let _ = app2.search_workspace(p, &q, CancelToken::new());
        })
    };
    std::thread::sleep(Duration::from_millis(150));
    let started = Instant::now();
    let _ = app2.poll_events(Duration::from_millis(5));
    let poll_elapsed = started.elapsed();
    handle.join().expect("search thread");
    assert!(
        poll_elapsed < Duration::from_millis(300),
        "W15 M7 regression: poll_events blocked {poll_elapsed:?} behind workspace search (app lock held for whole scan)"
    );
    let _ = fx;
}

/// M5: a lossy document is visible (`lossy`/`bom` in
/// DocumentInfo), plain save refuses `E_ENCODING`, and the
/// consent-parameter save writes U+FFFD. Pre-fix there was no
/// lossy visibility and no consent path at all (save failed
/// forever).
#[test]
fn w15_m5_lossy_info_and_consent_save_regression() {
    let (app, fx) = make_fixture("w15-m5-", &[("plain.txt", "placeholder\n")], "default");
    let path = fx.root.join("plain.txt");
    // UTF-16LE+BOM "ab\n" plus one dangling byte: lossy decode.
    let mut bytes: Vec<u8> = vec![0xFF, 0xFE];
    for unit in "ab\n".encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.push(0xFF);
    std::fs::write(&path, &bytes).expect("write lossy fixture");
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let doc = app.open_document(p, &path).expect("open lossy doc");
    let info = app.document(doc).expect("info");
    assert!(
        info.lossy,
        "W15 M5 regression: lossy not visible in DocumentInfo"
    );
    assert!(info.bom, "BOM must be visible in DocumentInfo");
    let err = app.save_document(doc).unwrap_err();
    assert_eq!(err.code, ErrorCode::Encoding, "{err:?}");
    let err2 = app.save_document_allow_lossy(doc, false).unwrap_err();
    assert_eq!(err2.code, ErrorCode::Encoding, "{err2:?}");
    app.save_document_allow_lossy(doc, true)
        .expect("consented lossy save");
    let saved = std::fs::read(&path).expect("read saved");
    let decoded = scode_workspace::decode(&saved);
    assert!(
        decoded.text.contains('\u{FFFD}'),
        "consented save must write U+FFFD replacements: {:?}",
        decoded.text
    );
    assert!(
        !app.document(doc).expect("info2").lossy,
        "after a consented save the document must no longer be lossy"
    );
    let _ = fx;
}

// ---- W16-fix regressions (red on pre-fix code; see
// research/notes/W17-fix-app.md for the failing assertions) ----

/// Test FS wrapper: delegates to `LocalFs`, counts reads of one
/// target file name, can fail reads after a skip count, and can
/// gate (block) a read until released. Used to widen the
/// second-read window (W16-M2) and the apply-validation window
/// (W16-M1) deterministically.
struct ControlledFs {
    inner: scode_workspace::LocalFs,
    target_name: std::sync::Mutex<Option<String>>,
    skip_reads: std::sync::Mutex<usize>,
    fail_reads: std::sync::Mutex<usize>,
    gate_armed: std::sync::Mutex<bool>,
    gate_entered: std::sync::Mutex<bool>,
    gate_released: std::sync::Mutex<bool>,
    gate_cv: std::sync::Condvar,
    target_reads: std::sync::Mutex<u64>,
    fail_rename_name: std::sync::Mutex<Option<String>>,
}

impl ControlledFs {
    fn new(inner: scode_workspace::LocalFs) -> Self {
        Self {
            inner,
            target_name: std::sync::Mutex::new(None),
            skip_reads: std::sync::Mutex::new(0),
            fail_reads: std::sync::Mutex::new(0),
            gate_armed: std::sync::Mutex::new(false),
            gate_entered: std::sync::Mutex::new(false),
            gate_released: std::sync::Mutex::new(false),
            gate_cv: std::sync::Condvar::new(),
            target_reads: std::sync::Mutex::new(0),
            fail_rename_name: std::sync::Mutex::new(None),
        }
    }
    fn set_fail_rename_target(&self, name: &str) {
        *self.fail_rename_name.lock().expect("rename target lock") = Some(name.to_string());
    }
    fn set_target(&self, name: &str) {
        *self.target_name.lock().expect("target lock") = Some(name.to_string());
    }
    fn arm_fail(&self, skip: usize, fail: usize) {
        *self.skip_reads.lock().expect("skip lock") = skip;
        *self.fail_reads.lock().expect("fail lock") = fail;
    }
    fn arm_gate(&self) {
        *self.gate_armed.lock().expect("armed lock") = true;
        *self.gate_entered.lock().expect("entered lock") = false;
        *self.gate_released.lock().expect("released lock") = false;
    }
    fn wait_gate_entered(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut entered = self.gate_entered.lock().expect("entered lock");
        while !*entered {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .gate_cv
                .wait_timeout(entered, deadline - now)
                .expect("gate wait");
            entered = guard;
        }
        true
    }
    fn release_gate(&self) {
        *self.gate_released.lock().expect("released lock") = true;
        self.gate_cv.notify_all();
    }
    fn reads(&self) -> u64 {
        *self.target_reads.lock().expect("reads lock")
    }
    fn is_target(&self, path: &Path) -> bool {
        let target = self.target_name.lock().expect("target lock");
        match (&*target, path.file_name()) {
            (Some(name), Some(file)) => file.to_string_lossy() == *name,
            _ => false,
        }
    }
}

impl scode_workspace::FileSystem for ControlledFs {
    fn read(
        &self,
        path: &Path,
        max: usize,
    ) -> scode_proto::ScodeResult<scode_workspace::FileBytes> {
        if self.is_target(path) {
            *self.target_reads.lock().expect("reads lock") += 1;
            if *self.gate_armed.lock().expect("armed lock")
                && !*self.gate_released.lock().expect("released lock")
            {
                *self.gate_entered.lock().expect("entered lock") = true;
                self.gate_cv.notify_all();
                let mut released = self.gate_released.lock().expect("released lock");
                while !*released {
                    released = self.gate_cv.wait(released).expect("gate wait");
                }
            }
            let mut skip = self.skip_reads.lock().expect("skip lock");
            if *skip > 0 {
                *skip -= 1;
            } else {
                let mut fail = self.fail_reads.lock().expect("fail lock");
                if *fail > 0 {
                    *fail -= 1;
                    return Err(scode_proto::ScodeError::new(
                        ErrorCode::Io,
                        "injected read fault (W16 probe)",
                    ));
                }
            }
        }
        self.inner.read(path, max)
    }
    fn write_atomic(
        &self,
        path: &Path,
        bytes: &[u8],
        opts: scode_workspace::WriteOptions,
    ) -> scode_proto::ScodeResult<scode_workspace::WriteReport> {
        self.inner.write_atomic(path, bytes, opts)
    }
    fn metadata(&self, path: &Path) -> scode_proto::ScodeResult<scode_workspace::Metadata> {
        self.inner.metadata(path)
    }
    fn read_dir(&self, path: &Path) -> scode_proto::ScodeResult<Vec<scode_workspace::DirEntry>> {
        self.inner.read_dir(path)
    }
    fn create_dir_all(&self, path: &Path) -> scode_proto::ScodeResult<()> {
        self.inner.create_dir_all(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> scode_proto::ScodeResult<()> {
        let fail = self.fail_rename_name.lock().expect("rename target lock");
        if let (Some(name), Some(file)) = (&*fail, to.file_name())
            && file.to_string_lossy() == *name
        {
            return Err(scode_proto::ScodeError::new(
                ErrorCode::Io,
                "injected rename fault (W18-L4 probe)",
            ));
        }
        drop(fail);
        self.inner.rename(from, to)
    }
    fn remove(&self, path: &Path, trash: bool) -> scode_proto::ScodeResult<()> {
        self.inner.remove(path, trash)
    }
}

/// Polls until request `req` surfaces as Completed (returns its
/// result) or StaleDropped.
fn await_request(
    app: &App,
    req: scode_proto::RequestId,
    timeout: Duration,
) -> (Option<CompletedResult>, bool) {
    let deadline = Instant::now() + timeout;
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        for ev in &batch {
            if let AppEvent::Completed(c) = ev
                && c.request == req
            {
                return (Some(c.result.clone()), false);
            }
            if let AppEvent::StaleDropped { request, .. } = ev
                && *request == req
            {
                return (None, true);
            }
        }
        assert!(Instant::now() < deadline, "request {req} never surfaced");
    }
}

/// H1: revoking the parent must stop a nested project opened via
/// the parent grant. Pre-fix revoke matched the exact root only,
/// so the nested project kept its client and served completions.
#[test]
fn w16_h1_nested_revoke_stops_child_lsp_regression() {
    let (app, fx) = make_fixture(
        "w16-h1-",
        &[
            ("main.rs", "fn main() {}\n"),
            ("sub/main.rs", "fn sub() {}\n"),
        ],
        "default",
    );
    let sub = fx.root.join("sub");
    let parent = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open parent");
    let parent_doc = app
        .open_document(parent, &fx.root.join("main.rs"))
        .expect("open parent doc");
    wait_diagnostics(&app, parent_doc, Duration::from_secs(10));
    // Nested project inherits trust from the parent grant.
    let nested = app
        .open_project(&sub, TrustDecision::UseStored)
        .expect("open nested via parent grant");
    let nested_doc = app
        .open_document(nested, &sub.join("main.rs"))
        .expect("open nested doc");
    wait_diagnostics(&app, nested_doc, Duration::from_secs(10));
    assert!(app.capabilities(&sub).lsp, "control: nested lsp must be on");
    let control = app
        .completion(nested_doc, LineCol::new(0, 3))
        .expect("control completion issue")
        .wait(Duration::from_secs(10))
        .expect("control completion result")
        .expect("control completion must succeed before revoke");
    assert!(!control.items.is_empty(), "control completion empty");
    app.revoke_trust(&fx.root).expect("revoke parent");
    assert!(!app.capabilities(&fx.root).lsp, "parent caps must be off");
    assert!(
        !app.capabilities(&sub).lsp,
        "W16 H1 regression: nested capabilities still report lsp after parent revoke"
    );
    match app.completion(nested_doc, LineCol::new(0, 3)) {
        Ok(_) => panic!("W16 H1 regression: nested completion() issued after parent revoke"),
        Err(e) => assert_eq!(e.code, ErrorCode::Permission, "{e:?}"),
    }
    match app.completion(parent_doc, LineCol::new(0, 3)) {
        Ok(_) => panic!("parent completion() issued after revoke"),
        Err(e) => assert_eq!(e.code, ErrorCode::Permission, "{e:?}"),
    }
    let _ = fx;
}

/// M2: reload reads the file, then (pre-fix) closes and re-reads.
/// A fault on the second read lost the buffer. Post-fix reload
/// builds the replacement from the first-read bytes (one read).
#[test]
fn w16_m2_reload_second_read_fault_keeps_buffer_regression() {
    use std::sync::Arc;
    let dir = tempfile::Builder::new()
        .prefix("w16-m2-")
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    let path = write_file(&root, "a.rs", "v1\n");
    let controlled = Arc::new(ControlledFs::new(
        scode_workspace::LocalFs::with_trash_root(storage.join("trash")),
    ));
    controlled.set_target("a.rs");
    let dyn_fs: Arc<dyn scode_workspace::FileSystem> = controlled.clone();
    let config = AppConfig::with_storage_root(storage.clone()).with_fs(dyn_fs);
    let app = App::new(config).expect("app");
    let p = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("open");
    let doc = app.open_document(p, &path).expect("open doc");
    // Disk moves to v2; reload must surface v2 from ONE read.
    std::fs::write(&path, "v2\n").expect("write v2");
    // Fail the SECOND read of a.rs from here (the pre-fix reload
    // discarded read #1 and re-read inside open).
    controlled.arm_fail(1, 1);
    let reads_before = controlled.reads();
    let new_doc = app
        .reload_document(doc)
        .expect("W16 M2 regression: reload failed on second-read fault (buffer lost pre-fix)");
    assert_ne!(new_doc, doc, "reload must mint a new handle");
    assert_eq!(
        app.document_text(new_doc).expect("new text"),
        "v2\n",
        "reload must use the first-read bytes"
    );
    assert_eq!(
        controlled.reads() - reads_before,
        1,
        "W16 M2 regression: reload must read the file exactly once"
    );
    let _ = dir;
}

/// M1 (rename): cancel landing after the pre-apply flag check,
/// while apply validation is gated on a read, must NOT convert
/// the applied rename to Err(Cancelled): the mirror (and closed
/// file) are already mutated, so Ok must be delivered or the
/// Editor diverges permanently. Pre-fix: Err(Cancelled) + mutated.
#[test]
fn w16_m1_cancel_during_rename_apply_delivers_ok_regression() {
    use std::sync::Arc;
    let dir = tempfile::Builder::new()
        .prefix("w16-m1-")
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    let main_path = write_file(&root, "main.rs", "fn main() {}\n");
    let lib_path = write_file(&root, "lib.rs", "fn lib() {}\n");
    let record = dir.path().join("mock-record.txt");
    let controlled = Arc::new(ControlledFs::new(
        scode_workspace::LocalFs::with_trash_root(storage.join("trash")),
    ));
    controlled.set_target("lib.rs");
    let dyn_fs: Arc<dyn scode_workspace::FileSystem> = controlled.clone();
    let config = AppConfig::with_storage_root(storage.clone())
        .with_recipes(mock_recipes(&record, "rename_multi"))
        .with_fs(dyn_fs);
    let app = App::new(config).expect("app");
    let p = app
        .open_project(&root, TrustDecision::Trusted)
        .expect("open");
    let doc = app.open_document(p, &main_path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    // Gate the closed-file validation read inside apply: the
    // rename task has passed its cancel check and holds the lock,
    // blocked in fs.read(lib.rs), when we cancel.
    controlled.arm_gate();
    let pend = app
        .rename_symbol(doc, LineCol::new(0, 0), "RENAMED")
        .expect("rename issue");
    assert!(
        controlled.wait_gate_entered(Duration::from_secs(10)),
        "rename apply never reached the gated validation read"
    );
    assert!(app.cancel(pend.id()), "cancel flag not registered");
    controlled.release_gate();
    let waited = pend.wait(Duration::from_secs(10)).expect("rename result");
    let report = waited.expect(
        "W16 M1 regression: cancel during apply converted the applied rename to Err(Cancelled) (mirror mutated, Editor never receives edits)",
    );
    assert_eq!(report.edits_applied, 1, "{report:?}");
    assert_eq!(report.files_edited.len(), 1, "{report:?}");
    assert!(
        app.document_text(doc)
            .expect("open text")
            .starts_with("RENAMED"),
        "rename must be applied to the open mirror"
    );
    assert!(
        std::fs::read_to_string(&lib_path)
            .expect("closed text")
            .starts_with("RENAMED"),
        "rename must be applied to the closed file"
    );
    let (completed, stale) = await_request(&app, pend.id(), Duration::from_secs(10));
    assert!(
        matches!(completed, Some(CompletedResult::Rename(_))) && !stale,
        "W16 M1 regression: applied rename must surface Completed(Rename), got completed={completed:?} stale={stale}"
    );
    let _ = dir;
}

/// L1: a server-phase error (here: server-not-ready timeout with
/// a slow-init mock) after an in-flight user edit is stale and
/// must surface as StaleDropped, not Completed(Error). Pre-fix
/// every non-Cancelled error was pinned to the current rev.
#[test]
fn w16_l1_stale_server_error_dropped_regression() {
    let dir = tempfile::Builder::new()
        .prefix("w16-l1-")
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    let path = write_file(&root, "main.rs", "fn main() {}\n");
    let record = dir.path().join("mock-record.txt");
    let mut config = AppConfig::with_storage_root(storage.clone())
        .with_recipes(mock_recipes(&record, "slow_init"));
    config.request_timeout = Duration::from_millis(120);
    let app = App::new(config).expect("app");
    let p = app
        .open_project(&root, TrustDecision::Trusted)
        .expect("open");
    let doc = app.open_document(p, &path).expect("open doc");
    // Control (format): no edit -> Completed(Error).
    let pend = app.format_document(doc).expect("format control");
    let waited = pend
        .wait(Duration::from_secs(5))
        .expect("control result")
        .expect_err("control must err (server not ready)");
    assert_eq!(waited.code, ErrorCode::Lsp, "{waited:?}");
    let (completed, stale) = await_request(&app, pend.id(), Duration::from_secs(5));
    assert!(
        matches!(completed, Some(CompletedResult::Error(_))) && !stale,
        "L1 control: unedited server error must be Completed(Error), got {completed:?} stale={stale}"
    );
    // Edited in flight (format): StaleDropped, never Completed.
    let pend = app.format_document(doc).expect("format edited");
    let text = app.document_text(doc).expect("text");
    app.document_edited(doc, &format!("{text}// in-flight edit\n"))
        .expect("edit in flight");
    let _ = pend
        .wait(Duration::from_secs(5))
        .expect("edited result")
        .expect_err("edited format must err");
    let (completed, stale) = await_request(&app, pend.id(), Duration::from_secs(5));
    assert!(
        completed.is_none() && stale,
        "W16 L1 regression: stale server error (format) surfaced as Completed instead of StaleDropped (completed={completed:?} stale={stale})"
    );
    // Edited in flight (rename): same contract.
    let pend = app
        .rename_symbol(doc, LineCol::new(0, 0), "RENAMED")
        .expect("rename edited");
    let text = app.document_text(doc).expect("text2");
    app.document_edited(doc, &format!("{text}// second edit\n"))
        .expect("edit in flight 2");
    let _ = pend
        .wait(Duration::from_secs(5))
        .expect("rename result")
        .expect_err("edited rename must err");
    let (completed, stale) = await_request(&app, pend.id(), Duration::from_secs(5));
    assert!(
        completed.is_none() && stale,
        "W16 L1 regression: stale server error (rename) surfaced as Completed instead of StaleDropped (completed={completed:?} stale={stale})"
    );
    let _ = dir;
}

/// L2: a watcher-observed folder rename re-paths open docs but
/// (pre-fix) never persisted the session, so a fresh App
/// reopened with no tabs (the renamed path was lost).
#[test]
fn w16_l2_watcher_rename_persists_session_regression() {
    let (app, fx) = make_fixture("w16-l2-", &[("sub/a.rs", "fn a() {}\n")], "default");
    let sub = fx.root.join("sub");
    let sub2 = fx.root.join("sub2");
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let doc = app.open_document(p, &sub.join("a.rs")).expect("open doc");
    wait_index_ready(&app, Duration::from_secs(15));
    let _ = app.poll_events(Duration::from_millis(300));
    std::fs::rename(&sub, &sub2).expect("external folder rename");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let _ = app.poll_events(Duration::from_millis(50));
        if app.document(doc).expect("info").path == sub2.join("a.rs") {
            break;
        }
        assert!(Instant::now() < deadline, "watcher never re-pathed the doc");
    }
    drop(app);
    let app2 = App::new(AppConfig::with_storage_root(fx.storage.clone())).expect("fresh app");
    let _p2 = app2
        .open_project(&fx.root, TrustDecision::UseStored)
        .expect("reopen");
    let events = collect_until(&app2, Duration::from_secs(10), "SessionRestored", |ev| {
        matches!(ev, AppEvent::SessionRestored { .. })
    });
    let tabs: Vec<PathBuf> = events
        .iter()
        .find_map(|ev| match ev {
            AppEvent::SessionRestored { tabs, .. } => Some(tabs.clone()),
            _ => None,
        })
        .expect("SessionRestored event");
    assert!(
        tabs.iter().any(|t| t.ends_with("sub2/a.rs")),
        "W16 L2 regression: session still holds the old path after watcher rename (tabs={tabs:?})"
    );
    let _ = fx;
}

/// L4: a workspace search that started before its project was
/// closed must fail after close, not return Ok from the snapshot.
#[test]
fn w16_l4_search_after_close_fails_regression() {
    let (app, fx) = make_fixture("w16-l4-", &[], "default");
    let filler = "x".repeat(128 * 1024);
    for i in 0..400 {
        std::fs::write(
            fx.root.join(format!("f{i}.txt")),
            format!("{filler}\nneedle_w16l4\n"),
        )
        .expect("search fixture file");
    }
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    wait_index_ready(&app, Duration::from_secs(15));
    let app = std::sync::Arc::new(app);
    let handle = {
        let app2 = app.clone();
        std::thread::spawn(move || {
            let q = TextQuery {
                pattern: "needle_w16l4".to_string(),
                ..TextQuery::default()
            };
            app2.search_workspace(p, &q, CancelToken::new())
        })
    };
    std::thread::sleep(Duration::from_millis(200));
    let report = app
        .close_project(p, DirtyPolicy::Discard)
        .expect("close during search");
    assert!(report.closed, "{report:?}");
    let joined = handle.join().expect("search thread");
    match joined {
        Ok(outcome) => panic!(
            "W16 L4 regression: search_workspace returned Ok({} matches) after its project was closed",
            outcome.matches.len()
        ),
        Err(e) => assert_eq!(e.code, ErrorCode::NotFound, "{e:?}"),
    }
    let _ = fx;
}

/// L3: an external write landing at IndexReady-complete (after
/// the index publishes, before the workspace watcher installs)
/// must be reconciled at install time, not missed permanently.
#[test]
fn w16_l3_external_write_at_index_ready_reconciled_regression() {
    let dir = tempfile::Builder::new()
        .prefix("w16-l3-")
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    for d in 0..120 {
        let subdir = root.join(format!("pkg{d}"));
        std::fs::create_dir_all(&subdir).expect("pkg dir");
        for f in 0..100 {
            std::fs::write(subdir.join(format!("m{f}.rs")), "fn f() {}\n").expect("file");
        }
    }
    let target = write_file(&root, "a.rs", "v1\n");
    let app = App::new(AppConfig::with_storage_root(storage.clone())).expect("app");
    let p = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("open");
    let doc = app.open_document(p, &target).expect("open doc");
    // Wait for the complete IndexReady, then write immediately:
    // this is the reviewer probe P11 window (missed 10/10 pre-fix).
    let _ = collect_until(&app, Duration::from_secs(20), "IndexReady complete", |ev| {
        matches!(ev, AppEvent::IndexReady { complete: true, .. })
    });
    std::fs::write(&target, "v2\n").expect("external write at complete+0ms");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = app.poll_events(Duration::from_millis(50));
        if app.document_text(doc).expect("text") == "v2\n" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "W16 L3 regression: external write at IndexReady-complete was missed permanently (text still {:?})",
            app.document_text(doc).expect("text2")
        );
    }
    let _ = dir;
}

// ---- W19-fix regressions (red on pre-fix code; see
// research/notes/W19-fix-app.md for the failing assertions) ----

/// W18-M1: `apply_code_action` must refuse after trust
/// revocation (Permission, editing and command-only alike);
/// pre-fix the stored plan applied after revoke.
#[test]
fn w18_m1_code_action_after_revoke_refused_regression() {
    let (app, fx) = make_fixture(
        "w18-m1-revoke-",
        &[("main.rs", "hello world\nfn main() {}\n")],
        "code_actions",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let range = LineColRange {
        start: LineCol::new(0, 0),
        end: LineCol::new(0, 5),
    };
    let pend = app.code_actions(doc, range).expect("code_actions issue");
    match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::CodeActions(actions) => {
            assert_eq!(actions.len(), 2, "fixture actions: {actions:?}")
        }
        other => panic!("expected CodeActions, got {other:?}"),
    }
    app.revoke_trust(&fx.root).expect("revoke");
    match app.apply_code_action(doc, 0) {
        Ok(v) => panic!(
            "W18-M1 regression: apply_code_action(0) after revoke returned Ok({v:?}) and mutated the mirror (text now {:?})",
            app.document_text(doc).expect("text")
        ),
        Err(e) => assert_eq!(
            e.code,
            ErrorCode::Permission,
            "revoked edit action must be Permission: {e:?}"
        ),
    }
    match app.apply_code_action(doc, 1) {
        Ok(v) => panic!(
            "W18-M1 regression: apply_code_action(1) (command-only) after revoke returned Ok({v:?})"
        ),
        Err(e) => assert_eq!(
            e.code,
            ErrorCode::Permission,
            "revoked command action must be Permission: {e:?}"
        ),
    }
    assert_eq!(
        app.document_text(doc).expect("text unchanged"),
        "hello world\nfn main() {}\n"
    );
    let _ = fx;
}

/// W18-M1 (stale variant): an in-flight user edit after the
/// actions were offered must refuse the stale apply instead of
/// overwriting the new text with ranges computed at issue rev.
#[test]
fn w18_m1_code_action_after_user_edit_refused_regression() {
    let (app, fx) = make_fixture(
        "w18-m1-stale-",
        &[("main.rs", "hello world\nfn main() {}\n")],
        "code_actions",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let range = LineColRange {
        start: LineCol::new(0, 0),
        end: LineCol::new(0, 5),
    };
    let pend = app.code_actions(doc, range).expect("code_actions issue");
    match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::CodeActions(actions) => {
            assert_eq!(actions.len(), 2, "fixture actions: {actions:?}")
        }
        other => panic!("expected CodeActions, got {other:?}"),
    }
    let edited = format!("// user edit\n{}", app.document_text(doc).expect("text"));
    app.document_edited(doc, &edited).expect("user edit");
    match app.apply_code_action(doc, 0) {
        Ok(v) => panic!(
            "W18-M1 regression: stale apply_code_action(0) after user edit returned Ok({v:?}); mirror now {:?}",
            app.document_text(doc).expect("text")
        ),
        Err(e) => assert_eq!(
            e.code,
            ErrorCode::Conflict,
            "stale edit action must be Conflict: {e:?}"
        ),
    }
    match app.apply_code_action(doc, 1) {
        Ok(v) => panic!(
            "W18-M1 regression: stale apply_code_action(1) (command-only) after user edit returned Ok({v:?})"
        ),
        Err(e) => assert_eq!(
            e.code,
            ErrorCode::Conflict,
            "stale command action must be Conflict: {e:?}"
        ),
    }
    assert_eq!(app.document_text(doc).expect("user text kept"), edited);
    let _ = fx;
}

/// W18-M2: an external rename landing at IndexReady-complete
/// (index published, workspace watcher not yet installed) must
/// still re-path the open doc. Pre-fix the Modified-only
/// install reconcile missed renames permanently (reviewer
/// probe: missed 5/5 on a 12k tree).
#[test]
fn w18_m2_external_rename_at_index_ready_repaths_regression() {
    let dir = tempfile::Builder::new()
        .prefix("w18-m2-")
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    for d in 0..120 {
        let subdir = root.join(format!("pkg{d}"));
        std::fs::create_dir_all(&subdir).expect("pkg dir");
        for f in 0..100 {
            std::fs::write(subdir.join(format!("m{f}.rs")), "fn f() {}\n").expect("file");
        }
    }
    let target = write_file(&root, "a.rs", "v1\n");
    let moved = root.join("b.rs");
    let app = App::new(AppConfig::with_storage_root(storage.clone())).expect("app");
    let p = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("open");
    let doc = app.open_document(p, &target).expect("open doc");
    // Generous deadlines: the assertion is about a *permanent* miss of the rename, and a
    // 12,000-file index build plus watcher delivery can take well over 10 s on a loaded
    // shared box (every W43-W47 full run hit this under sibling cargo load).
    let _ = collect_until(&app, Duration::from_secs(60), "IndexReady complete", |ev| {
        matches!(ev, AppEvent::IndexReady { complete: true, .. })
    });
    std::fs::rename(&target, &moved).expect("external rename at complete+0ms");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let _ = app.poll_events(Duration::from_millis(50));
        if app.document(doc).expect("info").path == moved {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "W18-M2 regression: external rename at IndexReady-complete was missed permanently (path stuck at {:?}, conflict {:?})",
            app.document(doc).expect("info2").path,
            app.document(doc).expect("info3").conflict
        );
    }
    assert_eq!(app.document_text(doc).expect("text kept"), "v1\n");
    assert!(
        matches!(
            app.document(doc).expect("info final").conflict,
            scode_workspace::ConflictView::Clean
        ),
        "W18-M2 regression: re-pathed doc still shows a DeletedOnDisk banner (install replay named the stale path)"
    );
    let _ = dir;
}

/// W18-L1: `wait_ready` must observe cancel promptly instead
/// of waiting for server readiness (slow_init delays the
/// initialize reply by 1200ms; cancel at +100ms must land the
/// result well before readiness).
#[test]
fn w18_l1_wait_ready_cancel_during_slow_init_regression() {
    let (app, fx) = make_fixture(
        "w18-l1-cancel-",
        &[("main.rs", "fn main() {}\n")],
        "slow_init",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    let pend = app
        .completion(doc, LineCol::new(0, 3))
        .expect("issue during slow_init");
    std::thread::sleep(Duration::from_millis(100));
    assert!(app.cancel(pend.id()), "cancel not registered");
    let start = Instant::now();
    let res = pend.wait(Duration::from_secs(10)).expect("result");
    let elapsed = start.elapsed();
    assert_eq!(
        res.unwrap_err().code,
        ErrorCode::Cancelled,
        "cancelled wait_ready must deliver Cancelled"
    );
    assert!(
        elapsed < Duration::from_millis(800),
        "W18-L1 regression: wait_ready ignored cancel until server ready (elapsed {elapsed:?} after cancel; slow_init readiness is ~1100ms out)"
    );
    let _ = fx;
}

/// W18-L1 (revoke variant): revoking trust during `wait_ready`
/// cancels the pending request promptly (revoke sets the
/// cancel flags before its blocking client shutdown).
#[test]
fn w18_l1_wait_ready_revoke_during_slow_init_regression() {
    let (app, fx) = make_fixture(
        "w18-l1-revoke-",
        &[("main.rs", "fn main() {}\n")],
        "slow_init",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    let pend = app
        .completion(doc, LineCol::new(0, 3))
        .expect("issue during slow_init");
    std::thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    std::thread::scope(|scope| {
        let root = &fx.root;
        scope.spawn(|| {
            let _ = app.revoke_trust(root);
        });
        let res = pend.wait(Duration::from_secs(10)).expect("result");
        let elapsed = start.elapsed();
        assert_eq!(
            res.unwrap_err().code,
            ErrorCode::Cancelled,
            "revoked wait_ready must deliver Cancelled"
        );
        assert!(
            elapsed < Duration::from_millis(800),
            "W18-L1 regression: wait_ready ignored revoke until server ready (elapsed {elapsed:?} after revoke)"
        );
    });
    let _ = fx;
}

/// W18-L2: cancel classification must not depend on whether
/// `wait()` or `poll_events` consumes the result first.
/// Cancel-then-wait-first must still surface `StaleDropped`
/// in poll (pre-fix the wait path forgot the hub flag, poll
/// re-read the live flag, and delivered Completed(Error)).
#[test]
fn w18_l2_cancel_wait_first_then_poll_stale_dropped_regression() {
    let (app, fx) = make_fixture(
        "w18-l2-",
        &[("main.rs", "fn main() {}\n")],
        "delay_completion",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let pend = app
        .completion(doc, LineCol::new(0, 3))
        .expect("issue completion");
    assert!(app.cancel(pend.id()), "cancel not registered");
    // Consume through the wait path FIRST.
    let res = pend.wait(Duration::from_secs(10)).expect("wait result");
    assert_eq!(
        res.unwrap_err().code,
        ErrorCode::Cancelled,
        "wait path must deliver Cancelled"
    );
    // Poll second: must agree (StaleDropped), never Completed.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        let mut done = false;
        for ev in &batch {
            if let AppEvent::Completed(c) = ev
                && c.request == pend.id()
            {
                panic!(
                    "W18-L2 regression: cancelled request surfaced Completed({:?}) in poll after wait() consumed it first (poll re-read the forgotten live flag)",
                    c.result
                );
            }
            if let AppEvent::StaleDropped { request, .. } = ev
                && *request == pend.id()
            {
                done = true;
            }
        }
        if done {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "cancelled request never surfaced in poll"
        );
    }
    let _ = fx;
}

/// W18-L3: an applied format must surface `Completed` in poll
/// even when the user edits between apply and poll drain
/// (pre-fix poll rev-checked `effective_rev` and stale-dropped
/// the applied result while the wait path delivered Ok).
#[test]
fn w18_l3_format_poll_completed_after_post_apply_edit_regression() {
    let (app, fx) = make_fixture("w18-l3-", &[("main.rs", "fn main() {}\n")], "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let pend = app.format_document(doc).expect("issue format");
    // Wait path (not wait_completed): the hub item stays queued.
    let res = pend.wait(Duration::from_secs(10)).expect("format result");
    let edits = res.expect("format must deliver Ok via wait");
    assert!(!edits.is_empty(), "format edits must be non-empty");
    let text = app.document_text(doc).expect("formatted text");
    assert!(text.starts_with("formatted\n"), "{text:?}");
    // User edit AFTER apply, BEFORE poll drains the hub item.
    let edited = format!("{text}// user edit\n");
    app.document_edited(doc, &edited)
        .expect("post-apply user edit");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        let mut done = false;
        for ev in &batch {
            if let AppEvent::Completed(c) = ev
                && c.request == pend.id()
            {
                assert!(
                    matches!(c.result, CompletedResult::Format(_)),
                    "expected Completed(Format), got {:?}",
                    c.result
                );
                done = true;
            }
            if let AppEvent::StaleDropped { request, .. } = ev
                && *request == pend.id()
            {
                panic!(
                    "W18-L3 regression: applied format stale-dropped in poll after post-apply user edit (wait path delivered Ok; channels disagree)"
                );
            }
        }
        if done {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "applied format never surfaced in poll"
        );
    }
    let _ = fx;
}

/// W19 (re-fuzz): a save immediately followed by an external
/// rename surfaces as unpaired Removed+Created (the save's
/// temp-rename breaks debouncer pairing in the same window;
/// probe missed 10/10 pre-fix). The doc must still re-path,
/// show no DeletedOnDisk banner, and save cleanly afterwards.
#[test]
fn w19_unpaired_rename_after_save_repaths_regression() {
    let (app, fx) = make_fixture(
        "w19-unpaired-",
        &[
            ("c1.rs", "fn c1() {}\n"),
            ("c2.rs", "fn c2() {}\n"),
            ("c3.rs", "fn c3() {}\n"),
        ],
        "default",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let mut cases: Vec<(DocHandle, PathBuf)> = Vec::new();
    for n in ["c1.rs", "c2.rs", "c3.rs"] {
        let path = fx.root.join(n);
        let doc = app.open_document(p, &path).expect("open doc");
        cases.push((doc, path));
    }
    wait_index_ready(&app, Duration::from_secs(15));
    let _ = app.poll_events(Duration::from_millis(500));
    for (doc, path) in cases {
        let text = app.document_text(doc).expect("text");
        app.document_edited(doc, &format!("{text}// save-then-rename\n"))
            .expect("edit");
        app.save_document(doc).expect("save before rename");
        let moved = path.with_file_name(format!(
            "{}_moved.rs",
            path.file_stem().expect("stem").to_string_lossy()
        ));
        std::fs::rename(&path, &moved).expect("external rename immediately after save");
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let _ = app.poll_events(Duration::from_millis(50));
            let info = app.document(doc).expect("info");
            if info.path == moved {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "W19 regression: save-adjacent external rename stranded the doc (path stuck at {:?}, conflict {:?}, model {:?})",
                info.path,
                info.conflict,
                moved
            );
        }
        assert!(
            matches!(
                app.document(doc).expect("info final").conflict,
                scode_workspace::ConflictView::Clean
            ),
            "W19 regression: re-pathed doc still shows DeletedOnDisk after save-adjacent rename"
        );
        let text = app.document_text(doc).expect("text after rename");
        app.document_edited(doc, &format!("{text}// after\n"))
            .expect("edit after rename");
        app.save_document(doc)
            .expect("W19 regression: save after unpaired rename refused (deleted flag stuck)");
    }
    let _ = fx;
}
/// W18-L4: when the `willRenameFiles` plan applies but the
/// move itself then fails (injected rename fault stands in
/// for an external target creation during the window), the
/// applied edits (open mirror + closed sibling on disk) must
/// be rolled back, not left applied under a lost report.
#[test]
fn w18_l4_will_rename_move_failure_rolls_back_regression() {
    use std::sync::Arc;
    let dir = tempfile::Builder::new()
        .prefix("w18-l4-")
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    let main_path = write_file(&root, "main.rs", "fn main() {}\n");
    let lib_path = write_file(&root, "lib.rs", "fn lib() {}\n");
    let record = dir.path().join("mock-record.txt");
    let controlled = Arc::new(ControlledFs::new(
        scode_workspace::LocalFs::with_trash_root(storage.join("trash")),
    ));
    controlled.set_fail_rename_target("moved.rs");
    let dyn_fs: Arc<dyn scode_workspace::FileSystem> = controlled.clone();
    let config = AppConfig::with_storage_root(storage.clone())
        .with_recipes(mock_recipes(&record, "will_rename_edit"))
        .with_fs(dyn_fs);
    let app = App::new(config).expect("app");
    let p = app
        .open_project(&root, TrustDecision::Trusted)
        .expect("open");
    let doc = app.open_document(p, &main_path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let moved = root.join("moved.rs");
    let result = app.rename_file(p, &main_path, &moved);
    assert!(
        result.is_err(),
        "injected move failure must fail rename_file: {result:?}"
    );
    assert_eq!(
        app.document_text(doc).expect("mirror after failed move"),
        "fn main() {}\n",
        "W18-L4 regression: willRename edits stayed applied to the open mirror after the move failed"
    );
    assert_eq!(
        std::fs::read_to_string(&lib_path).expect("sibling after failed move"),
        "fn lib() {}\n",
        "W18-L4 regression: willRename edits stayed applied to the closed sibling after the move failed"
    );
    assert!(main_path.exists(), "source must stay on move failure");
    assert!(!moved.exists(), "target must not appear on move failure");
    assert_eq!(app.document(doc).expect("info").path, main_path);
    let _ = dir;
}

/// W20-M1 regression (red on pre-fix code): externally deleting
/// a folder must mark every open descendant DeletedOnDisk.
/// Pre-fix the watcher emits only Removed(dir) and app handling
/// was exact-doc-only, leaving descendants falsely Clean.
#[test]
fn w20_m1_external_folder_delete_marks_open_descendants_deleted_regression() {
    let (app, fx) = make_fixture(
        "w20-m1-",
        &[
            ("sub/c.rs", "fn c() {}\n"),
            ("sub/d.rs", "fn d() {}\n"),
            ("top.rs", "fn top() {}\n"),
        ],
        "default",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let doc_c = app
        .open_document(p, &fx.root.join("sub/c.rs"))
        .expect("open c");
    let doc_d = app
        .open_document(p, &fx.root.join("sub/d.rs"))
        .expect("open d");
    let doc_top = app
        .open_document(p, &fx.root.join("top.rs"))
        .expect("open top");
    wait_index_ready(&app, Duration::from_secs(15));
    let _ = app.poll_events(Duration::from_millis(500));
    // Dirty variant: d is edited before the folder delete.
    let text_d = app.document_text(doc_d).expect("text d");
    app.document_edited(doc_d, &format!("{text_d}// dirty\n"))
        .expect("edit d");
    std::fs::remove_dir_all(fx.root.join("sub")).expect("external folder delete");
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut seen: Vec<AppEvent> = Vec::new();
    let mut deleted_docs: Vec<DocHandle> = Vec::new();
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        for ev in &batch {
            if let AppEvent::Conflict { doc, view } = ev
                && matches!(view, scode_workspace::ConflictView::DeletedOnDisk)
                && !deleted_docs.contains(doc)
            {
                deleted_docs.push(*doc);
            }
        }
        seen.extend(batch);
        if deleted_docs.contains(&doc_c) && deleted_docs.contains(&doc_d) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "W20-M1 regression: folder delete never marked open descendants DeletedOnDisk (conflicts seen: {deleted_docs:?}; events: {seen:?}; c={:?} d={:?})",
            app.document(doc_c).expect("info c").conflict,
            app.document(doc_d).expect("info d").conflict
        );
    }
    assert!(
        matches!(
            app.document(doc_c).expect("info c2").conflict,
            scode_workspace::ConflictView::DeletedOnDisk
        ),
        "W20-M1 regression: clean descendant c not DeletedOnDisk after folder delete"
    );
    assert!(
        matches!(
            app.document(doc_d).expect("info d2").conflict,
            scode_workspace::ConflictView::DeletedOnDisk
        ),
        "W20-M1 regression: dirty descendant d not DeletedOnDisk after folder delete"
    );
    assert!(
        matches!(
            app.document(doc_top).expect("info top").conflict,
            scode_workspace::ConflictView::Clean
        ),
        "W20-M1 regression: doc outside the deleted folder must stay Clean"
    );
    assert!(
        app.document_text(doc_d)
            .expect("dirty text intact")
            .contains("// dirty"),
        "W20-M1 regression: dirty buffer text lost on folder delete"
    );
    assert!(
        app.save_document(doc_d).is_err(),
        "W20-M1 regression: dirty descendant saved over its deleted folder path instead of refusing"
    );
    let _ = fx;
}

/// W20-L2 regression (red on pre-fix code): an API rename plus
/// an external rename in one debounce window arrives
/// chain-collapsed as Renamed(original->final); the doc
/// (synchronously re-pathed to the intermediate by the API)
/// must still end at the final path. Pre-fix affected-selection
/// by the original src found nothing and the doc stranded at
/// the intermediate forever.
#[test]
fn w20_l2_api_plus_external_rename_same_window_repaths_regression() {
    let (app, fx) = make_fixture(
        "w20-l2-",
        &[
            ("a1.rs", "fn a1() {}\n"),
            ("a2.rs", "fn a2() {}\n"),
            ("a3.rs", "fn a3() {}\n"),
        ],
        "default",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let mut cases: Vec<(DocHandle, PathBuf)> = Vec::new();
    for n in ["a1.rs", "a2.rs", "a3.rs"] {
        let path = fx.root.join(n);
        let doc = app.open_document(p, &path).expect("open doc");
        cases.push((doc, path));
    }
    wait_index_ready(&app, Duration::from_secs(15));
    let _ = app.poll_events(Duration::from_millis(500));
    for (doc, src) in cases {
        let stem = src
            .file_stem()
            .expect("stem")
            .to_string_lossy()
            .into_owned();
        let mid = fx.root.join(format!("{stem}_mid.rs"));
        let fin = fx.root.join(format!("{stem}_final.rs"));
        app.rename_file(p, &src, &mid).expect("api rename");
        assert_eq!(
            app.document(doc).expect("info mid").path,
            mid,
            "api rename must re-path synchronously"
        );
        std::fs::rename(&mid, &fin).expect("external rename in same window");
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let _ = app.poll_events(Duration::from_millis(50));
            let info = app.document(doc).expect("info");
            if info.path == fin {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "W20-L2 regression: api+external rename chain stranded the doc (path stuck at {:?}, conflict {:?}, model {:?})",
                info.path,
                info.conflict,
                fin
            );
        }
        assert!(
            matches!(
                app.document(doc).expect("info final").conflict,
                scode_workspace::ConflictView::Clean
            ),
            "W20-L2 regression: chain-re-pathed doc not Clean"
        );
    }
    let _ = fx;
}

/// W20-L3 regression (red on pre-fix code): applying a code
/// action consumes its index; replaying the same index (edit
/// or command) must be refused, while sibling actions from
/// the same offer stay applicable. Pre-fix restamping made
/// the same index re-applicable (apply(0) twice prepended
/// "FIXED" twice).
#[test]
fn w20_l3_code_action_replay_refused_regression() {
    let (app, fx) = make_fixture(
        "w20-l3-",
        &[("main.rs", "hello world\nfn main() {}\n")],
        "code_actions",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(p, &fx.root.join("main.rs"))
        .expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let range = LineColRange {
        start: LineCol::new(0, 0),
        end: LineCol::new(0, 5),
    };
    let pend = app.code_actions(doc, range).expect("code_actions issue");
    let actions = match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::CodeActions(actions) => actions,
        other => panic!("expected CodeActions, got {other:?}"),
    };
    assert_eq!(actions.len(), 2, "{actions:?}");
    let first = app
        .apply_code_action(doc, 0)
        .expect("apply edit action once");
    assert!(
        matches!(first, ApplyCodeAction::Edits(ref e) if !e.is_empty()),
        "first apply must return edits: {first:?}"
    );
    let text1 = app.document_text(doc).expect("text after first apply");
    let replay = app.apply_code_action(doc, 0);
    assert!(
        replay.is_err(),
        "W20-L3 regression: replaying applied code action 0 returned Ok({replay:?}) (one-shot index not consumed)"
    );
    assert_eq!(
        replay.unwrap_err().code,
        ErrorCode::Conflict,
        "W20-L3 regression: replay refusal must be E_CONFLICT"
    );
    assert_eq!(
        app.document_text(doc).expect("text after replay"),
        text1,
        "W20-L3 regression: replay mutated the mirror again (text drifted)"
    );
    // Sibling command action from the same offer still applies.
    let sibling = app
        .apply_code_action(doc, 1)
        .expect("sibling action must stay applicable after restamp");
    assert!(
        matches!(sibling, ApplyCodeAction::Command(_)),
        "sibling must be the command action: {sibling:?}"
    );
    let replay_cmd = app.apply_code_action(doc, 1);
    assert!(
        replay_cmd.is_err(),
        "W20-L3 regression: replaying applied command action 1 returned Ok({replay_cmd:?})"
    );
    let _ = fx;
}

/// W20-L4 regression (red on pre-fix code): an external
/// delete + create of a different file with identical bytes
/// (no rename syscall) must NOT silently re-path the open
/// doc to the new file. Pre-fix hash+parent pairing hijacked
/// the tab. A genuine rename preserves file identity
/// (covered by w19_unpaired_rename_after_save_repaths).
#[test]
fn w20_l4_delete_create_identical_content_does_not_repath_regression() {
    let (app, fx) = make_fixture("w20-l4-", &[("a.rs", "fn same() {}\n")], "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let a = fx.root.join("a.rs");
    let b = fx.root.join("b.rs");
    let doc = app.open_document(p, &a).expect("open doc");
    wait_index_ready(&app, Duration::from_secs(15));
    let _ = app.poll_events(Duration::from_millis(500));
    let bytes = std::fs::read(&a).expect("read a");
    std::fs::remove_file(&a).expect("external delete a (no rename)");
    std::fs::write(&b, &bytes).expect("external create b with identical bytes");
    // Settle: poll well past the debounce window, watching for
    // the hijack (early exit keeps the pre-fix red fast).
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let _ = app.poll_events(Duration::from_millis(50));
        if app.document(doc).expect("info").path == b {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
    }
    let info = app.document(doc).expect("info final");
    assert_eq!(
        info.path, a,
        "W20-L4 regression: delete+create with identical content silently re-pathed the doc to {b:?} (path={:?}, conflict={:?})",
        info.path, info.conflict
    );
    assert!(
        matches!(info.conflict, scode_workspace::ConflictView::DeletedOnDisk),
        "W20-L4 regression: doc must stay DeletedOnDisk at its deleted path, got {:?}",
        info.conflict
    );
    assert_eq!(
        app.document_text(doc).expect("text intact"),
        "fn same() {}\n"
    );
    assert!(b.exists(), "the created twin file must be untouched");
    let _ = fx;
}

/// W22-L1 regression (red on pre-fix code): an external
/// move+rename in one step (different parent AND different
/// file name) defeats the unpaired-pairing parent||filename
/// criteria even when the destination's file identity
/// positively matches the snapshot (a rename preserves
/// dev/ino/birth). Shape D (save immediately before the
/// external rename, so the debouncer emits unpaired
/// Removed+Created) stranded the doc at the old path
/// DeletedOnDisk; shape B (api rename, then external
/// move+rename in one debounce window) stranded it at the
/// intermediate path showing Clean, so a later save would
/// recreate a stray file there (reviewer probe-xdir 0/3 for
/// both shapes; same-dir and move-only controls passed).
#[test]
fn w22_l1_external_move_plus_rename_repaths_regression() {
    let (app, fx) = make_fixture(
        "w22-l1-",
        &[
            ("d1.rs", "fn d1() {}\n"),
            ("d2.rs", "fn d2() {}\n"),
            ("b1.rs", "fn b1() {}\n"),
            ("b2.rs", "fn b2() {}\n"),
            ("sub/keep.rs", "fn keep() {}\n"),
        ],
        "default",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let sub = fx.root.join("sub");
    let mut d_cases: Vec<(DocHandle, PathBuf)> = Vec::new();
    for n in ["d1.rs", "d2.rs"] {
        let path = fx.root.join(n);
        let doc = app.open_document(p, &path).expect("open doc");
        d_cases.push((doc, path));
    }
    let mut b_cases: Vec<(DocHandle, PathBuf)> = Vec::new();
    for n in ["b1.rs", "b2.rs"] {
        let path = fx.root.join(n);
        let doc = app.open_document(p, &path).expect("open doc");
        b_cases.push((doc, path));
    }
    wait_index_ready(&app, Duration::from_secs(15));
    let _ = app.poll_events(Duration::from_millis(500));
    // Shape D: save + external move+rename (unpaired
    // Removed+Created pairing by known-equal identity).
    for (doc, src) in d_cases {
        let stem = src
            .file_stem()
            .expect("stem")
            .to_string_lossy()
            .into_owned();
        let fin = sub.join(format!("{stem}_final.rs"));
        let text = app.document_text(doc).expect("text");
        app.document_edited(doc, &format!("{text}// save-then-move\n"))
            .expect("edit");
        app.save_document(doc)
            .expect("save before external move+rename");
        std::fs::rename(&src, &fin).expect("external move+rename in one step");
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let _ = app.poll_events(Duration::from_millis(50));
            let info = app.document(doc).expect("info");
            if info.path == fin {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "W22-L1 regression (shape D): save+external move+rename stranded the doc (path stuck at {:?}, conflict {:?}, model {:?})",
                info.path,
                info.conflict,
                fin
            );
        }
        assert!(
            matches!(
                app.document(doc).expect("info final").conflict,
                scode_workspace::ConflictView::Clean
            ),
            "W22-L1 regression (shape D): re-pathed doc not Clean"
        );
        let text = app.document_text(doc).expect("text after move");
        app.document_edited(doc, &format!("{text}// after\n"))
            .expect("edit after move");
        app.save_document(doc)
            .expect("W22-L1 regression (shape D): save after move+rename refused");
        assert_eq!(
            std::fs::read_to_string(&fin).expect("final content"),
            format!("{text}// after\n")
        );
        assert!(
            !src.exists(),
            "W22-L1 regression (shape D): save recreated a stray file at the old path {src:?}"
        );
    }
    // Shape B: api rename + external move+rename in one
    // debounce window (chain-collapsed Renamed fall-through
    // pairing by known-equal identity).
    for (doc, src) in b_cases {
        let stem = src
            .file_stem()
            .expect("stem")
            .to_string_lossy()
            .into_owned();
        let mid = fx.root.join(format!("{stem}_mid.rs"));
        let fin = sub.join(format!("{stem}_final.rs"));
        app.rename_file(p, &src, &mid).expect("api rename");
        assert_eq!(
            app.document(doc).expect("info mid").path,
            mid,
            "api rename must re-path synchronously"
        );
        std::fs::rename(&mid, &fin).expect("external move+rename in same window");
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let _ = app.poll_events(Duration::from_millis(50));
            let info = app.document(doc).expect("info");
            if info.path == fin {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "W22-L1 regression (shape B): api+external move+rename chain stranded the doc (path stuck at {:?}, conflict {:?}, model {:?})",
                info.path,
                info.conflict,
                fin
            );
        }
        assert!(
            matches!(
                app.document(doc).expect("info final").conflict,
                scode_workspace::ConflictView::Clean
            ),
            "W22-L1 regression (shape B): chain-re-pathed doc not Clean"
        );
        let text = app.document_text(doc).expect("text after move");
        app.document_edited(doc, &format!("{text}// after\n"))
            .expect("edit after move");
        app.save_document(doc)
            .expect("W22-L1 regression (shape B): save after move+rename refused");
        assert_eq!(
            std::fs::read_to_string(&fin).expect("final content"),
            format!("{text}// after\n")
        );
        assert!(
            !mid.exists() && !src.exists(),
            "W22-L1 regression (shape B): stray file recreated at an intermediate path (mid exists={}, src exists={})",
            mid.exists(),
            src.exists()
        );
    }
    let _ = fx;
}

/// W22-L2 regression (red on pre-fix code): an external
/// delete followed by a recreate of identical bytes at the
/// same path leaves the doc DeletedOnDisk forever (the
/// hash-equal echo branch returned without clearing the
/// deleted flag), blocking saves until KeepMine/Reload even
/// though the file is present and unchanged. Post-fix the
/// hash-equal branch settles like the repath tail: deleted
/// clears and the conflict recomputes as disk_rev !=
/// base_rev (a dirty buffer shows its normal dirty state).
/// The dirty-but-changed recreate likewise must surface
/// ChangedOnDisk (file present), not DeletedOnDisk.
#[test]
fn w22_l2_identical_recreate_clears_deleted_regression() {
    let (app, fx) = make_fixture(
        "w22-l2-",
        &[
            ("clean.rs", "fn clean() {}\n"),
            ("dirty.rs", "fn dirty() {}\n"),
            ("diff.rs", "fn diff() {}\n"),
        ],
        "default",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let clean_path = fx.root.join("clean.rs");
    let dirty_path = fx.root.join("dirty.rs");
    let diff_path = fx.root.join("diff.rs");
    let clean_doc = app.open_document(p, &clean_path).expect("open clean");
    let dirty_doc = app.open_document(p, &dirty_path).expect("open dirty");
    let diff_doc = app.open_document(p, &diff_path).expect("open diff");
    wait_index_ready(&app, Duration::from_secs(15));
    let _ = app.poll_events(Duration::from_millis(500));
    let wait_view = |doc: DocHandle, want: scode_workspace::ConflictView, secs: u64| -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let _ = app.poll_events(Duration::from_millis(50));
            if app.document(doc).expect("info").conflict == want {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
        }
    };
    // Clean doc, identical recreate.
    let bytes = std::fs::read(&clean_path).expect("read clean");
    std::fs::remove_file(&clean_path).expect("external delete clean");
    assert!(
        wait_view(clean_doc, scode_workspace::ConflictView::DeletedOnDisk, 8),
        "setup: clean doc never showed DeletedOnDisk after external delete (conflict {:?})",
        app.document(clean_doc).expect("info").conflict
    );
    std::fs::write(&clean_path, &bytes).expect("external recreate identical (clean)");
    assert!(
        wait_view(clean_doc, scode_workspace::ConflictView::Clean, 8),
        "W22-L2 regression: identical recreate left the clean doc DeletedOnDisk (conflict {:?}, file present: {})",
        app.document(clean_doc).expect("info").conflict,
        clean_path.exists()
    );
    app.save_document(clean_doc)
        .expect("W22-L2 regression: save after identical recreate refused");
    // Dirty doc, identical recreate vs disk.
    let dtext = app.document_text(dirty_doc).expect("dirty text");
    let dedited = format!("{dtext}// dirty\n");
    app.document_edited(dirty_doc, &dedited)
        .expect("edit dirty");
    let bytes = std::fs::read(&dirty_path).expect("read dirty");
    std::fs::remove_file(&dirty_path).expect("external delete dirty");
    assert!(
        wait_view(dirty_doc, scode_workspace::ConflictView::DeletedOnDisk, 8),
        "setup: dirty doc never showed DeletedOnDisk after external delete (conflict {:?})",
        app.document(dirty_doc).expect("info").conflict
    );
    std::fs::write(&dirty_path, &bytes).expect("external recreate identical (dirty)");
    assert!(
        wait_view(dirty_doc, scode_workspace::ConflictView::Clean, 8),
        "W22-L2 regression: identical recreate left the dirty doc DeletedOnDisk (conflict {:?}, dirty {:?}, file present: {})",
        app.document(dirty_doc).expect("info").conflict,
        app.document(dirty_doc).expect("info").dirty,
        dirty_path.exists()
    );
    assert_eq!(
        app.document_text(dirty_doc).expect("dirty text intact"),
        dedited,
        "W22-L2 regression: dirty buffer text lost on identical recreate"
    );
    assert!(
        app.document(dirty_doc).expect("info").dirty,
        "W22-L2 regression: dirty-identical recreate must show its normal dirty state"
    );
    app.save_document(dirty_doc)
        .expect("W22-L2 regression: dirty save after identical recreate refused");
    assert_eq!(
        std::fs::read_to_string(&dirty_path).expect("dirty saved content"),
        dedited
    );
    // Dirty doc, changed recreate: the file is present, so
    // the banner must be ChangedOnDisk, not DeletedOnDisk.
    let xtext = app.document_text(diff_doc).expect("diff text");
    let xedited = format!("{xtext}// dirty\n");
    app.document_edited(diff_doc, &xedited).expect("edit diff");
    std::fs::remove_file(&diff_path).expect("external delete diff");
    assert!(
        wait_view(diff_doc, scode_workspace::ConflictView::DeletedOnDisk, 8),
        "setup: diff doc never showed DeletedOnDisk after external delete (conflict {:?})",
        app.document(diff_doc).expect("info").conflict
    );
    std::fs::write(&diff_path, "fn changed() {}\n").expect("external recreate changed (dirty)");
    assert!(
        wait_view(diff_doc, scode_workspace::ConflictView::ChangedOnDisk, 8),
        "W22-L2 regression: dirty doc with present-but-changed recreate still shows DeletedOnDisk (conflict {:?})",
        app.document(diff_doc).expect("info").conflict
    );
    assert_eq!(
        app.document_text(diff_doc).expect("diff text intact"),
        xedited,
        "W22-L2 regression: dirty buffer text lost on changed recreate"
    );
    let _ = fx;
}

/// W24-M1 regression (red on pre-fix code): a stored
/// code-action offer must not survive a re-path. Pre-fix,
/// an api rename left the stored offer intact, so
/// apply(0) edited a sentinel recreated at the old path
/// as a closed file (SENTINEL became FIXEDENTINEL) while
/// the re-pathed mirror stayed unchanged. Post-fix the
/// offer is cleared on re-path (mirroring revoke), apply
/// is refused, the sentinel and the mirror are intact,
/// and a new offer at the new path applies.
#[test]
fn w24_m1_offer_cleared_on_api_rename_regression() {
    let (app, fx) = make_fixture(
        "w24-m1-api-",
        &[("main.rs", "hello world\nfn main() {}\n")],
        "code_actions",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let old_path = fx.root.join("main.rs");
    let new_path = fx.root.join("renamed.rs");
    let doc = app.open_document(p, &old_path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let range = LineColRange {
        start: LineCol::new(0, 0),
        end: LineCol::new(0, 5),
    };
    let pend = app.code_actions(doc, range).expect("code_actions issue");
    let actions = match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::CodeActions(actions) => actions,
        other => panic!("expected CodeActions, got {other:?}"),
    };
    assert_eq!(actions.len(), 2, "{actions:?}");
    app.rename_file(p, &old_path, &new_path)
        .expect("api rename");
    assert_eq!(
        app.document(doc).expect("info").path,
        new_path,
        "setup: api rename must re-path synchronously"
    );
    std::fs::write(&old_path, "SENTINEL\n").expect("sentinel at old path");
    let applied = app.apply_code_action(doc, 0);
    assert!(
        applied.is_err(),
        "W24-M1 regression: apply_code_action(0) after api rename returned Ok({applied:?}) (stored offer survived re-path)"
    );
    assert_eq!(
        std::fs::read_to_string(&old_path).expect("sentinel"),
        "SENTINEL\n",
        "W24-M1 regression: apply mutated the sentinel file recreated at the old path"
    );
    assert_eq!(
        app.document_text(doc).expect("text"),
        "hello world\nfn main() {}\n",
        "W24-M1 regression: apply mutated the re-pathed mirror"
    );
    let applied_cmd = app.apply_code_action(doc, 1);
    assert!(
        applied_cmd.is_err(),
        "W24-M1 regression: command-only offer survived api rename: apply_code_action(1) returned Ok({applied_cmd:?})"
    );
    let pend = app.code_actions(doc, range).expect("re-offer at new path");
    let actions = match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::CodeActions(actions) => actions,
        other => panic!("expected CodeActions at new path, got {other:?}"),
    };
    assert_eq!(actions.len(), 2, "{actions:?}");
    let applied = app
        .apply_code_action(doc, 0)
        .expect("W24-M1: new offer at the new path must apply");
    assert!(
        matches!(applied, ApplyCodeAction::Edits(ref e) if !e.is_empty()),
        "W24-M1: new offer at the new path applied no edits: {applied:?}"
    );
    assert!(
        app.document_text(doc)
            .expect("text after new apply")
            .starts_with("FIXED"),
        "W24-M1: new offer at the new path did not edit the mirror"
    );
    let _ = fx;
}

/// W24-M1 regression (external/watcher path, red on
/// pre-fix code): same as the api case, but the re-path
/// arrives via the watcher. Pre-fix the stored plan still
/// named the old URI and apply edited the sentinel at the
/// old path as a closed file.
#[test]
fn w24_m1_offer_cleared_on_external_rename_regression() {
    let (app, fx) = make_fixture(
        "w24-m1-ext-",
        &[("main.rs", "hello world\nfn main() {}\n")],
        "code_actions",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let old_path = fx.root.join("main.rs");
    let new_path = fx.root.join("renamed.rs");
    let doc = app.open_document(p, &old_path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(10));
    let range = LineColRange {
        start: LineCol::new(0, 0),
        end: LineCol::new(0, 5),
    };
    let pend = app.code_actions(doc, range).expect("code_actions issue");
    let actions = match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::CodeActions(actions) => actions,
        other => panic!("expected CodeActions, got {other:?}"),
    };
    assert_eq!(actions.len(), 2, "{actions:?}");
    std::fs::rename(&old_path, &new_path).expect("external rename");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = app.poll_events(Duration::from_millis(50));
        if app.document(doc).expect("info").path == new_path {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "setup: external rename never re-pathed the doc (path {:?})",
            app.document(doc).expect("info").path
        );
    }
    std::fs::write(&old_path, "SENTINEL\n").expect("sentinel at old path");
    let applied = app.apply_code_action(doc, 0);
    assert!(
        applied.is_err(),
        "W24-M1 regression: apply_code_action(0) after external rename returned Ok({applied:?}) (stored offer survived watcher re-path)"
    );
    assert_eq!(
        std::fs::read_to_string(&old_path).expect("sentinel"),
        "SENTINEL\n",
        "W24-M1 regression: apply mutated the sentinel file recreated at the old path"
    );
    assert_eq!(
        app.document_text(doc).expect("text"),
        "hello world\nfn main() {}\n",
        "W24-M1 regression: apply mutated the re-pathed mirror"
    );
    let _ = fx;
}

/// W24-L2 regression (red on pre-fix code): an identical
/// recreate after a delete clears the DeletedOnDisk state
/// (W22-L2) but pre-fix emitted no event, so an
/// event-driven UI kept showing the DeletedOnDisk banner.
/// Post-fix the cleared-deleted branch emits Conflict
/// with the recomputed view. This test asserts the event
/// stream, not only document().
#[test]
fn w24_l2_identical_recreate_emits_conflict_event_regression() {
    let (app, fx) = make_fixture(
        "w24-l2-",
        &[
            ("clean.rs", "fn clean() {}\n"),
            ("dirty.rs", "fn dirty() {}\n"),
        ],
        "default",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let clean_path = fx.root.join("clean.rs");
    let dirty_path = fx.root.join("dirty.rs");
    let clean_doc = app.open_document(p, &clean_path).expect("open clean");
    let dirty_doc = app.open_document(p, &dirty_path).expect("open dirty");
    wait_index_ready(&app, Duration::from_secs(15));
    let _ = app.poll_events(Duration::from_millis(500));
    let wait_view = |doc: DocHandle, want: scode_workspace::ConflictView, secs: u64| -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let _ = app.poll_events(Duration::from_millis(50));
            if app.document(doc).expect("info").conflict == want {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
        }
    };
    // Clean doc, identical recreate: a Conflict{Clean}
    // event must arrive (the DeletedOnDisk banner clears
    // in the event stream, not only in document()).
    let bytes = std::fs::read(&clean_path).expect("read clean");
    std::fs::remove_file(&clean_path).expect("external delete clean");
    assert!(
        wait_view(clean_doc, scode_workspace::ConflictView::DeletedOnDisk, 8),
        "setup: clean doc never showed DeletedOnDisk after external delete"
    );
    let _ = app.poll_events(Duration::from_millis(200));
    std::fs::write(&clean_path, &bytes).expect("external recreate identical (clean)");
    let events = collect_until(
        &app,
        Duration::from_secs(8),
        "W24-L2 regression: Conflict{Clean} event for clean doc after identical recreate",
        |ev| {
            matches!(
                ev,
                AppEvent::Conflict {
                    doc,
                    view: scode_workspace::ConflictView::Clean
                } if *doc == clean_doc
            )
        },
    );
    assert!(
        events.iter().any(|ev| matches!(
            ev,
            AppEvent::Conflict {
                doc,
                view: scode_workspace::ConflictView::Clean
            } if *doc == clean_doc
        )),
        "W24-L2 regression: identical recreate (clean) emitted no Conflict event; events: {events:?}"
    );
    app.save_document(clean_doc)
        .expect("W24-L2: save after identical recreate refused");
    // Dirty doc, identical recreate vs disk: the recomputed
    // view is Clean (dirty state is separate) and a
    // Conflict{Clean} event must arrive.
    let dtext = app.document_text(dirty_doc).expect("dirty text");
    let dedited = format!("{dtext}// dirty\n");
    app.document_edited(dirty_doc, &dedited)
        .expect("edit dirty");
    let bytes = std::fs::read(&dirty_path).expect("read dirty");
    std::fs::remove_file(&dirty_path).expect("external delete dirty");
    assert!(
        wait_view(dirty_doc, scode_workspace::ConflictView::DeletedOnDisk, 8),
        "setup: dirty doc never showed DeletedOnDisk after external delete"
    );
    let _ = app.poll_events(Duration::from_millis(200));
    std::fs::write(&dirty_path, &bytes).expect("external recreate identical (dirty)");
    let events = collect_until(
        &app,
        Duration::from_secs(8),
        "W24-L2 regression: Conflict{Clean} event for dirty doc after identical recreate",
        |ev| {
            matches!(
                ev,
                AppEvent::Conflict {
                    doc,
                    view: scode_workspace::ConflictView::Clean
                } if *doc == dirty_doc
            )
        },
    );
    assert!(
        events.iter().any(|ev| matches!(
            ev,
            AppEvent::Conflict {
                doc,
                view: scode_workspace::ConflictView::Clean
            } if *doc == dirty_doc
        )),
        "W24-L2 regression: identical recreate (dirty) emitted no Conflict event; events: {events:?}"
    );
    assert_eq!(
        app.document_text(dirty_doc).expect("dirty text intact"),
        dedited,
        "W24-L2 regression: dirty buffer text lost on identical recreate"
    );
    assert!(
        app.document(dirty_doc).expect("info").dirty,
        "W24-L2 regression: dirty-identical recreate must show its normal dirty state"
    );
    app.save_document(dirty_doc)
        .expect("W24-L2: dirty save after identical recreate refused");
    let _ = fx;
}

/// W26-M1 regression (red on pre-fix code): renaming a folder
/// onto a pre-existing empty directory strands the doc
/// DeletedOnDisk at the old path. The kernel reports the
/// overwritten dest inode's removal in the same emission as
/// the rename; pre-fix coalesce turned [Renamed(other->sub),
/// Removed(sub)] into [Removed(other), Removed(sub)], so the
/// app pairing never fired, save was refused, and
/// KeepMine+save would recreate a stray at the old path.
/// Post-fix the doc re-paths, shows Clean, and save writes
/// the new path.
#[test]
fn w26_m1_folder_rename_onto_existing_empty_dir_repaths_regression() {
    let (app, fx) = make_fixture("w26-m1-", &[("seed.txt", "seed\n")], "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    wait_index_ready(&app, Duration::from_secs(15));
    let _ = app.poll_events(Duration::from_millis(500));
    // Reviewer probe shape: create the source folder and move
    // the file in after the watcher has settled, then create
    // the empty destination and settle before renaming onto it.
    let other = fx.root.join("other");
    std::fs::create_dir(&other).expect("mkdir other");
    std::fs::write(other.join("moved1.txt"), "moved\n").expect("move file in");
    let _ = app.poll_events(Duration::from_millis(500));
    let doc = app
        .open_document(p, &other.join("moved1.txt"))
        .expect("open doc");
    std::fs::create_dir(fx.root.join("sub")).expect("empty dest dir");
    let _ = app.poll_events(Duration::from_millis(500));
    std::fs::rename(fx.root.join("other"), fx.root.join("sub"))
        .expect("rename onto existing empty dir");
    let new_path = fx.root.join("sub/moved1.txt");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = app.poll_events(Duration::from_millis(50));
        let info = app.document(doc).expect("info");
        if info.path == new_path {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "W26-M1 regression: folder rename onto existing empty dir stranded doc at {:?} conflict={:?}",
            info.path,
            info.conflict
        );
    }
    assert_eq!(
        app.document(doc).expect("info").conflict,
        scode_workspace::ConflictView::Clean,
        "W26-M1 regression: re-pathed doc must be Clean after rename onto existing empty dir"
    );
    let edited = format!(
        "{}// after overwrite rename\n",
        app.document_text(doc).expect("t")
    );
    app.document_edited(doc, &edited).expect("edit");
    app.save_document(doc)
        .expect("W26-M1: save after rename-overwrite re-path refused");
    assert_eq!(
        std::fs::read_to_string(&new_path).expect("saved at new path"),
        edited,
        "W26-M1 regression: save did not write the new path"
    );
    assert!(
        !fx.root.join("other").exists(),
        "W26-M1 regression: save resurrected a stray folder at the old path"
    );
    let _ = fx;
}

/// W26-L1 regression (red on pre-fix code): an in-flight
/// code-actions request made path-stale by an external rename
/// (rev unchanged, trust live) surfaces via wait() as
/// Err(Cancelled) but pre-fix poll delivered it as
/// Completed(Error(Cancelled)) because the push stamp only
/// carried cancelled_now/live-trust, not path freshness.
/// Post-fix poll surfaces StaleDropped, agreeing with wait();
/// apply stays refused and the sentinel/mirror are intact.
/// The slow_init mock (~1.1s to ready) keeps the request in
/// flight while the rename is processed by concurrent polling
/// (the reviewer probe shape: delayed codeAction + external
/// rename at ~60ms while polling).
#[test]
fn w26_l1_inflight_code_actions_external_rename_stale_dropped_regression() {
    let (app, fx) = make_fixture(
        "w26-l1-",
        &[("main.rs", "hello world\nfn main() {}\n")],
        "slow_init",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open");
    let old_path = fx.root.join("main.rs");
    let new_path = fx.root.join("renamed.rs");
    let doc = app.open_document(p, &old_path).expect("open doc");
    let range = LineColRange {
        start: LineCol::new(0, 0),
        end: LineCol::new(0, 5),
    };
    let pend = app.code_actions(doc, range).expect("issue code_actions");
    std::thread::sleep(Duration::from_millis(60));
    std::fs::rename(&old_path, &new_path).expect("external rename");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = app.poll_events(Duration::from_millis(50));
        if app.document(doc).expect("info").path == new_path {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "setup: external rename never re-pathed the doc (path {:?})",
            app.document(doc).expect("info").path
        );
    }
    std::fs::write(&old_path, "SENTINEL\n").expect("sentinel at old path");
    let (completed, stale) = await_request(&app, pend.id(), Duration::from_secs(15));
    assert!(
        completed.is_none() && stale,
        "W26-L1 regression: path-stale in-flight code-actions surfaced as Completed({completed:?}) instead of StaleDropped (stale={stale})"
    );
    let waited = pend
        .wait(Duration::from_secs(5))
        .expect("wait result must be delivered");
    assert_eq!(
        waited.unwrap_err().code,
        ErrorCode::Cancelled,
        "W26-L1 regression: wait() must agree with poll (Err(Cancelled))"
    );
    let applied = app.apply_code_action(doc, 0);
    assert!(
        applied.is_err(),
        "W26-L1 regression: apply_code_action(0) after path-stale completion returned Ok({applied:?})"
    );
    assert_eq!(
        std::fs::read_to_string(&old_path).expect("sentinel"),
        "SENTINEL\n",
        "W26-L1 regression: apply mutated the sentinel at the old path"
    );
    assert_eq!(
        app.document_text(doc).expect("text"),
        "hello world\nfn main() {}\n",
        "W26-L1 regression: apply mutated the re-pathed mirror"
    );
    let _ = fx;
}

/// W26-L2 regression (red on pre-fix code): delete_file with
/// DirtyPolicy::Prompt on a folder holding a clean doc
/// (opened first) and a dirty doc is refused, but pre-fix the
/// loop closed the clean doc before reaching the dirty one.
/// Post-fix the refusal is pre-scanned (mirroring
/// close_project): both docs stay open and the folder intact.
#[test]
fn w26_l2_delete_file_prompt_refusal_closes_nothing_regression() {
    let (app, fx) = make_fixture(
        "w26-l2-",
        &[
            ("sub/clean.rs", "fn clean() {}\n"),
            ("sub/dirty.rs", "fn dirty() {}\n"),
        ],
        "default",
    );
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let clean_path = fx.root.join("sub/clean.rs");
    let dirty_path = fx.root.join("sub/dirty.rs");
    let clean_doc = app.open_document(p, &clean_path).expect("open clean first");
    let dirty_doc = app.open_document(p, &dirty_path).expect("open dirty");
    app.document_edited(dirty_doc, "fn dirty() {}\n// edit\n")
        .expect("dirty the second doc");
    assert!(
        app.document(dirty_doc).expect("info").dirty,
        "setup: second doc must be dirty"
    );
    let res = app.delete_file(p, &fx.root.join("sub"), DirtyPolicy::Prompt);
    assert!(
        res.is_err(),
        "setup: Prompt delete of a folder with a dirty doc must be refused, got {res:?}"
    );
    assert!(
        app.document(clean_doc).is_ok(),
        "W26-L2 regression: clean doc was closed by the refused Prompt delete_file"
    );
    assert!(
        app.document(dirty_doc).is_ok(),
        "W26-L2 regression: dirty doc was closed by the refused Prompt delete_file"
    );
    assert!(
        fx.root.join("sub").exists() && clean_path.exists() && dirty_path.exists(),
        "W26-L2 regression: folder contents removed despite Prompt refusal"
    );
    let _ = fx;
}
