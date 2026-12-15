//! Divan benchmarks for the W13-app budgets (PRD 100 section 3
//! method: generated fixtures under `$HOME/cache`, release
//! profile, median of divan samples).
//!
//! When spawned as the mock LSP (`SCODE_MOCK_LSP` set), this
//! binary runs the mock server instead of divan (the recipe
//! points back at `current_exe`).

use scode_app::{
    App, AppConfig, AppEvent, DirtyPolicy, DocHandle, FindCase, FindQuery, ProjectHandle,
    TrustDecision,
};
use scode_lsp::mock_server::{mock_args, mock_exe};
use scode_lsp::router::{Recipe, Recipes};
use scode_proto::LineCol;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn main() {
    if std::env::var_os("SCODE_MOCK_LSP").is_some() {
        scode_lsp::mock_server::maybe_run_mock_server();
        return;
    }
    divan::main();
}

fn cache_root() -> PathBuf {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() => PathBuf::from(home).join("cache/w13-app-fixtures"),
        _ => PathBuf::from("target/w13-app-bench-fixtures"),
    }
}

const VOCAB: [&str; 10] = [
    "main", "lib", "config", "mod", "util", "parser", "index", "search", "buffer", "token",
];

fn ensure_100k() -> PathBuf {
    let root = cache_root().join("bench-100k");
    let marker = root.join(".complete-100k");
    if marker.exists() {
        return root;
    }
    let _ = std::fs::remove_dir_all(&root);
    for d in 0..100 {
        for m in 0..10 {
            let dir = root.join(format!("pkg{d}/mod{m}"));
            std::fs::create_dir_all(&dir).expect("fixture dir");
            for f in 0..100 {
                let name = format!("{}_module_{f}.rs", VOCAB[f % VOCAB.len()]);
                std::fs::write(dir.join(name), "// fixture\n").expect("fixture file");
            }
        }
    }
    std::fs::write(&marker, "100000\n").expect("marker");
    root
}

fn bench_root(label: &str) -> PathBuf {
    let root = cache_root().join("bench").join(label).join("proj");
    std::fs::create_dir_all(root.join("src")).expect("bench proj dir");
    root
}

fn bench_storage(label: &str) -> PathBuf {
    let storage = cache_root().join("bench").join(label).join("storage");
    std::fs::create_dir_all(&storage).expect("bench storage dir");
    storage
}

fn write_sized(path: &Path, target: usize, line: &dyn Fn(usize) -> String) {
    let mut text = String::with_capacity(target + 64);
    let mut i = 0usize;
    while text.len() < target {
        text.push_str(&line(i));
        i += 1;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent");
    }
    std::fs::write(path, text).expect("write sized fixture");
}

fn mock_recipes(record: &Path) -> Recipes {
    let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), "default".into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into_boxed_str(),
    );
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    recipes
}

fn wait_diagnostics(app: &App, doc: DocHandle) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        let _ = app.poll_events(Duration::from_millis(50));
        if !app.diagnostics(doc).is_empty() {
            return;
        }
    }
    panic!("bench setup: no diagnostics");
}

fn text_1mb() -> String {
    let mut s = String::with_capacity((1 << 20) + 64);
    while s.len() < (1 << 20) {
        s.push_str("fn fixture_line() { let value = 42; } // needle123\n");
    }
    s
}

fn variants(base: &str) -> [String; 2] {
    let mut other = base.to_string();
    let byte = other.as_bytes()[1000];
    let replacement = if byte == b'x' { b'y' } else { b'x' };
    other.replace_range(1000..1001, &(replacement as char).to_string());
    [base.to_string(), other]
}

#[divan::bench]
fn open_project_100k_to_first_rows(bencher: divan::Bencher) {
    bencher
        .with_inputs(|| {
            let root = ensure_100k();
            let storage = bench_storage("open100k");
            let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
            let project = app
                .open_project(&root, TrustDecision::Trusted)
                .expect("open 100k project");
            (app, project)
        })
        .bench_local_refs(|(app, project): &mut (App, ProjectHandle)| {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let batch = app.poll_events(Duration::from_millis(5));
                if batch
                    .iter()
                    .any(|ev| matches!(ev, AppEvent::IndexReady { .. }))
                {
                    break;
                }
                assert!(Instant::now() < deadline, "no IndexReady within 2s");
            }
            app.quick_open(*project, "main rs", 20)
                .expect("quick_open")
                .len()
        });
}

