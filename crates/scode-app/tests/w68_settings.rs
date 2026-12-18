use scode_app::{App, AppConfig, AppEvent, SettingOrigin, TrustDecision};
use scode_lsp::mock_server::{mock_args, mock_exe, read_record};
use scode_lsp::router::{Recipe, Recipes};
use scode_proto::{ErrorCode, LineCol};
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
        .unwrap_or_else(|| PathBuf::from("target/w68-settings-tests"));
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

fn mock_recipe(id: &str, record: &Path, script: &str) -> Recipe {
    let mut recipe = Recipe::new(id, &mock_exe().to_string_lossy(), &["rust"]);
    recipe.name = format!("{id} display").into();
    recipe.args = mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), script.into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into_boxed_str(),
    );
    recipe
}

fn mock_recipes(record: &Path, script: &str) -> Recipes {
    let mut recipes = Recipes::empty();
    recipes.upsert(mock_recipe("mock", record, script));
    recipes
}

fn mock_app(storage: &Path, record: &Path, script: &str) -> App {
    let config = AppConfig::with_storage_root(storage.to_path_buf())
        .with_recipes(mock_recipes(record, script));
    App::new(config).expect("App::new")
}

fn app_with_recipes(storage: &Path, recipes: Recipes) -> App {
    let config = AppConfig::with_storage_root(storage.to_path_buf()).with_recipes(recipes);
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
        let batch = app.poll_events(Duration::from_millis(20));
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

fn wait_index_complete(app: &App, project: scode_app::ProjectHandle) {
    let _ = collect_until(app, Duration::from_secs(30), "IndexReady complete", |ev| {
        matches!(
            ev,
            AppEvent::IndexReady {
                project: p,
                complete: true,
                ..
            } if *p == project
        )
    });
}

fn wait_diagnostics(app: &App, doc: scode_app::DocHandle, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let _ = app.poll_events(Duration::from_millis(20));
        if !app.diagnostics(doc).is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for diagnostics; record={:?}",
            ""
        );
    }
}

#[cfg(unix)]
fn write_wrapper_script(path: &Path, args_record: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let exe = mock_exe();
    let body = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexec '{}' mock_server_entry --exact --nocapture --test-threads=1\n",
        args_record.display(),
        exe.display()
    );
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).unwrap();
}

#[test]
fn mock_server_entry() {
    scode_lsp::mock_server::maybe_run_mock_server();
}

