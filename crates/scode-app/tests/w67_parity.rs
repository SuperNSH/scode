use scode_app::{
    App, AppConfig, AppEvent, CompletedResult, DirtyPolicy, DocHandle, LargeFileMode, OpenOpts,
    ProjectHandle, TrustDecision,
};
use scode_lsp::features::{DiagnosticTagOut, RelatedInformationOut};
use scode_lsp::mock_server::{mock_args, mock_exe};
use scode_lsp::router::{Recipe, Recipes};
use scode_proto::{ByteRange, ErrorCode, LineCol, Utf16Range};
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
        .unwrap_or_else(|| PathBuf::from("target/w67-parity-tests"));
    std::fs::create_dir_all(&base).expect("tmp base");
    base
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    storage: PathBuf,
    record: PathBuf,
}

fn make_fixture(label: &str) -> Fixture {
    let dir = tempfile::Builder::new()
        .prefix(label)
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    Fixture {
        record: dir.path().join("mock-record.txt"),
        _dir: dir,
        root,
        storage,
    }
}

fn write_file(root: &Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent");
    }
    std::fs::write(&path, content).expect("write");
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

fn mock_app(storage: &Path, record: &Path, script: &str) -> App {
    App::new(
        AppConfig::with_storage_root(storage.to_path_buf())
            .with_recipes(mock_recipes(record, script)),
    )
    .expect("App::new")
}

fn plain_app(storage: &Path) -> App {
    App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("App::new")
}

fn poll_until<F: Fn(&AppEvent) -> bool>(app: &App, timeout: Duration, pred: F) -> Vec<AppEvent> {
    let deadline = Instant::now() + timeout;
    let mut all = Vec::new();
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        if batch.iter().any(&pred) {
            all.extend(batch);
            return all;
        }
        all.extend(batch);
        assert!(Instant::now() < deadline, "timed out; events: {all:?}");
    }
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

