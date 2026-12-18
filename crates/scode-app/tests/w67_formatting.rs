use scode_app::{App, AppConfig, AppEvent, CompletedResult, SettingsPatch, TrustDecision};
use scode_lsp::mock_server::{mock_args, mock_exe, read_record, wait_for_record};
use scode_lsp::router::{Recipe, Recipes};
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
        .unwrap_or_else(|| PathBuf::from("target/w67-formatting-tests"));
    std::fs::create_dir_all(&base).expect("tmp base");
    base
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

fn wait_completed(app: &App, req: scode_proto::RequestId) -> CompletedResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        for ev in app.poll_events(Duration::from_millis(50)) {
            if let AppEvent::Completed(c) = ev
                && c.request == req
            {
                return c.result;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for completion"
        );
    }
}

#[test]
fn w67_format_document_uses_settings_options() {
    let dir = tempfile::Builder::new()
        .prefix("w67-format-")
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&storage).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let record = dir.path().join("record.txt");
    let app = App::new(
        AppConfig::with_storage_root(storage).with_recipes(mock_recipes(&record, "default")),
    )
    .expect("app");
    app.update_settings(SettingsPatch {
        tab_size: Some(2),
        insert_spaces: Some(false),
        ..SettingsPatch::default()
    })
    .expect("settings");
    let p = app
        .open_project(&root, TrustDecision::Trusted)
        .expect("project");
    let doc = app.open_document(p, &root.join("main.rs")).expect("doc");
    let pending = app.format_document(doc).expect("format");
    let req = pending.id();
    match wait_completed(&app, req) {
        CompletedResult::Format(edits) => assert!(!edits.is_empty()),
        other => panic!("unexpected format result: {other:?}"),
    }
    assert!(
        wait_for_record(&record, "method=formatting", Duration::from_secs(10)),
        "formatting frame not recorded"
    );
    let recorded = read_record(&record);
    assert!(
        recorded.contains("tabSize=2 insertSpaces=false"),
        "formatting options did not come from settings: {recorded}"
    );
}
