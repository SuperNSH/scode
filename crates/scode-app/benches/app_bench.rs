//! Divan benchmarks for the W13-app budgets (PRD 100 section 3
//! method: generated fixtures under `$HOME/cache`, release
//! profile, median of divan samples).
//!
//! When spawned as the mock LSP (`SCODE_MOCK_LSP` set), this
//! binary runs the mock server instead of divan (the recipe
//! points back at `current_exe`).

use scode_app::{
    App, AppConfig, AppEvent, DirtyPolicy, DocHandle, FindCase, FindQuery, ListOpts, OpenOpts,
    ProjectHandle, SearchHandle, SettingsPatch, TabState, TrustDecision, TrustState,
};
use scode_lsp::mock_server::{mock_args, mock_exe};
use scode_lsp::router::{Recipe, Recipes};
use scode_proto::LineCol;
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
    let deadline = Instant::now() + Duration::from_secs(60);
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
            // W15: watchers/index now install on a background
            // thread (M6), so first rows arrive after install
            // + scan start rather than during open_project;
            // 15s deadline absorbs loaded-machine variance
            // (direct open->first-rows timing lives in the
            // W15 measure harness, not this bench).
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                let batch = app.poll_events(Duration::from_millis(5));
                if batch
                    .iter()
                    .any(|ev| matches!(ev, AppEvent::IndexReady { .. }))
                {
                    break;
                }
                assert!(Instant::now() < deadline, "no IndexReady within 15s");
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

/// W15 L11: bench state lives in divan inputs (dropped on the
/// bench thread at bench end), never in `thread_local` —
/// TLS-held `App`s were dropped at thread exit and printed
/// tokio park/TLS panics.
fn make_edit_state() -> EditState {
    let root = bench_root("edit1mb");
    let base = text_1mb();
    std::fs::write(root.join("big.rs"), &base).expect("write 1mb rs");
    let storage = bench_storage("edit1mb");
    let record = storage.join("mock-record.txt");
    let app = App::new(AppConfig::with_storage_root(storage).with_recipes(mock_recipes(&record)))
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
}

#[divan::bench]
fn edit_echo_overhead_1mb(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_edit_state)
        .bench_local_refs(|s: &mut EditState| {
            s.toggle = !s.toggle;
            let value = &s.variants[usize::from(s.toggle)];
            let delta = s.app.document_edited(s.doc, value).expect("echo edit");
            delta.is_some()
        });
}

#[divan::bench]
fn save_document_1mb(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_edit_state)
        .bench_local_refs(|s: &mut EditState| {
            s.toggle = !s.toggle;
            let value = s.variants[usize::from(s.toggle)].clone();
            s.app.document_edited(s.doc, &value).expect("edit");
            let rep = s.app.save_document(s.doc).expect("save 1mb");
            rep.bytes_written
        });
}

struct QuickState {
    app: App,
    project: ProjectHandle,
}

fn make_quick_state() -> QuickState {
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
}

#[divan::bench]
fn quick_open_100k(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_quick_state)
        .bench_local_refs(|state: &mut QuickState| {
            state
                .app
                .quick_open(state.project, "main rs", 20)
                .expect("quick_open")
                .len()
        });
}

struct FindState {
    app: App,
    doc: DocHandle,
    query: FindQuery,
}

fn make_find_state() -> FindState {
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
}

#[divan::bench]
fn find_in_document_1mb_regex(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_find_state)
        .bench_local_refs(|state: &mut FindState| {
            state
                .app
                .find_in_document(state.doc, &state.query)
                .expect("find")
                .len()
        });
}

struct FacadeState {
    app: App,
    doc: DocHandle,
}

fn make_facade_state() -> FacadeState {
    let root = bench_root("facade");
    std::fs::write(root.join("main.rs"), "fn main() {}\n").expect("write main");
    let storage = bench_storage("facade");
    let record = storage.join("mock-record.txt");
    let app = App::new(AppConfig::with_storage_root(storage).with_recipes(mock_recipes(&record)))
        .expect("app");
    let project = app
        .open_project(&root, TrustDecision::Trusted)
        .expect("open");
    let doc = app
        .open_document(project, &root.join("main.rs"))
        .expect("open doc");
    wait_diagnostics(&app, doc);
    FacadeState { app, doc }
}

