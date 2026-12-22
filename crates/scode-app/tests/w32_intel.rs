use scode_app::{
    App, AppConfig, AppEvent, CompletedResult, DirtyPolicy, DocHandle, ProjectHandle, RenameOpts,
    RenameOutcome, SearchHandle, SettingsPatch, TrustDecision,
};
use scode_lsp::mock_server::{mock_args, mock_exe, read_record};
use scode_lsp::router::{Recipe, Recipes, resolve_binary};
use scode_proto::{ByteRange, ErrorCode, LineCol};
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
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join("cache/tmp"))
                .filter(|p| !p.as_os_str().is_empty())
        })
        .unwrap_or_else(|| PathBuf::from("target/w32-intel-tests"));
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
        record: dir.path().join("mock-record.txt"),
        _dir: dir,
        root,
        storage,
    }
}

fn plain_app(storage: &Path) -> App {
    App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("App::new")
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

fn mock_app(storage: &Path, record: &Path, script: &str) -> App {
    let config = AppConfig::with_storage_root(storage.to_path_buf())
        .with_recipes(mock_recipes(record, script));
    App::new(config).expect("App::new")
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
        assert!(
            Instant::now() < deadline,
            "timed out waiting for diagnostics"
        );
    }
}

fn wait_index_complete(app: &App, project: ProjectHandle) {
    let _ = collect_until(
        app,
        Duration::from_secs(30),
        "IndexReady complete",
        |ev| matches!(ev, AppEvent::IndexReady { project: p, complete: true, .. } if *p == project),
    );
}

fn base_patch() -> SettingsPatch {
    SettingsPatch {
        tab_size: Some(2),
        insert_spaces: Some(false),
        default_eol: Some("crlf".to_string()),
        files_encoding: Some("utf16le".to_string()),
        files_exclude: Some(vec!["*.log".to_string()]),
        search_exclude: Some(vec!["skip/**".to_string()]),
        lsp_enabled: Some(true),
    }
}

#[test]
fn w32_g13_settings_defaults_patch_event_and_persistence() {
    let fx = make_fixture("w32-g13-set-");
    {
        let app = plain_app(&fx.storage);
        let settings = app.settings();
        assert_eq!(settings.tab_size, 4, "default tab size: {settings:?}");
        assert!(
            settings.insert_spaces,
            "default insert_spaces: {settings:?}"
        );
        assert_eq!(settings.default_eol, "lf");
        assert_eq!(settings.files_encoding, "auto");
        assert!(
            settings.files_exclude.is_empty(),
            "unset files.exclude stays empty: {settings:?}"
        );
        assert!(
            settings.search_exclude.is_empty(),
            "unset search.exclude stays empty"
        );
        assert!(settings.lsp_enabled, "lsp enabled by default");

        app.update_settings(base_patch())
            .expect("valid patch applies");
        let settings = app.settings();
        assert_eq!(settings.tab_size, 2, "{settings:?}");
        assert!(!settings.insert_spaces, "{settings:?}");
        assert_eq!(settings.default_eol, "crlf");
        assert_eq!(settings.files_encoding, "utf16le");
        assert_eq!(settings.files_exclude, vec!["*.log".to_string()]);
        assert_eq!(settings.search_exclude, vec!["skip/**".to_string()]);
        assert!(settings.lsp_enabled);

        let events = collect_until(&app, Duration::from_secs(5), "SettingsChanged", |ev| {
            matches!(ev, AppEvent::SettingsChanged { .. })
        });
        assert!(
            events.iter().any(|ev| matches!(
                ev,
                AppEvent::SettingsChanged { settings } if settings.tab_size == 2 && settings.default_eol == "crlf"
            )),
            "SettingsChanged must carry the new snapshot: {events:?}"
        );

        let bad_tab = SettingsPatch {
            tab_size: Some(0),
            ..SettingsPatch::default()
        };
        let err = app
            .update_settings(bad_tab)
            .expect_err("tab_size 0 must fail");
        assert_eq!(err.code, ErrorCode::Parse, "{err:?}");
        assert!(
            err.detail.is_some(),
            "invalid patch carries detail: {err:?}"
        );
        assert_eq!(app.settings().tab_size, 2, "refused patch applies nothing");

        let bad_enc = SettingsPatch {
            files_encoding: Some("bogus-enc-x".to_string()),
            tab_size: Some(9),
            ..SettingsPatch::default()
        };
        let err = app
            .update_settings(bad_enc)
            .expect_err("bad encoding must fail");
        assert_eq!(err.code, ErrorCode::Parse, "{err:?}");
        assert_eq!(
            app.settings().tab_size,
            2,
            "mixed patch is atomic: tab_size kept"
        );
        assert_eq!(app.settings().files_encoding, "utf16le");

        let bad_glob = SettingsPatch {
            files_exclude: Some(vec!["[".to_string()]),
            ..SettingsPatch::default()
        };
        let err = app
            .update_settings(bad_glob)
            .expect_err("bad glob must fail");
        assert_eq!(err.code, ErrorCode::Parse, "{err:?}");
        assert_eq!(
            app.settings().files_exclude,
            vec!["*.log".to_string()],
            "refused glob patch applies nothing"
        );
    }
    let app2 = plain_app(&fx.storage);
    let settings = app2.settings();
    assert_eq!(
        settings.tab_size, 2,
        "patch persisted across App recreation: {settings:?}"
    );
    assert_eq!(settings.files_encoding, "utf16le");
    assert_eq!(settings.files_exclude, vec!["*.log".to_string()]);
    assert_eq!(settings.search_exclude, vec!["skip/**".to_string()]);
}