fn wait_diagnostics(app: &App, doc: DocHandle) {
    let deadline = Instant::now() + Duration::from_secs(10);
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

#[test]
fn w67_large_file_mode_defaults_opt_in_and_readonly() {
    let fx = make_fixture("w67-large-");
    std::fs::write(
        fx.storage.join("settings.json"),
        "{\"document\":{\"diff_byte_cap\":32,\"large_file_bytes\":64,\"readonly_file_bytes\":4096}}",
    )
    .unwrap();
    let large_src = "fn main() {\n    let value = 1;\n    let other = value + 2;\n    println!(\"{}\", other);\n}\n";
    assert!(large_src.len() > 64 && large_src.len() < 4096);
    let huge_src = format!("fn main() {{\n    let s = \"{}\";\n}}\n", "a".repeat(5000));
    write_file(&fx.root, "large.rs", large_src);
    write_file(&fx.root, "huge.rs", &huge_src);
    let app = mock_app(&fx.storage, &fx.record, "default");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("project");
    let large_path = fx.root.join("large.rs");
    let large = app.open_document(p, &large_path).expect("open large");
    let events = poll_until(
        &app,
        Duration::from_secs(10),
        |ev| matches!(ev, AppEvent::LargeFileMode { doc, .. } if *doc == large),
    );
    let notices = events
        .iter()
        .filter(|ev| matches!(ev, AppEvent::LargeFileMode { doc, .. } if *doc == large))
        .count();
    assert_eq!(notices, 1, "warning event must fire once: {events:?}");
    assert!(
        events.iter().any(|ev| matches!(
            ev,
            AppEvent::LargeFileMode {
                doc,
                mode: LargeFileMode::Large,
                syntax_disabled: true,
                lsp_disabled: true,
            } if *doc == large
        )),
        "large file event fields: {events:?}"
    );
    let info = app.document(large).expect("info");
    assert_eq!(info.large_file_mode, LargeFileMode::Large);
    assert!(!info.read_only);
    let batch = app
        .highlight(
            large,
            ByteRange {
                start: 0,
                end: info.len_bytes as u32,
            },
            Duration::from_secs(1),
        )
        .expect("highlight");
    assert!(
        batch.tokens.is_empty(),
        "large file syntax must be off by default"
    );
    let err = app
        .completion(large, LineCol::new(0, 1))
        .expect_err("large file LSP must be off by default");
    assert_eq!(err.code, ErrorCode::Unsupported, "{err:?}");
    let edited = format!("{}// edited\n", app.document_text(large).unwrap());
    app.document_edited(large, &edited).expect("edit large");
    app.save_document(large).expect("save large");
    let reopened = app.open_document(p, &large_path).expect("reopen same");
    assert_eq!(reopened, large);
    let extra = app.poll_events(Duration::from_millis(30));
    assert!(
        !extra
            .iter()
            .any(|ev| matches!(ev, AppEvent::LargeFileMode { doc, .. } if *doc == large)),
        "reopening the same handle must not warn again: {extra:?}"
    );
    app.close_document(p, large, DirtyPolicy::SaveAll)
        .expect("close large");
    let large_opt = app
        .open_document_with(
            p,
            &large_path,
            &OpenOpts {
                allow_binary: false,
                allow_large_file: true,
                force_writable: false,
            },
        )
        .expect("open large opt-in");
    let info = app.document(large_opt).expect("opt info");
    assert_eq!(info.large_file_mode, LargeFileMode::Large);
    let batch = app
        .highlight(
            large_opt,
            ByteRange {
                start: 0,
                end: info.len_bytes as u32,
            },
            Duration::from_secs(1),
        )
        .expect("opt highlight");
    assert!(!batch.tokens.is_empty(), "opt-in large file highlights");
    assert!(app.completion(large_opt, LineCol::new(0, 1)).is_ok());
    app.close_document(p, large_opt, DirtyPolicy::Discard)
        .unwrap();

    let huge_path = fx.root.join("huge.rs");
    let huge = app.open_document(p, &huge_path).expect("open huge");
    let info = app.document(huge).expect("huge info");
    assert_eq!(info.large_file_mode, LargeFileMode::ReadOnly);
    assert!(info.read_only, "over readonly threshold opens read-only");
    let edited = format!("{}// edited\n", app.document_text(huge).unwrap());
    app.document_edited(huge, &edited)
        .expect("edit huge buffer");
    let err = app.save_document(huge).expect_err("read-only save refused");
    assert_eq!(err.code, ErrorCode::Permission, "{err:?}");
    app.close_document(p, huge, DirtyPolicy::Discard).unwrap();
    let forced = app
        .open_document_with(
            p,
            &huge_path,
            &OpenOpts {
                allow_binary: false,
                allow_large_file: false,
                force_writable: true,
            },
        )
        .expect("open huge forced");
    let info = app.document(forced).expect("forced info");
    assert_eq!(info.large_file_mode, LargeFileMode::ReadOnly);
    assert!(!info.read_only, "explicit override makes it writable");
    let edited = format!("{}// forced\n", app.document_text(forced).unwrap());
    app.document_edited(forced, &edited).unwrap();
    app.save_document(forced).expect("forced save");
}

#[test]
fn w67_uri_to_path_and_allowed_outside_definition() {
    let fx = make_fixture("w67-uri-");
    let main = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = App::new(
        AppConfig::with_storage_root(fx.storage.clone())
            .with_recipes(mock_recipes(&fx.record, "definition_outside"))
            .with_allowed_outside_roots(vec![PathBuf::from("/etc")]),
    )
    .expect("app");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("project");
    let doc = app.open_document(p, &main).expect("doc");
    let pending = app.definition(doc, LineCol::new(0, 0)).expect("definition");
    let req = pending.id();
    let locs = match wait_completed(&app, req) {
        CompletedResult::Definition(locs) => locs,
        other => panic!("unexpected definition result: {other:?}"),
    };
    assert_eq!(
        locs.len(),
        1,
        "allowed outside root must be returned: {locs:?}"
    );
    let path = app.uri_to_path(&locs[0].uri).expect("uri_to_path");
    assert_eq!(path, PathBuf::from("/etc/hostname"));
    let ro = app
        .open_document_read_only(&path)
        .expect("open read-only outside");
    assert!(app.document(ro).expect("info").read_only);
    assert!(app.uri_to_path("not a uri").is_err());
}

#[test]
fn w67_clear_recent_projects_persists() {
    let fx1 = make_fixture("w67-rec1-");
    let fx2 = make_fixture("w67-rec2-");
    let storage = fx1.storage.clone();
    {
        let app = plain_app(&storage);
        app.open_project(&fx1.root, TrustDecision::Untrusted)
            .expect("p1");
        app.open_project(&fx2.root, TrustDecision::Untrusted)
            .expect("p2");
        assert_eq!(app.recent_projects().len(), 2);
        app.clear_recent_projects();
        assert!(app.recent_projects().is_empty());
    }
    let app = plain_app(&storage);
    assert!(app.recent_projects().is_empty(), "clear must persist");
}

#[test]
fn w67_lsp_recipe_install_hint() {
    let fx = make_fixture("w67-install-");
    let app = plain_app(&fx.storage);
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("project");
    let rows = app.lsp_recipes(p).expect("recipes");
    let rust = rows
        .iter()
        .find(|r| r.language == "rust")
        .expect("rust row");
    let expected = match std::env::consts::OS {
        "linux" => "rustup component add rust-analyzer",
        "macos" => "brew install rust-analyzer",
        "windows" => "rustup component add rust-analyzer",
        _ => "rustup component add rust-analyzer",
    };
    assert_eq!(rust.install_command.as_deref(), Some(expected), "{rust:?}");
    let fx2 = make_fixture("w67-install-mock-");
    let app2 = mock_app(&fx2.storage, &fx2.record, "default");
    let p2 = app2
        .open_project(&fx2.root, TrustDecision::Trusted)
        .expect("project2");
    let rows2 = app2.lsp_recipes(p2).expect("mock recipes");
    assert_eq!(rows2.len(), 1);
    assert_eq!(rows2[0].install_command, None);
}

#[test]
fn w67_lsp_stderr_ring_is_exposed() {
    let fx = make_fixture("w67-stderr-");
    let main = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "stderr");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("project");
    let doc = app.open_document(p, &main).expect("doc");
    wait_diagnostics(&app, doc);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let lines = app.lsp_stderr(p, "mock").expect("stderr");
        if lines.iter().any(|l| l.contains("mock stderr line")) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "stderr ring never exposed: {lines:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        app.lsp_stderr(p, "no-such-server")
            .expect("unknown server")
            .is_empty()
    );
    let err = app
        .lsp_stderr(ProjectHandle::new(9999), "mock")
        .expect_err("unknown project");
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[test]
fn w67_completion_item_fidelity_fields() {
    let fx = make_fixture("w67-completion-");
    let main = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "completion_fidelity");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("project");
    let doc = app.open_document(p, &main).expect("doc");
    let pending = app.completion(doc, LineCol::new(0, 2)).expect("completion");
    let req = pending.id();
    let (items, incomplete) = match wait_completed(&app, req) {
        CompletedResult::Completion {
            items,
            is_incomplete,
        } => (items, is_incomplete),
        other => panic!("unexpected completion: {other:?}"),
    };
    assert!(incomplete);
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(item.label.as_ref(), "mock_item");
    assert_eq!(item.kind, Some(6));
    assert_eq!(item.insert_text.as_deref(), Some("mock_insert"));
    assert_eq!(item.filter_text.as_deref(), Some("mock_filter"));
    assert_eq!(item.sort_text.as_deref(), Some("9"));
    assert_eq!(
        item.range,
        Some(Utf16Range { start: 0, end: 4 }),
        "range from textEdit must be UTF-16 offsets"
    );
}