#[divan::bench]
fn facade_roundtrip_completion(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_facade_state)
        .bench_local_refs(|state: &mut FacadeState| {
            let pend = state
                .app
                .completion(state.doc, LineCol::new(0, 3))
                .expect("completion issue");
            let n = pend
                .wait(Duration::from_secs(10))
                .expect("completion result")
                .map(|v| v.items.len())
                .unwrap_or(0);
            // Drain the Completed event so the hub does not accumulate.
            let _ = state.app.poll_events(Duration::from_millis(1));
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

fn make_typing_state() -> Typing1kState {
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
    let edit_byte =
        u32::try_from(base.find("value = 500").expect("mid marker") + 8).expect("edit offset");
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
    bencher
        .with_inputs(make_typing_state)
        .bench_local_refs(|state: &mut Typing1kState| {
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
            batch.tokens.len()
        });
}

fn text_10k_lines() -> String {
    let mut s = String::with_capacity(512 * 1024);
    for i in 0..10_000 {
        if i % 997 == 0 {
            s.push_str(&format!(
                "fn function_{i}() {{}} // \u{4e2d}\u{6587} \u{1f600} needle\n"
            ));
        } else {
            s.push_str(&format!(
                "fn function_{i}() -> i32 {{ let value = {i}; value }}\n"
            ));
        }
    }
    s
}

struct ConvState {
    app: App,
    project: ProjectHandle,
    doc: DocHandle,
    mid_byte: u32,
    mid_utf16: u32,
    mid_line: scode_proto::LineCol,
    end_byte: u32,
}

fn make_conv_state() -> ConvState {
    let root = bench_root("w32conv");
    let text = text_10k_lines();
    std::fs::write(root.join("big.txt"), &text).expect("write 10k");
    let storage = bench_storage("w32conv");
    let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
    let project = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("open");
    let doc = app
        .open_document(project, &root.join("big.txt"))
        .expect("open doc");
    let mut mid_byte = 0usize;
    for line in text.lines().take(5000) {
        mid_byte += line.len() + 1;
    }
    let mid_utf16 = u32::try_from(text[..mid_byte].encode_utf16().count()).expect("mid u16");
    ConvState {
        app,
        project,
        doc,
        mid_byte: u32::try_from(mid_byte).expect("mid byte"),
        mid_line: scode_proto::LineCol::new(5000, 0),
        end_byte: u32::try_from(text.len()).expect("end byte"),
        mid_utf16,
    }
}

#[divan::bench]
fn byte_to_utf16_10k_mid(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_conv_state)
        .bench_local_refs(|state: &mut ConvState| {
            state
                .app
                .byte_to_utf16(state.doc, state.mid_byte)
                .expect("byte_to_utf16")
        });
}

#[divan::bench]
fn utf16_to_byte_10k_mid(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_conv_state)
        .bench_local_refs(|state: &mut ConvState| {
            state
                .app
                .utf16_to_byte(state.doc, state.mid_utf16)
                .expect("utf16_to_byte")
        });
}

#[divan::bench]
fn byte_to_line_col_10k_end(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_conv_state)
        .bench_local_refs(|state: &mut ConvState| {
            state
                .app
                .byte_to_line_col(state.doc, state.end_byte)
                .expect("byte_to_line_col")
        });
}

#[divan::bench]
fn line_col_to_utf16_10k(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_conv_state)
        .bench_local_refs(|state: &mut ConvState| {
            state
                .app
                .line_col_to_utf16(state.doc, state.mid_line)
                .expect("line_col_to_utf16")
        });
}

#[divan::bench]
fn set_eol_noop_10k(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_conv_state)
        .bench_local_refs(|state: &mut ConvState| {
            state
                .app
                .set_eol(state.project, state.doc, scode_workspace::Eol::Lf)
                .expect("set_eol")
                .len()
        });
}

#[divan::bench]
fn disk_text_10k(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_conv_state)
        .bench_local_refs(|state: &mut ConvState| {
            state
                .app
                .disk_text(state.project, state.doc)
                .expect("disk_text")
                .len()
        });
}