#[test]
fn w32_g13_settings_exclude_changes_search_results() {
    let fx = make_fixture("w32-g13-search-");
    write_file(&fx.root, "a.txt", "needle here\n");
    write_file(&fx.root, "b.log", "needle here\n");
    write_file(&fx.root, "skip/c.txt", "needle here\n");
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open project");
    wait_index_complete(&app, project);
    let query = TextQuery {
        pattern: "needle".to_string(),
        ..TextQuery::default()
    };
    let names = |matches: &[scode_search::FileMatch]| {
        let mut v: Vec<String> = matches
            .iter()
            .map(|m| {
                m.path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        v.sort();
        v
    };
    let before = app
        .search_workspace(project, &query, CancelToken::new())
        .expect("baseline search");
    assert_eq!(
        before.matches.len(),
        3,
        "baseline finds all three: {:?}",
        before.matches
    );
    app.update_settings(SettingsPatch {
        files_exclude: Some(vec!["*.log".to_string()]),
        search_exclude: Some(vec!["skip/**".to_string()]),
        ..SettingsPatch::default()
    })
    .expect("exclude patch");
    let after = app
        .search_workspace(project, &query, CancelToken::new())
        .expect("search after patch");
    assert_eq!(
        names(&after.matches),
        vec!["a.txt".to_string()],
        "excludes applied live"
    );
}

#[test]
fn w32_g13_lsp_enabled_false_blocks_spawn_and_reenable_restores() {
    let fx = make_fixture("w32-g13-lsp-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "default");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    assert!(app.capabilities(&fx.root).lsp, "control: lsp capability on");

    app.update_settings(SettingsPatch {
        lsp_enabled: Some(false),
        ..SettingsPatch::default()
    })
    .expect("disable lsp");
    assert!(
        !app.capabilities(&fx.root).lsp,
        "lsp capability off while disabled"
    );
    assert!(
        app.lsp_status(project).is_empty(),
        "no client while lsp.enabled=false"
    );
    let err = app
        .completion(doc, LineCol::new(0, 3))
        .expect_err("completion without client must fail at issue");
    assert_eq!(err.code, ErrorCode::Unsupported, "{err:?}");

    app.update_settings(SettingsPatch {
        lsp_enabled: Some(true),
        ..SettingsPatch::default()
    })
    .expect("re-enable lsp");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    let pend = app
        .completion(doc, LineCol::new(0, 3))
        .expect("completion after re-enable");
    match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::Completion {
            items,
            is_incomplete,
        } => {
            assert!(!is_incomplete, "array response is complete");
            assert!(
                items.iter().any(|i| i.label.as_ref() == "mock_item"),
                "{items:?}"
            );
        }
        other => panic!("expected Completion, got {other:?}"),
    }
}

#[test]
fn w32_g13_new_file_uses_eol_encoding_and_tab_defaults() {
    let fx = make_fixture("w32-g13-new-");
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open project");
    app.update_settings(SettingsPatch {
        tab_size: Some(8),
        default_eol: Some("crlf".to_string()),
        files_encoding: Some("utf16le".to_string()),
        ..SettingsPatch::default()
    })
    .expect("defaults patch");
    let doc = app
        .new_file(project, Path::new("fresh.txt"), "a\nb\n")
        .expect("new file");
    let info = app.document(doc).expect("info");
    assert_eq!(
        info.eol,
        scode_workspace::Eol::Crlf,
        "new file EOL default: {info:?}"
    );
    assert_eq!(
        info.encoding,
        scode_workspace::Encoding::Utf16Le,
        "new file encoding default: {info:?}"
    );
    assert_eq!(app.document_text(doc).expect("text"), "a\nb\n");
    assert_eq!(app.settings().tab_size, 8, "tab default for new tabs");
    let bytes = std::fs::read(fx.root.join("fresh.txt")).expect("read created file");
    assert!(
        bytes.starts_with(&[0xFF, 0xFE]),
        "utf16le BOM written: {bytes:02x?}"
    );
}

#[test]
fn w32_g14_restart_lsp_diagnostics_flow_again() {
    let fx = make_fixture("w32-g14-restart-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "default");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &path).expect("open doc");
    let mut diag_events = 0usize;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        diag_events += batch
            .iter()
            .filter(|ev| matches!(ev, AppEvent::DiagnosticsUpdated { doc: d, generation, .. } if *d == doc && *generation >= 1))
            .count();
        if diag_events >= 1 {
            break;
        }
        assert!(Instant::now() < deadline, "no first diagnostics");
    }

    app.restart_lsp(project).expect("restart trusted project");
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        diag_events += batch
            .iter()
            .filter(|ev| matches!(ev, AppEvent::DiagnosticsUpdated { doc: d, generation, .. } if *d == doc && *generation >= 1))
            .count();
        let inits = read_record(&fx.record)
            .matches("frame method=initialize")
            .count();
        if inits >= 2 && diag_events >= 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no second initialize/diagnostics after restart: inits={inits} diags={diag_events} record={}",
            read_record(&fx.record)
        );
    }
    assert!(
        !app.diagnostics(doc).is_empty(),
        "diagnostics readable after restart"
    );
}

