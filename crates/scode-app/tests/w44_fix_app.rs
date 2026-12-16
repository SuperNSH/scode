use scode_app::{
    App, AppConfig, AppEvent, DirtyPolicy, ListOpts, ProjectHandle, SettingsPatch, TabState,
    TrustDecision, TrustState,
};
use scode_proto::ErrorCode;
use scode_search::{CancelToken, TextQuery};
use scode_workspace::{Encoding, Eol};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn tmp_base() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join("cache/tmp"))
                .filter(|p| !p.as_os_str().is_empty())
        })
        .unwrap_or_else(|| PathBuf::from("target/w44-tests"));
    std::fs::create_dir_all(&base).expect("create tmp base");
    base
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    storage: PathBuf,
    base: PathBuf,
}

fn write_file(root: &Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(&path, content).expect("write fixture file");
    path
}

fn make_fixture(label: &str) -> Fixture {
    let dir = tempfile::Builder::new()
        .prefix(label)
        .tempdir_in(tmp_base())
        .expect("tempdir under TMPDIR");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("create project root");
    std::fs::create_dir_all(&storage).expect("create storage root");
    Fixture {
        base: dir.path().to_path_buf(),
        _dir: dir,
        root,
        storage,
    }
}

fn plain_app(storage: &Path) -> App {
    App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("App::new")
}

fn open_untrusted(app: &App, root: &Path) -> ProjectHandle {
    app.open_project(root, TrustDecision::Untrusted)
        .expect("open project")
}

fn enable_lsp(app: &App) {
    app.update_settings(SettingsPatch {
        lsp_enabled: Some(true),
        ..SettingsPatch::default()
    })
    .expect("enable lsp setting");
}

#[test]
fn trust_state_after_explicit_untrusted_open_is_untrusted() {
    let fx = make_fixture("w44-trust-open-");
    write_file(&fx.root, "a.rs", "fn a() {}\n");
    let app = plain_app(&fx.storage);
    assert_eq!(
        app.trust_state(&fx.root.join("a.rs")),
        TrustState::Undecided
    );
    let _project = open_untrusted(&app, &fx.root);
    assert_eq!(app.trust_state(&fx.root), TrustState::Untrusted);
    assert_eq!(
        app.trust_state(&fx.root.join("a.rs")),
        TrustState::Untrusted
    );
}

#[test]
fn settings_lsp_enabled_true_does_not_grant_trust() {
    let fx = make_fixture("w44-settings-trust-");
    write_file(&fx.root, "a.rs", "fn a() {}\n");
    let app = plain_app(&fx.storage);
    let _project = open_untrusted(&app, &fx.root);
    enable_lsp(&app);
    assert_eq!(
        app.trust_state(&fx.root),
        TrustState::Untrusted,
        "settings change must never grant trust"
    );
    assert!(!app.capabilities(&fx.root).lsp);
}

#[test]
fn trust_state_after_revoke_is_untrusted() {
    let fx = make_fixture("w44-trust-revoke-");
    write_file(&fx.root, "a.rs", "fn a() {}\n");
    let app = plain_app(&fx.storage);
    app.trust(&fx.root, false).expect("trust root");
    assert!(matches!(
        app.trust_state(&fx.root),
        TrustState::Trusted { .. }
    ));
    app.revoke_trust(&fx.root).expect("revoke root");
    assert_eq!(app.trust_state(&fx.root), TrustState::Untrusted);
    assert!(!app.capabilities(&fx.root).lsp);
}

#[test]
fn settings_true_after_revoke_does_not_retrust() {
    let fx = make_fixture("w44-settings-revoke-");
    write_file(&fx.root, "a.rs", "fn a() {}\n");
    let app = plain_app(&fx.storage);
    let _project = open_untrusted(&app, &fx.root);
    app.trust(&fx.root, false).expect("trust root");
    app.revoke_trust(&fx.root).expect("revoke root");
    enable_lsp(&app);
    assert_eq!(app.trust_state(&fx.root), TrustState::Untrusted);
    assert!(!app.capabilities(&fx.root).lsp);
}