#[divan::bench]
fn document_info_10k(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_conv_state)
        .bench_local_refs(|state: &mut ConvState| {
            state.app.document(state.doc).expect("document").len_bytes
        });
}

fn ensure_flat_100k() -> PathBuf {
    let root = cache_root().join("bench-flat100k");
    let marker = root.join(".complete-flat100k");
    if marker.exists() {
        return root;
    }
    let _ = std::fs::remove_dir_all(&root);
    let big = root.join("big");
    std::fs::create_dir_all(&big).expect("flat dir");
    for i in 0..100_000u32 {
        std::fs::write(big.join(format!("f{i:06}.txt")), b"x").expect("flat file");
    }
    std::fs::write(&marker, "100000\n").expect("marker");
    root
}

struct ListState {
    app: App,
    project: ProjectHandle,
    path: PathBuf,
}

fn make_list_state() -> ListState {
    let root = ensure_flat_100k();
    let storage = bench_storage("w32list");
    let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
    let project = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("open");
    let deadline = Instant::now() + Duration::from_secs(60);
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
    ListState {
        app,
        project,
        path: PathBuf::from("big"),
    }
}

#[divan::bench]
fn list_dir_flat_100k(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_list_state)
        .bench_local_refs(|state: &mut ListState| {
            state
                .app
                .list_dir(
                    state.project,
                    &state.path,
                    &ListOpts {
                        show_hidden: true,
                        use_ignore_rules: false,
                    },
                )
                .expect("list_dir")
                .len()
        });
}

struct TabBenchState {
    app: App,
    project: ProjectHandle,
    doc: DocHandle,
}

fn make_tab_bench_state() -> TabBenchState {
    let root = bench_root("w32tab");
    std::fs::write(root.join("a.txt"), "one\ntwo\n").expect("tab file");
    let storage = bench_storage("w32tab");
    let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
    let project = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("open");
    let doc = app
        .open_document(project, &root.join("a.txt"))
        .expect("open doc");
    TabBenchState { app, project, doc }
}

#[divan::bench]
fn tab_state_set_get(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_tab_bench_state)
        .bench_local_refs(|state: &mut TabBenchState| {
            let tab = TabState {
                cursor: Some(scode_proto::LineCol::new(1, 2)),
                anchor: None,
                scroll_top: Some(3.5),
                language_override: Some("rust".to_string()),
                preview: false,
            };
            state
                .app
                .set_tab_state(state.project, state.doc, tab)
                .expect("set_tab_state");
            state.app.tab_state(state.doc).expect("tab_state").preview
        });
}

#[divan::bench]
fn trust_state_nested(bencher: divan::Bencher) {
    bencher
        .with_inputs(|| {
            let root = bench_root("w32trust");
            let nested = root.join("a/b/c/d");
            std::fs::create_dir_all(&nested).expect("nested");
            let storage = bench_storage("w32trust");
            let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
            app.trust(&root, false).expect("trust");
            (app, nested)
        })
        .bench_local_refs(|(app, nested): &mut (App, PathBuf)| {
            matches!(app.trust_state(nested), TrustState::Trusted { .. })
        });
}

#[divan::bench]
fn recent_projects_list(bencher: divan::Bencher) {
    bencher
        .with_inputs(|| {
            let root = bench_root("w32recent");
            let storage = bench_storage("w32recent");
            let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
            let project = app
                .open_project(&root, TrustDecision::Untrusted)
                .expect("open");
            (app, project)
        })
        .bench_local_refs(|(app, _project): &mut (App, ProjectHandle)| app.recent_projects().len());
}

#[divan::bench]
fn open_binary_refused(bencher: divan::Bencher) {
    bencher
        .with_inputs(|| {
            let root = bench_root("w32bin");
            std::fs::write(root.join("b.bin"), b"\x00abc\n").expect("bin file");
            let storage = bench_storage("w32bin");
            let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
            let project = app
                .open_project(&root, TrustDecision::Untrusted)
                .expect("open");
            (app, project)
        })
        .bench_local_refs(|(app, project): &mut (App, ProjectHandle)| {
            app.open_document_with(
                *project,
                &bench_root("w32bin").join("b.bin"),
                &OpenOpts {
                    allow_binary: false,
                    ..OpenOpts::default()
                },
            )
            .map_or(0, |_| 1)
        });
}