#[test]
fn w32_g14_restart_lsp_pending_request_stale_dropped() {
    let fx = make_fixture("w32-g14-stale-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "delay_completion");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    let pend = app
        .completion(doc, LineCol::new(0, 3))
        .expect("issue completion");
    let req = pend.id();
    app.restart_lsp(project)
        .expect("restart with pending request");
    let _ = collect_until(
        &app,
        Duration::from_secs(15),
        "StaleDropped for pending completion",
        |ev| matches!(ev, AppEvent::StaleDropped { request, .. } if *request == req),
    );
    let pend2 = app
        .completion(doc, LineCol::new(0, 3))
        .expect("completion after restart");
    match wait_completed(&app, pend2.id(), Duration::from_secs(15)) {
        CompletedResult::Completion { items, .. } => {
            assert!(
                items.iter().any(|i| i.label.as_ref() == "mock_item"),
                "{items:?}"
            );
        }
        other => panic!("expected Completion, got {other:?}"),
    }
}

#[test]
fn w32_g14_restart_lsp_permission_and_not_found() {
    let fx = make_fixture("w32-g14-perm-");
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open untrusted");
    let err = app
        .restart_lsp(project)
        .expect_err("untrusted restart must fail");
    assert_eq!(err.code, ErrorCode::Permission, "{err:?}");
    let err = app
        .restart_lsp(ProjectHandle::new(9999))
        .expect_err("unknown project must fail");
    assert_eq!(err.code, ErrorCode::NotFound, "{err:?}");
}

#[test]
fn w32_g15_lsp_recipes_shape_availability_and_untrusted() {
    let fx = make_fixture("w32-g15-");
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open untrusted");
    let rows = app
        .lsp_recipes(project)
        .expect("recipes for untrusted project");
    assert!(rows.len() >= 3, "builtin languages listed: {rows:?}");
    let rust = rows
        .iter()
        .find(|r| r.language == "rust")
        .expect("rust recipe row");
    assert_eq!(rust.display_name, "rust-analyzer", "{rows:?}");
    assert_eq!(
        rust.available,
        resolve_binary("rust-analyzer", None).is_some(),
        "availability matches binary resolution: {rust:?}"
    );
    assert!(
        rows.iter()
            .all(|r| !r.language.is_empty() && !r.display_name.is_empty()),
        "every row named: {rows:?}"
    );
    let err = app
        .lsp_recipes(ProjectHandle::new(9999))
        .expect_err("unknown project must fail");
    assert_eq!(err.code, ErrorCode::NotFound, "{err:?}");

    let fx2 = make_fixture("w32-g15-mock-");
    let app2 = mock_app(&fx2.storage, &fx2.record, "default");
    let project2 = app2
        .open_project(&fx2.root, TrustDecision::Trusted)
        .expect("open trusted");
    let rows2 = app2.lsp_recipes(project2).expect("mock recipes");
    assert_eq!(rows2.len(), 1, "{rows2:?}");
    assert_eq!(rows2[0].language, "rust");
    assert_eq!(rows2[0].display_name, "mock");
    assert!(rows2[0].available, "mock binary exists: {:?}", rows2[0]);
}

#[test]
fn w32_g16_set_language_highlight_persistence_and_invalid() {
    let fx = make_fixture("w32-g16-");
    let other_root = fx.root.parent().expect("tempdir parent").join("other-proj");
    std::fs::create_dir_all(&other_root).expect("other project root");
    let text = "fn main() { let value = 42; }\n";
    let path = write_file(&fx.root, "notes.txt", text);
    let range = ByteRange {
        start: 0,
        end: u32::try_from(text.len()).expect("len"),
    };
    {
        let app = plain_app(&fx.storage);
        let project = app
            .open_project(&fx.root, TrustDecision::Untrusted)
            .expect("open project");
        let other = app
            .open_project(&other_root, TrustDecision::Untrusted)
            .expect("open other project");
        let doc = app.open_document(project, &path).expect("open doc");
        assert_eq!(app.document(doc).expect("info").language, None);
        let before = app
            .highlight(doc, range, Duration::from_secs(2))
            .expect("highlight before");
        assert!(
            before.tokens.is_empty(),
            "plain text has no tokens: {:?}",
            before.tokens
        );

        let wrong = app
            .set_language(other, doc, "rust")
            .expect_err("doc in wrong project must fail");
        assert_eq!(wrong.code, ErrorCode::NotFound, "{wrong:?}");

        let bad = app
            .set_language(project, doc, "boguslang")
            .expect_err("invalid language must fail");
        assert_eq!(bad.code, ErrorCode::Parse, "{bad:?}");
        assert_eq!(
            app.document(doc).expect("info").language,
            None,
            "refused override changes nothing"
        );

        app.set_language(project, doc, "rust")
            .expect("override to rust");
        let info = app.document(doc).expect("info");
        assert_eq!(info.language.as_deref(), Some("rust"), "{info:?}");
        assert_eq!(
            info.tab_state.language_override.as_deref(),
            Some("rust"),
            "{info:?}"
        );
        let after = app
            .highlight(doc, range, Duration::from_secs(2))
            .expect("highlight after");
        assert!(!after.tokens.is_empty(), "rust tokens after override");
        assert!(
            after
                .tokens
                .iter()
                .any(|t| &text[t.range.start as usize..t.range.end as usize] == "fn"),
            "fn token present: {:?}",
            after.tokens
        );
        app.close_project(project, DirtyPolicy::Discard)
            .expect("close flushes session");
    }
    let app2 = plain_app(&fx.storage);
    let project2 = app2
        .open_project(&fx.root, TrustDecision::UseStored)
        .expect("reopen project");
    let docs = app2.documents(project2);
    assert_eq!(docs.len(), 1, "tab restored: {docs:?}");
    assert_eq!(
        docs[0].language.as_deref(),
        Some("rust"),
        "override applied on restore: {docs:?}"
    );
    assert_eq!(docs[0].tab_state.language_override.as_deref(), Some("rust"));
    let restored = app2
        .highlight(docs[0].handle, range, Duration::from_secs(2))
        .expect("highlight restored");
    assert!(!restored.tokens.is_empty(), "rust tokens after restore");
}

#[test]
fn w32_g16_restore_without_override_keeps_lsp_diagnostics() {
    let fx = make_fixture("w32-g16-restore-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    {
        let app = mock_app(&fx.storage, &fx.record, "default");
        let project = app
            .open_project(&fx.root, TrustDecision::Trusted)
            .expect("open trusted");
        let doc = app.open_document(project, &path).expect("open doc");
        wait_diagnostics(&app, doc, Duration::from_secs(15));
        app.close_project(project, DirtyPolicy::Discard)
            .expect("close flushes session");
    }
    let app2 = mock_app(&fx.storage, &fx.record, "default");
    let project2 = app2
        .open_project(&fx.root, TrustDecision::UseStored)
        .expect("reopen project");
    let docs = app2.documents(project2);
    assert_eq!(docs.len(), 1, "tab restored: {docs:?}");
    assert_eq!(
        docs[0].language.as_deref(),
        Some("rust"),
        "natural language kept: {docs:?}"
    );
    wait_diagnostics(&app2, docs[0].handle, Duration::from_secs(15));
}

#[test]
fn w32_g16_set_language_routes_lsp() {
    let fx = make_fixture("w32-g16-lsp-");
    let path = write_file(&fx.root, "notes.txt", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "default");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &path).expect("open doc");
    let err = app
        .completion(doc, LineCol::new(0, 3))
        .expect_err("plain text has no LSP routing");
    assert_eq!(err.code, ErrorCode::Unsupported, "{err:?}");
    app.set_language(project, doc, "rust")
        .expect("override to rust");
    let pend = app
        .completion(doc, LineCol::new(0, 3))
        .expect("completion routes after override");
    match wait_completed(&app, pend.id(), Duration::from_secs(15)) {
        CompletedResult::Completion { items, .. } => {
            assert!(
                items.iter().any(|i| i.label.as_ref() == "mock_item"),
                "{items:?}"
            );
        }
        other => panic!("expected Completion, got {other:?}"),
    }
}

