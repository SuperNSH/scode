//! Real `rust-analyzer` test (ignored by default, brief test 8):
//! open a tiny fixture crate, first diagnostics within 3 s, and
//! `definition` works. Run explicitly:
//!   cargo test -p scode-app --test real_server -- --ignored

use scode_app::{App, AppConfig, AppEvent, CompletedResult, DirtyPolicy, TrustDecision};
use scode_proto::LineCol;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[test]
#[ignore = "real rust-analyzer server; run with --ignored"]
fn real_rust_analyzer_diagnostics_and_definition() {
    let home = std::env::var("HOME").unwrap_or_default();
    let base = PathBuf::from(format!("{home}/cache/w13-app-fixture"));
    let src_dir = base.join("src");
    std::fs::create_dir_all(&src_dir).expect("fixture src dir");
    let cargo_toml = base.join("Cargo.toml");
    if !cargo_toml.exists() {
        std::fs::write(
            &cargo_toml,
            "[package]\nname = \"w13-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .expect("fixture Cargo.toml");
    }
    let lib_rs = src_dir.join("lib.rs");
    // Deliberate type error so rust-analyzer publishes a diagnostic.
    let fixture_text = "pub fn add(a: i32, b: i32) -> i32 { a + b }\npub fn bad() -> i32 { \"no\" }\npub fn use_add() -> i32 { add(1, 2) }\n";
    std::fs::write(&lib_rs, fixture_text).expect("fixture lib.rs");
    let storage = PathBuf::from(format!("{home}/cache/w13-app-real-storage"));
    std::fs::create_dir_all(&storage).expect("storage dir");
    let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
    let started = Instant::now();
    let project = app
        .open_project(&base, TrustDecision::Trusted)
        .expect("open project");
    let doc = app.open_document(project, &lib_rs).expect("open lib.rs");
    // First diagnostics within the 3 s budget (from open). Wait
    // up to 10 s for arrival so a cold start reports its elapsed
    // time in the assertion below instead of a bare timeout.
    let deadline = started + Duration::from_secs(10);
    let mut first_diag: Option<Duration> = None;
    while Instant::now() < deadline {
        let batch = app.poll_events(Duration::from_millis(50));
        if batch
            .iter()
            .any(|ev| matches!(ev, AppEvent::DiagnosticsUpdated { doc: d, .. } if *d == doc))
        {
            first_diag = Some(started.elapsed());
            break;
        }
        if app.has_diagnostics(doc) || !app.diagnostics(doc).is_empty() {
            first_diag = Some(started.elapsed());
            break;
        }
    }
    let elapsed = first_diag.unwrap_or_else(|| {
        panic!(
            "no diagnostics within 3s; status={:?} diags={:?}",
            app.lsp_status(project),
            app.diagnostics(doc)
        )
    });
    eprintln!("real_server first_diagnostics={elapsed:?}");
    assert!(
        elapsed <= Duration::from_secs(3),
        "first diagnostics {elapsed:?} > 3s"
    );
    // definition on the `add` call site (line 2, after "pub fn use_add() -> i32 { ")
    let col = u32::try_from("pub fn use_add() -> i32 { ".len()).expect("col");
    let pend = app
        .definition(doc, LineCol::new(2, col))
        .expect("definition issue");
    let deadline2 = Instant::now() + Duration::from_secs(15);
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        let mut done: Option<CompletedResult> = None;
        for ev in &batch {
            if let AppEvent::Completed(c) = ev
                && c.request == pend.id()
            {
                done = Some(c.result.clone());
            }
        }
        if let Some(result) = done {
            match result {
                CompletedResult::Definition(locs) => {
                    assert!(!locs.is_empty(), "definition returned no locations");
                    break;
                }
                other => panic!("expected Definition, got {other:?}"),
            }
        }
        assert!(
            Instant::now() < deadline2,
            "definition timed out; status={:?}",
            app.lsp_status(project)
        );
    }
    let _ = app.close_project(project, DirtyPolicy::Discard);
}