#[divan::bench]
fn set_window_layout_small(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_tab_bench_state)
        .bench_local_refs(|state: &mut TabBenchState| {
            state
                .app
                .set_window_layout(state.project, "{\"sidebar\":320}".to_string())
                .is_ok()
        });
}
struct W32BenchState {
    app: App,
    project: ProjectHandle,
    doc: DocHandle,
    search: SearchHandle,
    outside: Vec<PathBuf>,
    next_outside: usize,
    toggle: bool,
}

fn make_w32_bench_state() -> W32BenchState {
    let root = bench_root("w32intel");
    let text = text_10k_lines();
    std::fs::write(root.join("big.txt"), &text).expect("write 10k");
    let storage = bench_storage("w32intel");
    let app = App::new(AppConfig::with_storage_root(storage)).expect("app");
    let project = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("open");
    let doc = app
        .open_document(project, &root.join("big.txt"))
        .expect("open doc");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        if batch
            .iter()
            .any(|ev| matches!(ev, AppEvent::IndexReady { complete: true, .. }))
        {
            break;
        }
        assert!(Instant::now() < deadline, "bench setup: index never ready");
    }
    let search = app
        .search_workspace_streamed(
            project,
            &scode_search::TextQuery {
                pattern: "function_1".to_string(),
                ..scode_search::TextQuery::default()
            },
        )
        .expect("streamed search");
    let outside_dir = cache_root().join("w32-outside");
    std::fs::create_dir_all(&outside_dir).expect("outside dir");
    let mut outside = Vec::new();
    for i in 0..64 {
        let path = outside_dir.join(format!("ro{i}.txt"));
        std::fs::write(&path, &text).expect("write outside copy");
        outside.push(path);
    }
    W32BenchState {
        app,
        project,
        doc,
        search,
        outside,
        next_outside: 0,
        toggle: false,
    }
}

#[divan::bench]
fn w32_settings_get(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_w32_bench_state)
        .bench_local_refs(|state: &mut W32BenchState| state.app.settings().tab_size);
}

#[divan::bench]
fn w32_update_settings(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_w32_bench_state)
        .bench_local_refs(|state: &mut W32BenchState| {
            state.toggle = !state.toggle;
            let tab_size = if state.toggle { 2 } else { 3 };
            state
                .app
                .update_settings(SettingsPatch {
                    tab_size: Some(tab_size),
                    ..SettingsPatch::default()
                })
                .expect("update_settings");
            true
        });
}

#[divan::bench]
fn w32_lsp_recipes(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_w32_bench_state)
        .bench_local_refs(|state: &mut W32BenchState| {
            state
                .app
                .lsp_recipes(state.project)
                .expect("lsp_recipes")
                .len()
        });
}

#[divan::bench]
fn w32_set_language_10k(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_w32_bench_state)
        .bench_local_refs(|state: &mut W32BenchState| {
            state.toggle = !state.toggle;
            let lang = if state.toggle { "rust" } else { "plaintext" };
            state
                .app
                .set_language(state.project, state.doc, lang)
                .expect("set_language");
            true
        });
}

#[divan::bench]
fn w32_cancel_search(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_w32_bench_state)
        .bench_local_refs(|state: &mut W32BenchState| state.app.cancel_search(state.search));
}

#[divan::bench]
fn w32_open_read_only_10k(bencher: divan::Bencher) {
    bencher
        .with_inputs(make_w32_bench_state)
        .bench_local_refs(|state: &mut W32BenchState| {
            if state.next_outside >= state.outside.len() {
                return state.next_outside;
            }
            let path = state.outside[state.next_outside].clone();
            state.next_outside += 1;
            let started = Instant::now();
            let _doc = state
                .app
                .open_document_read_only(&path)
                .expect("open read only");
            eprintln!("w32_open_read_only fresh {:?}", started.elapsed());
            state.next_outside
        });
}