#[test]
fn w32_g17_prepare_rename_uses_server_provider() {
    let fx = make_fixture("w32-g17-srv-");
    let path = write_file(&fx.root, "main.rs", "hello world\nhello again\n");
    let app = mock_app(&fx.storage, &fx.record, "default");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    let pend = app
        .prepare_rename(project, doc, 1)
        .expect("issue prepare rename");
    let prepared = pend
        .wait(Duration::from_secs(15))
        .expect("prepare result")
        .expect("prepare ok");
    assert_eq!(prepared.range.start, 0, "{prepared:?}");
    assert_eq!(prepared.range.end, 5, "{prepared:?}");
    assert_eq!(prepared.placeholder, "hello", "{prepared:?}");

    let pend2 = app
        .prepare_rename(project, doc, 1)
        .expect("issue prepare rename again");
    match wait_completed(&app, pend2.id(), Duration::from_secs(15)) {
        CompletedResult::PrepareRename(prepared) => {
            assert_eq!(prepared.placeholder, "hello", "{prepared:?}");
            assert_eq!(
                (prepared.range.start, prepared.range.end),
                (0, 5),
                "{prepared:?}"
            );
        }
        other => panic!("expected PrepareRename completed, got {other:?}"),
    }
}

#[test]
fn w32_g17_prepare_rename_fallback_without_provider() {
    let fx = make_fixture("w32-g17-fb-");
    let path = write_file(&fx.root, "main.rs", "hello world\n");
    let app = mock_app(&fx.storage, &fx.record, "no_prepare");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    let pend = app
        .prepare_rename(project, doc, 1)
        .expect("issue prepare rename");
    let prepared = pend
        .wait(Duration::from_secs(15))
        .expect("prepare result")
        .expect("fallback prepare ok");
    assert_eq!(prepared.placeholder, "hello", "{prepared:?}");
    assert_eq!(
        (prepared.range.start, prepared.range.end),
        (0, 5),
        "{prepared:?}"
    );
    std::thread::sleep(Duration::from_millis(250));
    assert!(
        !read_record(&fx.record).contains("frame method=prepareRename"),
        "server prepare must not be called without the capability: {}",
        read_record(&fx.record)
    );

    let pend = app
        .prepare_rename(project, doc, 5)
        .expect("issue prepare on whitespace");
    let err = pend
        .wait(Duration::from_secs(15))
        .expect("whitespace prepare result")
        .expect_err("no word at cursor must fail");
    assert_eq!(err.code, ErrorCode::Unsupported, "{err:?}");
}

