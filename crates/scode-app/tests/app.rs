//! Headless end-to-end tests for `scode-app` (W13 brief tests
//! 1-7). The mock LSP is this test binary spawned via
//! `current_exe` (see `mock_server_entry`); fixtures live under
//! `$TMPDIR` (`$HOME/cache/tmp`, never `/tmp`).

use scode_app::{
    App, AppConfig, AppEvent, CompletedResult, ConflictResolution, DirtyPolicy, DocHandle,
    EditOrigin, FindCase, FindQuery, ProjectHandle, ReplaceScope, TrustDecision,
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
    // republishes identical content, which the app dedups (no
    // DiagnosticsUpdated for a byte-identical snapshot), so prove
    // the didChange round-trip via the mock record + snapshot.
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
        CompletedResult::Completion(items) => {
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
    assert!(
        app.apply_code_action(doc, 0)
            .expect("apply action")
            .is_empty()
    );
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