#[divan::bench]
fn open_document_10mb(bencher: divan::Bencher) {
    bencher
        .with_inputs(|| {
            let root = bench_root("open10mb");
            let path = root.join("big.txt");
            let target = 10 * 1024 * 1024;
            let need = std::fs::metadata(&path)
                .map(|m| m.len() as usize)
                .unwrap_or(0)
                < target;
            if need {
                write_sized(&path, target, &|_| {
                    "fixture line of plain text content here\n".to_string()
                });
            }
            let storage = bench_storage("open10mb");
            let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
            let project = app
                .open_project(&root, TrustDecision::Trusted)
                .expect("open");
            (app, project, path)
        })
        .bench_local_refs(|(app, project, path): &mut (App, ProjectHandle, PathBuf)| {
            let doc = app
                .open_document(*project, path.as_path())
                .expect("open 10mb doc");
            let info = app.document(doc).expect("info");
            // Close so reused inputs re-read the file next iteration.
            let _ = app.close_document(*project, doc, DirtyPolicy::Discard);
            info.len_bytes
        });
}

struct EditState {
    app: App,
    doc: DocHandle,
    variants: [String; 2],
    toggle: bool,
}

thread_local! {
    static EDIT_STATE: RefCell<Option<EditState>> = const { RefCell::new(None) };
}

fn edit_state() -> EditState {
    EDIT_STATE.with(|c| {
        if let Some(s) = c.borrow_mut().take() {
            return s;
        }
        let root = bench_root("edit1mb");
        let base = text_1mb();
        std::fs::write(root.join("big.rs"), &base).expect("write 1mb rs");
        let storage = bench_storage("edit1mb");
        let record = storage.join("mock-record.txt");
        let app =
            App::new(AppConfig::with_storage_root(storage).with_recipes(mock_recipes(&record)))
                .expect("app");
        let project = app
            .open_project(&root, TrustDecision::Trusted)
            .expect("open");
        let doc = app
            .open_document(project, &root.join("big.rs"))
            .expect("open doc");
        wait_diagnostics(&app, doc);
        EditState {
            app,
            doc,
            variants: variants(&base),
            toggle: false,
        }
    })
}

fn put_edit_state(s: EditState) {
    EDIT_STATE.with(|c| *c.borrow_mut() = Some(s));
}

#[divan::bench]
fn edit_echo_overhead_1mb(bencher: divan::Bencher) {
    bencher.bench_local(|| {
        let mut s = edit_state();
        s.toggle = !s.toggle;
        let value = &s.variants[usize::from(s.toggle)];
        let delta = s.app.document_edited(s.doc, value).expect("echo edit");
        let changed = delta.is_some();
        put_edit_state(s);
        changed
    });
}

#[divan::bench]
fn save_document_1mb(bencher: divan::Bencher) {
    bencher.bench_local(|| {
        let mut s = edit_state();
        s.toggle = !s.toggle;
        let value = s.variants[usize::from(s.toggle)].clone();
        s.app.document_edited(s.doc, &value).expect("edit");
        let rep = s.app.save_document(s.doc).expect("save 1mb");
        let n = rep.bytes_written;
        put_edit_state(s);
        n
    });
}

struct QuickState {
    app: App,
    project: ProjectHandle,
}

thread_local! {
    static QUICK_STATE: RefCell<Option<QuickState>> = const { RefCell::new(None) };
}

#[divan::bench]
fn quick_open_100k(bencher: divan::Bencher) {
    bencher.bench_local(|| {
        let state = QUICK_STATE.with(|c| {
            c.borrow_mut().take().unwrap_or_else(|| {
                let root = ensure_100k();
                let storage = bench_storage("quick100k");
                let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
                let project = app
                    .open_project(&root, TrustDecision::Trusted)
                    .expect("open");
                let deadline = Instant::now() + Duration::from_secs(30);
                loop {
                    let batch = app.poll_events(Duration::from_millis(50));
                    if batch
                        .iter()
                        .any(|ev| matches!(ev, AppEvent::IndexReady { complete: true, .. }))
                    {
                        break;
                    }
                    assert!(Instant::now() < deadline, "index never complete");
                }
                QuickState { app, project }
            })
        });
        let n = state
            .app
            .quick_open(state.project, "main rs", 20)
            .expect("quick_open")
            .len();
        QUICK_STATE.with(|c| *c.borrow_mut() = Some(state));
        n
    });
}

struct FindState {
    app: App,
    doc: DocHandle,
    query: FindQuery,
}

thread_local! {
    static FIND_STATE: RefCell<Option<FindState>> = const { RefCell::new(None) };
}

#[divan::bench]
fn find_in_document_1mb_regex(bencher: divan::Bencher) {
    bencher.bench_local(|| {
        let state = FIND_STATE.with(|c| {
            c.borrow_mut().take().unwrap_or_else(|| {
                let root = bench_root("find1mb");
                let path = root.join("big.txt");
                write_sized(&path, 1 << 20, &|i| {
                    if i % 100 == 0 {
                        "line with needle12345 here\n".to_string()
                    } else {
                        "filler line of ordinary text content\n".to_string()
                    }
                });
                let storage = bench_storage("find1mb");
                let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
                let project = app
                    .open_project(&root, TrustDecision::Trusted)
                    .expect("open");
                let doc = app.open_document(project, &path).expect("open doc");
                FindState {
                    app,
                    doc,
                    query: FindQuery {
                        pattern: "needle\\d+".to_string(),
                        is_regex: true,
                        case: FindCase::Sensitive,
                        whole_word: false,
                    },
                }
            })
        });
        let n = state
            .app
            .find_in_document(state.doc, &state.query)
            .expect("find")
            .len();
        FIND_STATE.with(|c| *c.borrow_mut() = Some(state));
        n
    });
}