#[test]
fn w32_g17_prepare_rename_stale_after_edit() {
    let fx = make_fixture("w32-g17-stale-");
    let path = write_file(&fx.root, "main.rs", "hello world\n");
    let app = mock_app(&fx.storage, &fx.record, "delay_prepare");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    let pend = app
        .prepare_rename(project, doc, 1)
        .expect("issue prepare rename");
    app.document_edited(doc, "changed text\n")
        .expect("edit bumps revision");
    let err = pend
        .wait(Duration::from_secs(15))
        .expect("stale prepare result")
        .expect_err("stale prepare must be cancelled");
    assert_eq!(err.code, ErrorCode::Cancelled, "{err:?}");
}

#[test]
fn w32_g17_prepare_rename_untrusted_permission() {
    let fx = make_fixture("w32-g17-perm-");
    let path = write_file(&fx.root, "main.rs", "hello world\n");
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open untrusted");
    let doc = app.open_document(project, &path).expect("open doc");
    let err = app
        .prepare_rename(project, doc, 1)
        .expect_err("untrusted prepare must fail at issue");
    assert_eq!(err.code, ErrorCode::Permission, "{err:?}");
}

#[test]
fn w32_g17_rename_dry_run_preview_then_apply() {
    let fx = make_fixture("w32-g17-dry-");
    let main_path = write_file(&fx.root, "main.rs", "alpha beta\nalpha\n");
    let lib_path = write_file(&fx.root, "lib.rs", "alpha\n");
    let app = mock_app(&fx.storage, &fx.record, "rename_multi");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &main_path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    let rev_before = app.document(doc).expect("info").revision;

    let pend = app
        .rename_symbol_with_opts(
            doc,
            LineCol::new(0, 1),
            "gamma",
            RenameOpts { dry_run: true },
        )
        .expect("issue dry-run rename");
    let outcome = pend
        .wait(Duration::from_secs(15))
        .expect("dry-run result")
        .expect("dry-run ok");
    assert_eq!(outcome, RenameOutcome::Preview { count: 2 }, "{outcome:?}");
    assert_eq!(
        app.document_text(doc).expect("text"),
        "alpha beta\nalpha\n",
        "dry-run leaves text untouched"
    );
    assert_eq!(
        app.document(doc).expect("info").revision,
        rev_before,
        "dry-run keeps revision"
    );
    assert_eq!(
        std::fs::read_to_string(&lib_path).expect("lib"),
        "alpha\n",
        "dry-run leaves closed files untouched"
    );

    let pend2 = app
        .rename_symbol_with_opts(
            doc,
            LineCol::new(0, 1),
            "gamma",
            RenameOpts { dry_run: true },
        )
        .expect("issue dry-run rename again");
    match wait_completed(&app, pend2.id(), Duration::from_secs(15)) {
        CompletedResult::RenamePreview { count } => assert_eq!(count, 2),
        other => panic!("expected RenamePreview, got {other:?}"),
    }

    let pend3 = app
        .rename_symbol(doc, LineCol::new(0, 1), "gamma")
        .expect("issue applying rename");
    let report = pend3
        .wait(Duration::from_secs(15))
        .expect("apply result")
        .expect("apply ok");
    assert!(report.edits_applied >= 1, "{report:?}");
    assert_eq!(
        app.document_text(doc).expect("text"),
        "gammalpha beta\nalpha\n"
    );
    assert_eq!(
        std::fs::read_to_string(&lib_path).expect("lib"),
        "gammalpha\n"
    );
}