#[test]
fn readonly_save_as_refused() {
    let fx = make_fixture("w44-ro-saveas-");
    let outside = fx.base.join("outside");
    std::fs::create_dir_all(&outside).expect("outside dir");
    let doc_path = outside.join("doc.txt");
    std::fs::write(&doc_path, "outside\n").expect("doc file");
    let sibling = outside.join("sibling.txt");
    std::fs::write(&sibling, "ORIGINAL\n").expect("sibling file");
    let fresh = outside.join("fresh.txt");
    let app = plain_app(&fx.storage);
    let rodoc = app.open_document_read_only(&doc_path).expect("ro open");
    let project = app.document(rodoc).expect("info").project;
    assert!(app.document(rodoc).expect("info").read_only);
    app.document_edited(rodoc, "outside\nedited\n")
        .expect("buffer edit");
    let save_err = app.save_document(rodoc).expect_err("save refused");
    assert_eq!(save_err.code, ErrorCode::Permission);
    let overwrite_err = app
        .save_as(project, rodoc, &sibling, true)
        .expect_err("save_as overwrite refused");
    assert_eq!(overwrite_err.code, ErrorCode::Permission);
    assert_eq!(
        std::fs::read_to_string(&sibling).expect("read sibling"),
        "ORIGINAL\n"
    );
    let fresh_err = app
        .save_as(project, rodoc, &fresh, false)
        .expect_err("save_as fresh refused");
    assert_eq!(fresh_err.code, ErrorCode::Permission);
    assert!(!fresh.exists(), "fresh target must not be created");
}

#[test]
fn ro_open_does_not_mutate_editable_doc() {
    let fx = make_fixture("w44-ro-mutate-");
    let path = write_file(&fx.root, "e.rs", "fn e() {}\n");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let doc = app.open_document(project, &path).expect("open editable");
    assert!(!app.document(doc).expect("info").read_only);
    let same = app.open_document_read_only(&path).expect("ro open");
    assert_eq!(same, doc);
    assert!(
        !app.document(doc).expect("info").read_only,
        "ro open must not flip the editable doc read-only"
    );
    app.document_edited(doc, "fn e() { let x = 1; }\n")
        .expect("edit");
    app.save_document(doc).expect("editable doc still saves");
}

#[test]
fn ro_flag_clears_after_close_and_normal_reopen() {
    let fx = make_fixture("w44-ro-clears-");
    let path = write_file(&fx.root, "e.rs", "fn e() {}\n");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let rodoc = app.open_document_read_only(&path).expect("ro open");
    assert!(app.document(rodoc).expect("info").read_only);
    app.close_document(project, rodoc, DirtyPolicy::Discard)
        .expect("close ro doc");
    let doc = app.open_document(project, &path).expect("normal reopen");
    assert!(
        !app.document(doc).expect("info").read_only,
        "read-only is per-open and clears after close"
    );
    app.document_edited(doc, "fn e() { let y = 2; }\n")
        .expect("edit after reopen");
    app.save_document(doc).expect("save after reopen");
}

#[test]
fn reopen_utf8_keeps_crlf_eol() {
    let fx = make_fixture("w44-reopen-eol-");
    let path = fx.root.join("crlf.txt");
    std::fs::write(&path, b"a\r\nb\r\n").expect("crlf file");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let doc = app.open_document(project, &path).expect("open crlf");
    assert_eq!(app.document(doc).expect("info").eol, Eol::Crlf);
    app.reopen_with_encoding(project, doc, Encoding::Utf8)
        .expect("reopen utf8");
    assert_eq!(
        app.document(doc).expect("info").eol,
        Eol::Crlf,
        "reopen must keep CRLF eol"
    );
    app.save_document(doc).expect("save after reopen");
    assert_eq!(
        std::fs::read(&path).expect("read saved bytes"),
        b"a\r\nb\r\n",
        "save after reopen must not rewrite CRLF as LF"
    );
}

#[test]
fn list_dir_respects_gitignore_and_settings_excludes() {
    let fx = make_fixture("w44-listdir-");
    write_file(&fx.root, "keep.txt", "keep\n");
    write_file(&fx.root, "ignored.log", "log\n");
    write_file(&fx.root, "skip.tmp", "tmp\n");
    write_file(&fx.root, ".gitignore", "ignored.log\n");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    app.update_settings(SettingsPatch {
        files_exclude: Some(vec!["*.tmp".to_string()]),
        ..SettingsPatch::default()
    })
    .expect("settings excludes");
    let entries = app
        .list_dir(
            project,
            &fx.root,
            &ListOpts {
                show_hidden: false,
                use_ignore_rules: true,
            },
        )
        .expect("list dir");
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert!(
        !names.contains(&"ignored.log"),
        ".gitignore entry must be filtered: {names:?}"
    );
    assert!(
        !names.contains(&"skip.tmp"),
        "files.exclude entry must be filtered: {names:?}"
    );
    assert!(names.contains(&"keep.txt"), "keep.txt listed: {names:?}");
}