struct FacadeState {
    app: App,
    doc: DocHandle,
}

thread_local! {
    static FACADE_STATE: RefCell<Option<FacadeState>> = const { RefCell::new(None) };
}

#[divan::bench]
fn facade_roundtrip_completion(bencher: divan::Bencher) {
    bencher.bench_local(|| {
        let state = FACADE_STATE.with(|c| {
            c.borrow_mut().take().unwrap_or_else(|| {
                let root = bench_root("facade");
                std::fs::write(root.join("main.rs"), "fn main() {}\n").expect("write main");
                let storage = bench_storage("facade");
                let record = storage.join("mock-record.txt");
                let app = App::new(
                    AppConfig::with_storage_root(storage).with_recipes(mock_recipes(&record)),
                )
                .expect("app");
                let project = app
                    .open_project(&root, TrustDecision::Trusted)
                    .expect("open");
                let doc = app
                    .open_document(project, &root.join("main.rs"))
                    .expect("open doc");
                wait_diagnostics(&app, doc);
                FacadeState { app, doc }
            })
        });
        let pend = state
            .app
            .completion(state.doc, LineCol::new(0, 3))
            .expect("completion issue");
        let n = pend
            .wait(Duration::from_secs(10))
            .expect("completion result")
            .map(|v| v.len())
            .unwrap_or(0);
        // Drain the Completed event so the hub does not accumulate.
        let _ = state.app.poll_events(Duration::from_millis(1));
        FACADE_STATE.with(|c| *c.borrow_mut() = Some(state));
        let _ = DirtyPolicy::Discard;
        n
    });
}
struct Typing1kState {
    app: App,
    doc: DocHandle,
    variants: [String; 2],
    toggle: bool,
    edit_byte: u32,
}

thread_local! {
    static TYPING_1K_STATE: RefCell<Option<Typing1kState>> = const { RefCell::new(None) };
}

fn text_1k_lines() -> String {
    let mut s = String::with_capacity(48 * 1024);
    for i in 0..1000 {
        s.push_str(&format!(
            "fn function_{i}() -> i32 {{ let value = {i}; value }}\n"
        ));
    }
    s
}

/// W14 task 3 bench: one-char edit (document_edited) then a
/// highlight of the edited viewport on a 1k-line file. Before the
/// fix each iteration paid a full reparse; after, one incremental
/// reparse reusing the edited tree. Target (brief): <= 2 ms p95
/// (PRD 050 section 8 incremental budget is <= 8 ms p95); Divan
/// reports medians, so the median is the reported number.
#[divan::bench]
fn highlight_after_typing_1k(bencher: divan::Bencher) {
    bencher.bench_local(|| {
        let mut state = TYPING_1K_STATE.with(|c| {
            c.borrow_mut().take().unwrap_or_else(|| {
                let root = bench_root("typing1k");
                let base = text_1k_lines();
                std::fs::write(root.join("big.rs"), &base).expect("write 1k rs");
                let storage = bench_storage("typing1k");
                let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
                let project = app
                    .open_project(&root, TrustDecision::Untrusted)
                    .expect("open untrusted (syntax only, no LSP spawn)");
                let doc = app
                    .open_document(project, &root.join("big.rs"))
                    .expect("open doc");
                let edit_byte = u32::try_from(base.find("value = 500").expect("mid marker") + 8)
                    .expect("edit offset");
                let mut other = base.clone();
                let at = edit_byte as usize;
                let replacement = if other.as_bytes()[at] == b'a' {
                    "b"
                } else {
                    "a"
                };
                other.replace_range(at..at + 1, replacement);
                Typing1kState {
                    app,
                    doc,
                    variants: [base, other],
                    toggle: false,
                    edit_byte,
                }
            })
        });
        state.toggle = !state.toggle;
        let value = &state.variants[usize::from(state.toggle)];
        state
            .app
            .document_edited(state.doc, value)
            .expect("typing edit");
        let lo = state.edit_byte.saturating_sub(500);
        let batch = state
            .app
            .highlight(
                state.doc,
                scode_proto::ByteRange {
                    start: lo,
                    end: state.edit_byte + 500,
                },
                Duration::from_millis(25),
            )
            .expect("highlight viewport");
        let n = batch.tokens.len();
        TYPING_1K_STATE.with(|c| *c.borrow_mut() = Some(state));
        n
    });
}