#[test]
fn w32_g17_rename_dry_run_stale_after_edit() {
    let fx = make_fixture("w32-g17-rstale-");
    let path = write_file(&fx.root, "main.rs", "alpha beta\n");
    let app = mock_app(&fx.storage, &fx.record, "delay_rename");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    let pend = app
        .rename_symbol_with_opts(
            doc,
            LineCol::new(0, 1),
            "gamma",
            RenameOpts { dry_run: true },
        )
        .expect("issue dry-run rename");
    app.document_edited(doc, "edited text\n")
        .expect("edit bumps revision");
    let req = pend.id();
    let _ = collect_until(
        &app,
        Duration::from_secs(15),
        "StaleDropped stale dry-run",
        |ev| matches!(ev, AppEvent::StaleDropped { request, .. } if *request == req),
    );
    let err = pend
        .wait(Duration::from_secs(15))
        .expect("stale dry-run result")
        .expect_err("stale dry-run must fail");
    assert!(
        matches!(err.code, ErrorCode::Cancelled | ErrorCode::Conflict),
        "{err:?}"
    );
    assert_eq!(
        app.document_text(doc).expect("text"),
        "edited text\n",
        "stale dry-run applies nothing"
    );
}

#[test]
fn w32_g18_completion_additional_edits_and_incomplete() {
    let fx = make_fixture("w32-g18-");
    let path = write_file(&fx.root, "main.rs", "abcdef\n");
    let app = mock_app(&fx.storage, &fx.record, "completion_fidelity");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    let pend = app
        .completion(doc, LineCol::new(0, 3))
        .expect("issue completion");
    let out = pend
        .wait(Duration::from_secs(15))
        .expect("completion result")
        .expect("completion ok");
    assert!(out.is_incomplete, "list isIncomplete carried: {out:?}");
    assert_eq!(out.items.len(), 1, "{out:?}");
    let item = &out.items[0];
    assert_eq!(item.label.as_ref(), "mock_item");
    assert_eq!(item.kind, Some(6));
    assert_eq!(item.detail.as_deref(), Some("mock detail"));
    assert_eq!(item.additional_text_edits.len(), 1, "{item:?}");
    let edit = &item.additional_text_edits[0];
    assert_eq!(edit.start_utf16, 0, "{edit:?}");
    assert_eq!(edit.end_utf16, 1, "{edit:?}");
    assert_eq!(edit.new_text.as_ref(), "imported", "{edit:?}");

    let pend2 = app
        .completion(doc, LineCol::new(0, 3))
        .expect("issue completion again");
    match wait_completed(&app, pend2.id(), Duration::from_secs(15)) {
        CompletedResult::Completion {
            items,
            is_incomplete,
        } => {
            assert!(is_incomplete, "Completed carries is_incomplete");
            assert_eq!(items.len(), 1, "{items:?}");
            assert_eq!(items[0].additional_text_edits.len(), 1, "{items:?}");
        }
        other => panic!("expected Completion, got {other:?}"),
    }
}