#[test]
fn w68_01_workspace_overrides_user_and_compat_order() {
    let fx = make_fixture("w68-01-");
    write_file(
        &fx.root,
        ".vscode/settings.json",
        r#"{"editor":{"tab_size":3}}"#,
    );
    write_file(
        &fx.root,
        ".scode/settings.json",
        r#"{"editor":{"tab_size":8}}"#,
    );
    let user_settings = fx.storage.join("settings.json");
    std::fs::create_dir_all(&fx.storage).unwrap();
    std::fs::write(&user_settings, r#"{"editor":{"tab_size":2}}"#).unwrap();
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open project");
    assert_eq!(
        app.settings().tab_size,
        8,
        "workspace .scode overrides user/compat"
    );
    assert_eq!(
        app.effective_settings().origin("editor.tab_size"),
        SettingOrigin::Workspace
    );
    let _ = project;
}

#[test]
fn w68_02_app_origin_all_layers() {
    let fx = make_fixture("w68-02-");
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open project");
    assert_eq!(
        app.settings_for(project).unwrap().origin("editor.tab_size"),
        SettingOrigin::Default
    );
    std::fs::write(
        fx.storage.join("settings.json"),
        r#"{"editor":{"tab_size":2}}"#,
    )
    .unwrap();
    // user layer reload through synchronous reload trigger (update_settings no-op not allowed); write watcher
    let _ = collect_until(
        &app,
        Duration::from_secs(1),
        "user origin",
        |ev| matches!(ev, AppEvent::SettingsChanged { settings } if settings.tab_size == 2),
    );
    assert_eq!(
        app.settings_for(project).unwrap().origin("editor.tab_size"),
        SettingOrigin::User
    );
    write_file(
        &fx.root,
        ".vscode/settings.json",
        r#"{"editor":{"tab_size":3}}"#,
    );
    let _ = collect_until(
        &app,
        Duration::from_secs(1),
        "compat origin",
        |ev| matches!(ev, AppEvent::SettingsChanged { settings } if settings.tab_size == 3),
    );
    assert_eq!(
        app.settings_for(project).unwrap().origin("editor.tab_size"),
        SettingOrigin::Compat
    );
    write_file(
        &fx.root,
        ".scode/settings.json",
        r#"{"editor":{"tab_size":8}}"#,
    );
    let _ = collect_until(
        &app,
        Duration::from_secs(1),
        "workspace origin",
        |ev| matches!(ev, AppEvent::SettingsChanged { settings } if settings.tab_size == 8),
    );
    assert_eq!(
        app.settings_for(project).unwrap().origin("editor.tab_size"),
        SettingOrigin::Workspace
    );
}

#[test]
fn w68_03_untrusted_ignores_workspace_lsp_command_report_and_trust_applies_it() {
    let fx = make_fixture("w68-03-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "default");
    write_file(
        &fx.root,
        ".scode/settings.json",
        r#"{"lsp":{"rust":{"command":"/bin/sh"}}}"#,
    );
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open untrusted");
    let report = app.settings_report();
    assert!(
        report.ignored_keys.iter().any(|k| k == "lsp.rust.command"),
        "report must list ignored key: {report:?}"
    );
    assert_eq!(
        app.settings_for(project)
            .unwrap()
            .origin("lsp.rust.command"),
        SettingOrigin::Default,
        "ignored key keeps built-in/default"
    );
    assert!(app.lsp_consents(project).unwrap().is_empty());
    let _doc = app
        .open_document(project, &path)
        .expect("open doc untrusted");
    std::thread::sleep(Duration::from_millis(120));
    assert!(
        !fx.record.exists(),
        "untrusted workspace must spawn nothing"
    );
    app.trust(&fx.root, false).expect("trust workspace");
    let report = app.settings_report();
    assert!(report.ignored_keys.is_empty(), "trusted report: {report:?}");
    assert_eq!(
        app.settings_for(project)
            .unwrap()
            .origin("lsp.rust.command"),
        SettingOrigin::Workspace
    );
    let consents = app.lsp_consents(project).unwrap();
    assert!(
        consents
            .iter()
            .any(|c| c.source == SettingOrigin::Workspace && c.command == "/bin/sh"),
        "consent must carry Workspace source: {consents:?}"
    );
    let events = app.poll_events(Duration::from_millis(50));
    assert!(
        events.iter().any(|ev| matches!(
            ev,
            AppEvent::LspConsent { source: SettingOrigin::Workspace, command, .. } if command == "/bin/sh"
        )),
        "consent event missing: {events:?}"
    );
}

#[test]
fn w68_04_watcher_three_files_within_budget() {
    let fx = make_fixture("w68-04-");
    let app = plain_app(&fx.storage);
    let _project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open project");
    let mut max_latency = Duration::ZERO;
    for (target, rel, contents, expected) in [
        (
            fx.storage.join("settings.json"),
            "settings.json",
            r#"{"editor":{"tab_size":2}}"#,
            2u32,
        ),
        (
            fx.root.join(".vscode/settings.json"),
            ".vscode/settings.json",
            r#"{"editor":{"tab_size":3}}"#,
            3u32,
        ),
        (
            fx.root.join(".scode/settings.json"),
            ".scode/settings.json",
            r#"{"editor":{"tab_size":7}}"#,
            7u32,
        ),
    ] {
        let started = Instant::now();
        if target.starts_with(&fx.storage) {
            std::fs::write(&target, contents).unwrap();
        } else {
            write_file(&fx.root, rel, contents);
        }
        let events = collect_until(
            &app,
            Duration::from_secs(1),
            "SettingsChanged",
            |ev| matches!(ev, AppEvent::SettingsChanged { settings } if settings.tab_size == expected),
        );
        let elapsed = started.elapsed();
        max_latency = max_latency.max(elapsed);
        assert!(
            events.iter().any(|ev| matches!(ev, AppEvent::SettingsChanged { settings } if settings.tab_size == expected)),
            "no SettingsChanged: {events:?}"
        );
        assert!(
            elapsed <= Duration::from_secs(1),
            "settings latency {elapsed:?} > 1s"
        );
    }
    eprintln!("W68-04 max settings watched-apply latency: {max_latency:?}");
}

#[cfg(unix)]
#[test]
fn w68_05_workspace_lsp_overrides_reach_server_and_consent() {
    let fx = make_fixture("w68-05-override-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "default");
    let script = fx.root.join("ws-mock.sh");
    let args_record = fx.root.join("ws-args.txt");
    write_wrapper_script(&script, &args_record);
    let settings = serde_json::json!({
        "lsp": {
            "rust": {
                "command": script.to_string_lossy(),
                "args": ["--workspace-arg", "two"],
                "env": {
                    "SCODE_MOCK_LSP": "default",
                    "SCODE_MOCK_RECORD": fx.record.to_string_lossy(),
                    "SCODE_MOCK_ECHO_ENV": "W68_ENV_VALUE",
                    "W68_ENV_VALUE": "from-workspace"
                },
                "initializationOptions": {"w68": true},
                "trace": "verbose"
            }
        }
    });
    write_file(&fx.root, ".scode/settings.json", &settings.to_string());
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let events = app.poll_events(Duration::from_millis(50));
    assert!(
        events.iter().any(|ev| matches!(
            ev,
            AppEvent::LspConsent { project: p, source: SettingOrigin::Workspace, command, .. }
                if *p == project && command == &script.to_string_lossy()
        )),
        "consent event with Workspace source expected: {events:?}"
    );
    let doc = app.open_document(project, &path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    let record = read_record(&fx.record);
    assert!(
        record.contains("frame method=initialize"),
        "record: {record}"
    );
    assert!(
        record.contains("initOptions={\"w68\":true}"),
        "init options missing: {record}"
    );
    assert!(
        record.contains("envval=W68_ENV_VALUE=from-workspace"),
        "env override missing: {record}"
    );
    assert!(
        record.contains("frame method=setTrace value=verbose"),
        "trace missing: {record}"
    );
    let args = std::fs::read_to_string(&args_record).expect("args record");
    assert!(
        args.contains("--workspace-arg"),
        "args override missing: {args}"
    );
    assert!(args.contains("two"), "second args override missing: {args}");
}

#[test]
fn w68_05_disabled_recipe_no_spawn_and_status_item() {
    let fx = make_fixture("w68-05-disabled-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "default");
    write_file(
        &fx.root,
        ".scode/settings.json",
        r#"{"lsp":{"rust":{"disabled":true}}}"#,
    );
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &path).expect("open doc");
    let status = app.lsp_status(project);
    assert!(
        status
            .iter()
            .any(|s| s.server_id.as_ref() == "mock" && s.detail.as_ref() == "disabled"),
        "disabled status item missing: {status:?}"
    );
    let _ = app.poll_events(Duration::from_millis(100));
    std::thread::sleep(Duration::from_millis(120));
    assert!(
        !fx.record.exists(),
        "disabled recipe must not spawn; doc={doc:?}"
    );
}

#[test]
fn w68_05_language_remap_routes_to_other_server() {
    let fx = make_fixture("w68-05-remap-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let record_a = fx.root.join("record-a.txt");
    let record_b = fx.root.join("record-b.txt");
    let mut recipes = Recipes::empty();
    recipes.upsert(mock_recipe("mock-a", &record_a, "default"));
    recipes.upsert(mock_recipe("mock-b", &record_b, "default"));
    let app = app_with_recipes(&fx.storage, recipes);
    write_file(
        &fx.root,
        ".scode/settings.json",
        r#"{"lsp":{"languages":{"rust":"mock-b"}}}"#,
    );
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc = app.open_document(project, &path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    assert!(!record_a.exists(), "unmapped server must not spawn");
    assert!(
        read_record(&record_b).contains("frame method=initialize"),
        "remapped server must spawn: {}",
        read_record(&record_b)
    );
}

#[test]
fn w68_06_user_recipe_directory_replaces_builtin_and_invalid_tolerated() {
    let fx = make_fixture("w68-06-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let lsp_dir = fx.storage.join("lsp");
    std::fs::create_dir_all(&lsp_dir).unwrap();
    let value = serde_json::json!({
        "id": "rust-analyzer",
        "name": "User Rust",
        "languages": ["rust"],
        "command": mock_exe().to_string_lossy(),
        "args": mock_args(),
        "env": {
            "SCODE_MOCK_LSP": "default",
            "SCODE_MOCK_RECORD": fx.record.to_string_lossy()
        }
    });
    std::fs::write(
        lsp_dir.join("rust-analyzer.json"),
        serde_json::to_string(&value).unwrap(),
    )
    .unwrap();
    std::fs::write(lsp_dir.join("bad.json"), "{ not json !!!").unwrap();
    let app = plain_app(&fx.storage);
    let status = app.lsp_recipe_status();
    let bad = status
        .iter()
        .find(|s| s.path.ends_with("bad.json"))
        .expect("bad status row");
    assert!(!bad.ok);
    assert_eq!(bad.error.as_ref().unwrap().code, ErrorCode::Parse);
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let recipes = app.lsp_recipes(project).unwrap();
    assert!(
        recipes.iter().any(|r| r.display_name == "User Rust"),
        "user recipe did not replace builtin: {recipes:?}"
    );
    let doc = app.open_document(project, &path).expect("open doc");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    assert!(read_record(&fx.record).contains("frame method=initialize"));
}

#[test]
fn w68_06_recipe_directory_watcher_reports_invalid_file() {
    let fx = make_fixture("w68-06-watch-");
    let lsp_dir = fx.storage.join("lsp");
    std::fs::create_dir_all(&lsp_dir).unwrap();
    let app = plain_app(&fx.storage);
    let _project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    std::fs::write(lsp_dir.join("dropped-bad.json"), "[]").unwrap();
    let events = collect_until(
        &app,
        Duration::from_secs(2),
        "RecipeError",
        |ev| matches!(ev, AppEvent::RecipeError { path, error } if path.ends_with("dropped-bad.json") && error.code == ErrorCode::Parse),
    );
    assert!(
        events
            .iter()
            .any(|ev| matches!(ev, AppEvent::RecipeError { .. }))
    );
}

#[test]
fn w68_07_reset_setting_workspace_override_reveals_user_and_settings_diff() {
    let fx = make_fixture("w68-07-");
    write_file(&fx.root, "main.rs", "fn main() {}\n");
    std::fs::write(
        fx.storage.join("settings.json"),
        r#"{"editor":{"tab_size":2}}"#,
    )
    .unwrap();
    write_file(
        &fx.root,
        ".scode/settings.json",
        r#"{"editor":{"tab_size":8}}"#,
    );
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open project");
    assert_eq!(
        app.settings_for(project).unwrap().origin("editor.tab_size"),
        SettingOrigin::Workspace
    );
    let _ = app.poll_events(Duration::from_millis(20));
    app.reset_setting("editor.tab_size")
        .expect("reset workspace key");
    let effective = app.settings_for(project).unwrap();
    assert_eq!(effective.origin("editor.tab_size"), SettingOrigin::User);
    assert_eq!(effective.config().editor.tab_size, 2);
    assert_eq!(app.settings().tab_size, 2);
    let ws_json: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fx.root.join(".scode/settings.json")).unwrap(),
    )
    .unwrap();
    assert!(
        ws_json.pointer("/editor/tab_size").is_none(),
        "workspace override deleted: {ws_json}"
    );
    let events = app.poll_events(Duration::from_millis(50));
    assert!(
        events.iter().any(|ev| matches!(
            ev,
            AppEvent::SettingsDiff { diffs }
                if diffs.iter().any(|d| d.key == "editor.tab_size" && d.after_origin == SettingOrigin::User)
        )),
        "SettingsDiff event expected: {events:?}"
    );
    app.reset_setting("editor.tab_size")
        .expect("reset user key");
    let effective = app.settings_for(project).unwrap();
    assert_eq!(effective.origin("editor.tab_size"), SettingOrigin::Default);
    assert_eq!(effective.config().editor.tab_size, 4);
    let user_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fx.storage.join("settings.json")).unwrap())
            .unwrap();
    assert!(
        user_json.pointer("/editor/tab_size").is_none(),
        "user override deleted: {user_json}"
    );
}

#[cfg(unix)]
#[test]
fn w68_08_trust_changes_remerge_layers_and_restart_lsp() {
    let fx = make_fixture("w68-08-");
    let path = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "default");
    let script = fx.root.join("ws-mock.sh");
    let args_record = fx.root.join("ws-args.txt");
    write_wrapper_script(&script, &args_record);
    let settings = serde_json::json!({
        "lsp": {"rust": {
            "command": script.to_string_lossy(),
            "args": ["--trust-marker"],
            "env": {
                "SCODE_MOCK_LSP": "default",
                "SCODE_MOCK_RECORD": fx.record.to_string_lossy()
            }
        }}
    });
    write_file(&fx.root, ".scode/settings.json", &settings.to_string());
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open untrusted");
    let untrusted_cmd = app
        .lsp_effective_recipes(project)
        .unwrap()
        .get("mock")
        .unwrap()
        .command
        .to_string();
    assert_eq!(
        untrusted_cmd,
        mock_exe().to_string_lossy(),
        "untrusted should keep baseline/built-in mock command"
    );
    let doc = app.open_document(project, &path).expect("open doc");
    app.trust(&fx.root, false).expect("grant trust");
    wait_diagnostics(&app, doc, Duration::from_secs(15));
    let record = read_record(&fx.record);
    assert!(
        record.contains("frame method=initialize"),
        "trusted spawn failed: {record}"
    );
    let args = std::fs::read_to_string(&args_record).expect("workspace wrapper args");
    assert!(
        args.contains("--trust-marker"),
        "workspace command not used after trust: {args}"
    );
    assert!(
        app.lsp_effective_recipes(project)
            .unwrap()
            .get("mock")
            .unwrap()
            .command
            .as_ref()
            == script.to_string_lossy(),
        "effective recipe should use workspace command"
    );
    app.revoke_trust(&fx.root).expect("revoke trust");
    assert!(!app.capabilities(&fx.root).lsp, "revoked client must stop");
    assert_eq!(
        app.settings_for(project)
            .unwrap()
            .origin("lsp.rust.command"),
        SettingOrigin::Default,
        "workspace key ignored after revocation"
    );
    assert!(
        app.settings_report()
            .ignored_keys
            .iter()
            .any(|k| k == "lsp.rust.command"),
        "report should list ignored key after revocation"
    );
    let effective_cmd = app
        .lsp_effective_recipes(project)
        .unwrap()
        .get("mock")
        .unwrap()
        .command
        .to_string();
    assert_eq!(
        effective_cmd,
        mock_exe().to_string_lossy(),
        "revoked effective recipe must fall back to built-in/baseline"
    );
    let err = app
        .completion(doc, LineCol::new(0, 3))
        .expect_err("revoked completion must fail");
    assert_eq!(err.code, ErrorCode::Permission, "{err:?}");
    let _ = wait_index_complete;
}

#[test]
#[ignore = "real rust-analyzer server; run with --ignored"]
fn w68_real_rust_analyzer_workspace_args_reach_server() {
    let fx = make_fixture("w68-real-ra-");
    write_file(
        &fx.root,
        "Cargo.toml",
        "[package]\nname = \"w68-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    let path = write_file(
        &fx.root,
        "src/lib.rs",
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\npub fn bad() -> i32 { \"no\" }\n",
    );
    let log = fx.root.join("ra-w68.log");
    let settings = serde_json::json!({
        "lsp": {
            "rust": {
                "args": ["--log-file", log.to_string_lossy(), "--no-log-buffering"]
            }
        }
    });
    write_file(&fx.root, ".scode/settings.json", &settings.to_string());
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted real project");
    assert!(
        app.effective_settings()
            .value_json("lsp.rust.args")
            .is_some(),
        "workspace args setting loaded"
    );
    let doc = app.open_document(project, &path).expect("open lib.rs");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let _ = app.poll_events(Duration::from_millis(50));
        if !app.diagnostics(doc).is_empty() || app.has_diagnostics(doc) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "rust-analyzer never published diagnostics; status={:?}",
            app.lsp_status(project)
        );
    }
    let log_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if std::fs::metadata(&log).is_ok_and(|m| m.len() > 0) {
            break;
        }
        assert!(
            Instant::now() < log_deadline,
            "workspace --log-file arg did not reach real rust-analyzer (log missing {})",
            log.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}