#[test]
fn set_language_unknown_keeps_previous_override() {
    let fx = make_fixture("w44-setlang-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let doc = app.open_document(project, &path).expect("open doc");
    app.set_language(project, doc, "rust").expect("set rust");
    assert_eq!(
        app.tab_state(doc).expect("tab state").language_override,
        Some("rust".to_string())
    );
    let err = app
        .set_language(project, doc, "klingon")
        .expect_err("unknown language refused");
    assert_eq!(err.code, ErrorCode::Parse);
    assert_eq!(
        app.tab_state(doc).expect("tab state").language_override,
        Some("rust".to_string()),
        "previous override kept after refused set_language"
    );
}

#[test]
fn set_tab_state_unknown_language_refused() {
    let fx = make_fixture("w44-settab-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let doc = app.open_document(project, &path).expect("open doc");
    app.set_tab_state(
        project,
        doc,
        TabState {
            language_override: Some("rust".to_string()),
            ..Default::default()
        },
    )
    .expect("valid tab override");
    let err = app
        .set_tab_state(
            project,
            doc,
            TabState {
                language_override: Some("klingon".to_string()),
                ..Default::default()
            },
        )
        .expect_err("unknown tab override refused");
    assert_eq!(err.code, ErrorCode::Parse);
    assert_eq!(
        app.tab_state(doc).expect("tab state").language_override,
        Some("rust".to_string()),
        "stored tab state unchanged after refused set_tab_state"
    );
}

#[test]
fn restore_does_not_apply_unvalidated_tab_override() {
    let fx = make_fixture("w44-restore-override-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    {
        let app = plain_app(&fx.storage);
        let project = open_untrusted(&app, &fx.root);
        let doc = app.open_document(project, &path).expect("open doc");
        app.set_tab_state(
            project,
            doc,
            TabState {
                language_override: Some("rust".to_string()),
                ..Default::default()
            },
        )
        .expect("valid tab override");
        app.close_project(project, DirtyPolicy::Discard)
            .expect("close project");
    }
    let canonical_root = std::fs::canonicalize(&fx.root).expect("canonical root");
    let session_file =
        scode_workspace::StoragePaths::with_root(fx.storage.clone()).session_file(&canonical_root);
    for persisted in [session_file, fx.storage.join("app-ext-v1.json")] {
        let text = std::fs::read_to_string(&persisted)
            .unwrap_or_else(|e| panic!("read {}: {e}", persisted.display()));
        let corrupted = text.replace("\"rust\"", "\"klingon\"");
        assert_ne!(
            corrupted,
            text,
            "{} must contain the rust override to corrupt",
            persisted.display()
        );
        std::fs::write(&persisted, corrupted).expect("write corrupted persisted state");
    }
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let docs = app.documents(project);
    let found = docs
        .iter()
        .find(|d| d.path == path)
        .expect("restored main.rs doc");
    assert_eq!(
        found.language,
        Some("rust".to_string()),
        "detected language kept; unknown override dropped"
    );
    assert_eq!(found.tab_state.language_override, None);
}

#[test]
fn close_project_delivers_streamed_terminal_done() {
    let fx = make_fixture("w44-close-stream-");
    for i in 0..120 {
        let mut content = String::new();
        for j in 0..40 {
            content.push_str(&format!("needle line {i} {j}\n"));
        }
        write_file(&fx.root, &format!("f{i:04}.txt"), &content);
    }
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut index_done = false;
    while Instant::now() < deadline && !index_done {
        for ev in app.poll_events(Duration::from_millis(50)) {
            if matches!(ev, AppEvent::IndexReady { project: p, complete: true, .. } if p == project)
            {
                index_done = true;
            }
        }
    }
    assert!(index_done, "index completes");
    let query = TextQuery {
        pattern: "needle".to_string(),
        max_results: 100_000,
        ..Default::default()
    };
    let batch = app
        .search_workspace(project, &query, CancelToken::new())
        .expect("batch search");
    assert!(!batch.matches.is_empty(), "batch finds matches");
    let handle = app
        .search_workspace_streamed(project, &query)
        .expect("streamed search");
    app.close_project(project, DirtyPolicy::Discard)
        .expect("close project");
    let mut saw_done = false;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline && !saw_done {
        for ev in app.poll_events(Duration::from_millis(100)) {
            if let AppEvent::SearchRows {
                handle: h, done, ..
            } = ev
                && h == handle
                && done
            {
                saw_done = true;
            }
        }
    }
    assert!(
        saw_done,
        "close_project must deliver terminal SearchRows done for handle {handle:?}"
    );
}