#[test]
fn w32_g18_completion_bad_edit_dropped_and_array_complete() {
    let fx = make_fixture("w32-g18-bad-");
    let path = write_file(&fx.root, "main.rs", "abcdef\n");
    let app = mock_app(&fx.storage, &fx.record, "completion_bad_edit");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    let pend = app
        .completion(doc, LineCol::new(0, 3))
        .expect("issue completion");
    let out = pend
        .wait(Duration::from_secs(15))
        .expect("completion result")
        .expect("completion ok");
    assert!(!out.is_incomplete, "{out:?}");
    assert_eq!(
        out.items.len(),
        1,
        "item kept when its edit is unconvertible: {out:?}"
    );
    assert!(
        out.items[0].additional_text_edits.is_empty(),
        "out-of-bounds edit dropped: {:?}",
        out.items[0]
    );
}

fn collect_streamed(
    app: &App,
    handle: SearchHandle,
    timeout: Duration,
) -> Vec<scode_search::FileMatch> {
    let deadline = Instant::now() + timeout;
    let mut rows = Vec::new();
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        for ev in &batch {
            if let AppEvent::SearchRows {
                handle: h,
                rows: r,
                done,
            } = ev
                && *h == handle
            {
                rows.extend(r.iter().cloned());
                if *done {
                    return rows;
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out collecting streamed rows for {handle:?}"
        );
    }
}

fn write_corpus(root: &Path, files: usize, lines: usize) {
    for i in 0..files {
        let mut content = String::new();
        for j in 0..lines {
            content.push_str(&format!("line {j} needle here\n"));
        }
        write_file(root, &format!("f{i:03}.txt"), &content);
    }
}

#[test]
fn w32_g19_streamed_matches_batch_exactly() {
    let fx = make_fixture("w32-g19-");
    write_corpus(&fx.root, 60, 50);
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open project");
    wait_index_complete(&app, project);
    let query = TextQuery {
        pattern: "needle".to_string(),
        ..TextQuery::default()
    };
    let batch = app
        .search_workspace(project, &query, CancelToken::new())
        .expect("batch search");
    assert_eq!(batch.matches.len(), 3000, "batch corpus size");
    let handle = app
        .search_workspace_streamed(project, &query)
        .expect("issue streamed");
    let rows = collect_streamed(&app, handle, Duration::from_secs(60));
    assert_eq!(
        rows, batch.matches,
        "stream concatenation equals batch order and fields"
    );
    assert!(!app.cancel_search(handle), "handle forgotten after done");

    let bad = TextQuery {
        pattern: String::new(),
        ..TextQuery::default()
    };
    let err = app
        .search_workspace_streamed(project, &bad)
        .expect_err("empty pattern must fail at issue");
    assert_eq!(err.code, ErrorCode::Parse, "{err:?}");
    let err = app
        .search_workspace_streamed(ProjectHandle::new(9999), &query)
        .expect_err("unknown project must fail");
    assert_eq!(err.code, ErrorCode::NotFound, "{err:?}");
    assert!(
        !app.cancel_search(SearchHandle::new(9999)),
        "unknown handle cancel is false"
    );
}

#[test]
fn w32_g19_streamed_cancel_stops_rows() {
    let fx = make_fixture("w32-g19-cancel-");
    write_corpus(&fx.root, 600, 50);
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open project");
    wait_index_complete(&app, project);
    let query = TextQuery {
        pattern: "needle".to_string(),
        ..TextQuery::default()
    };
    let handle = app
        .search_workspace_streamed(project, &query)
        .expect("issue streamed");
    assert!(app.cancel_search(handle), "live handle cancels");
    assert!(
        app.cancel_search(handle),
        "cancel is idempotent before done drains"
    );
    let rows = collect_streamed(&app, handle, Duration::from_secs(60));
    assert!(
        rows.len() < 30_000,
        "cancel stops row production (got {} of 30000)",
        rows.len()
    );
    assert!(!app.cancel_search(handle), "handle forgotten after done");
}

#[test]
fn w32_g20_open_document_read_only_outside_root() {
    let fx = make_fixture("w32-g20-");
    let outside = write_file(
        fx.root.parent().expect("tempdir parent"),
        "outside.txt",
        "outside\n",
    );
    let clean = write_file(
        fx.root.parent().expect("tempdir parent"),
        "clean.txt",
        "clean v1\n",
    );
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open project");
    let doc = app
        .open_document_read_only(&outside)
        .expect("open read-only outside root");
    let info = app.document(doc).expect("info");
    assert!(info.read_only, "info marks read-only: {info:?}");

    app.document_edited(doc, "changed outside\n")
        .expect("buffer edit allowed");
    let err = app
        .save_document(doc)
        .expect_err("read-only save must fail");
    assert_eq!(err.code, ErrorCode::Permission, "{err:?}");
    assert_eq!(
        std::fs::read_to_string(&outside).expect("outside"),
        "outside\n",
        "disk untouched"
    );

    let err = app
        .completion(doc, LineCol::new(0, 1))
        .expect_err("no LSP for read-only detached doc");
    assert_eq!(err.code, ErrorCode::Permission, "{err:?}");

    let clean_doc = app
        .open_document_read_only(&clean)
        .expect("open clean read-only");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        std::fs::write(&clean, "clean v2\n").expect("external write");
        let mut seen = false;
        let until = Instant::now() + Duration::from_millis(1200);
        while Instant::now() < until && Instant::now() < deadline {
            let _ = app.poll_events(Duration::from_millis(100));
            if app.document_text(clean_doc).expect("text") == "clean v2\n" {
                seen = true;
                break;
            }
        }
        if seen {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "watcher never delivered the single-file change"
        );
    }
    assert!(
        app.document(clean_doc).expect("info").read_only,
        "read-only survives watcher reload"
    );

    let missing = fx
        .root
        .parent()
        .expect("tempdir parent")
        .join("missing.txt");
    let err = app
        .open_document_read_only(&missing)
        .expect_err("missing read-only path must fail");
    assert_eq!(err.code, ErrorCode::NotFound, "{err:?}");
    let _ = project;
}