#[test]
fn w67_diagnostics_tags_and_related_information() {
    let fx = make_fixture("w67-diag-");
    let main = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "diagnostics_rich");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("project");
    let doc = app.open_document(p, &main).expect("doc");
    wait_diagnostics(&app, doc);
    let diags = app.diagnostics(doc);
    let d = diags.first().expect("diagnostic");
    assert_eq!(
        d.tags,
        vec![DiagnosticTagOut::Unnecessary, DiagnosticTagOut::Deprecated],
        "{d:?}"
    );
    assert_eq!(d.related.len(), 1, "{d:?}");
    let rel: &RelatedInformationOut = &d.related[0];
    assert!(rel.uri.ends_with("/related.rs"), "{rel:?}");
    assert_eq!(rel.range.start.line, 0);
    assert_eq!(rel.range.start.column_utf16, 0);
    assert_eq!(rel.range.end.line, 0);
    assert_eq!(rel.range.end.column_utf16, 2);
    assert_eq!(rel.message, "see related");
}

#[test]
fn w67_references_capped_at_10k() {
    let fx = make_fixture("w67-refs-");
    let main = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "many_references");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("project");
    let doc = app.open_document(p, &main).expect("doc");
    let pending = app.references(doc, LineCol::new(0, 0)).expect("references");
    let req = pending.id();
    let locs = match wait_completed(&app, req) {
        CompletedResult::References(locs) => locs,
        other => panic!("unexpected references result: {other:?}"),
    };
    assert_eq!(locs.len(), 10_000, "references must cap at 10k");
}

#[test]
fn w67_format_empty_reports_empty_edits() {
    let fx = make_fixture("w67-format-empty-");
    let main = write_file(&fx.root, "main.rs", "fn main() {}\n");
    let app = mock_app(&fx.storage, &fx.record, "format_empty");
    let p = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("project");
    let doc = app.open_document(p, &main).expect("doc");
    let pending = app.format_document(doc).expect("format");
    let req = pending.id();
    match wait_completed(&app, req) {
        CompletedResult::Format(edits) => assert!(edits.is_empty(), "{edits:?}"),
        other => panic!("unexpected format result: {other:?}"),
    }
}

#[test]
fn w67_quick_open_results_capped_at_50() {
    let fx = make_fixture("w67-quick-cap-");
    for i in 0..60 {
        write_file(&fx.root, &format!("f{i:03}.rs"), "fn main() {}\n");
    }
    let app = plain_app(&fx.storage);
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("project");
    poll_until(
        &app,
        Duration::from_secs(20),
        |ev| matches!(ev, AppEvent::IndexReady { project, complete: true, .. } if *project == p),
    );
    let hits = app.quick_open(p, "f", 100).expect("quick_open");
    assert!(!hits.is_empty(), "expected quick-open hits");
    assert!(
        hits.len() <= 50,
        "quick open must cap at 50: {}",
        hits.len()
    );
}
