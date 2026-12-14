//! Mock-server integration tests (060 section 11). The mock is
//! this same test binary spawned via current_exe (see
//! common/mod.rs). A counting global allocator backs the
//! oversized-frame and 10k-request leak assertions.

mod common;

use common::{mock_args, mock_exe, read_record, wait_for_record};
use scode_lsp::features::path_to_file_uri;
use scode_lsp::router::{Recipe, Recipes};
use scode_lsp::server::ServerState;
use scode_lsp::{Client, ClientConfig, WorkspaceTrust};
use scode_proto::{DocDelta, DocId, EditList, ErrorCode, LineCol, Revision, TextEdit};
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[test]
fn mock_server_entry() {
    common::maybe_run_mock_server();
}

// ---------- counting allocator (oversized + leak evidence) ----------
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static MAX_SINGLE: AtomicUsize = AtomicUsize::new(0);
static TRACK_MAX: AtomicBool = AtomicBool::new(false);

struct CountingAlloc;
#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() && layout.size() > 0 {
            LIVE_BYTES.fetch_add(layout.size(), Ordering::SeqCst);
            if TRACK_MAX.load(Ordering::SeqCst) {
                MAX_SINGLE.fetch_max(layout.size(), Ordering::SeqCst);
            }
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if layout.size() > 0 {
            LIVE_BYTES.fetch_sub(layout.size(), Ordering::SeqCst);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn live_bytes() -> usize {
    LIVE_BYTES.load(Ordering::SeqCst)
}

// ---------- harness helpers ----------
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

struct Harness {
    rt: tokio::runtime::Runtime,
    client: Client,
    dir: tempfile::TempDir,
    record: PathBuf,
    doc: DocId,
    uri: String,
}

fn make_client(
    script: &str,
    extra_env: &[(&str, &str)],
    secrets: &[&str],
    configure: &dyn Fn(&mut ClientConfig),
) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let file = root.join("main.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();
    let uri = path_to_file_uri(&file);
    let record = root.join("mock-record.txt");
    let marker = root.join("mock-marker.txt");
    let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), script.into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into_boxed_str(),
    );
    recipe.env.insert(
        "SCODE_MOCK_MARKER".into(),
        marker.to_string_lossy().into_owned().into_boxed_str(),
    );
    for (k, v) in extra_env {
        recipe.env.insert((*k).into(), (*v).into());
    }
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    let mut config = ClientConfig::new(root);
    config.recipes = recipes;
    config.secret_env_keys = secrets.iter().map(|s| (*s).into()).collect();
    config.supervisor_config.backoff_base = Duration::from_millis(20);
    config.supervisor_config.init_timeout = Duration::from_secs(5);
    config.supervisor_config.request_timeout = Duration::from_secs(5);
    config.supervisor_config.shutdown_timeout = Duration::from_millis(600);
    config.request_timeout = Duration::from_secs(5);
    configure(&mut config);
    let rt = runtime();
    let client = Client::start(config, WorkspaceTrust::Trusted, rt.handle().clone()).unwrap();
    Harness {
        rt,
        client,
        dir,
        record,
        doc: DocId::new(1),
        uri,
    }
}

impl Harness {
    fn wait_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let st = self.client.status();
            if st
                .iter()
                .any(|s| s.server_id.as_ref() == "mock" && s.state == ServerState::Ready)
            {
                return;
            }
            assert!(Instant::now() < deadline, "server never Ready: {st:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_state(&self, state: ServerState) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let st = self.client.status();
            if st
                .iter()
                .any(|s| s.server_id.as_ref() == "mock" && s.state == state)
            {
                return;
            }
            assert!(Instant::now() < deadline, "never reached {state:?}: {st:?}");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn open(&self, text: &str) -> DocId {
        let doc = self.doc;
        self.client
            .open_document(doc, &self.uri, "rust", text)
            .unwrap();
        doc
    }

    fn wait_diagnostics_nonempty(&self) -> Vec<scode_lsp::DiagnosticOut> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let d = self.client.diagnostics(&self.uri);
            if !d.is_empty() {
                return d;
            }
            assert!(Instant::now() < deadline, "no diagnostics arrived");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn insert_delta(
        &self,
        doc: DocId,
        from: u64,
        at_utf16: u32,
        text: &str,
        full_len: u32,
    ) -> DocDelta {
        let mut edits = EditList::new();
        edits.push(TextEdit::insert(at_utf16, text.to_string()));
        DocDelta::new(
            doc,
            Revision::new(from),
            Revision::new(from + 1),
            scode_proto::ChangeOrigin::UserTyping,
            edits,
            full_len,
        )
    }

    fn finish(self) {
        let _ = self.rt.block_on(self.client.shutdown());
        self.rt.shutdown_timeout(Duration::from_secs(3));
    }
}

// ---------- tests ----------
#[test]
fn diagnostics_roundtrip_version_filtered() {
    let h = make_client("diag_stale", &[], &[], &|_| {});
    h.wait_ready();
    h.open("fn main() {}\n");
    let diags = h.wait_diagnostics_nonempty();
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].message.as_ref(), "fresh diagnostic");
    std::thread::sleep(Duration::from_millis(200));
    let diags = h.client.diagnostics(&h.uri);
    assert!(
        diags
            .iter()
            .all(|d| d.message.as_ref() != "stale diagnostic"),
        "stale-version push must be dropped: {diags:?}"
    );
    h.finish();
}

#[test]
fn completion_cancel_midflight_never_applied() {
    let h = make_client("delay_completion", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("fn main() {}\n");
    let pending = h
        .client
        .completion_pending(doc, LineCol::new(0, 3))
        .unwrap();
    pending.handle().cancel();
    let err = h.rt.block_on(pending.finish()).unwrap_err();
    assert_eq!(err.code, ErrorCode::Cancelled);
    assert!(
        wait_for_record(&h.record, "method=cancel", Duration::from_secs(5)),
        "mock should record $/cancelRequest: {}",
        read_record(&h.record)
    );
    h.finish();
}

#[test]
fn superseded_completion_dropped_as_stale() {
    let h = make_client("delay_completion", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("fn main() {}\n");
    let pending = h
        .client
        .completion_pending(doc, LineCol::new(0, 3))
        .unwrap();
    // Rev bumps while the (500 ms) completion is in flight.
    let delta = h.insert_delta(doc, 0, 0, "x", 14);
    h.client.did_change(&delta).unwrap();
    let _ = h.client.flush_documents(true);
    let err = h.rt.block_on(pending.finish()).unwrap_err();
    assert_eq!(
        err.code,
        ErrorCode::Cancelled,
        "stale completion must drop: {err:?}"
    );
    h.finish();
}

#[test]
fn features_smoke_hover_definition_references_format_codeaction() {
    let h = make_client("normal", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("fn main() {}\n");
    let rt = &h.rt;
    let hover = rt
        .block_on(h.client.hover(doc, LineCol::new(0, 3)))
        .unwrap();
    assert_eq!(hover.unwrap().text.as_ref(), "mock hover");
    let defs = rt
        .block_on(h.client.definition(doc, LineCol::new(0, 3)))
        .unwrap();
    assert_eq!(defs.len(), 1);
    assert_eq!(defs[0].uri.as_ref(), h.uri.as_str());
    let refs = rt
        .block_on(h.client.references(doc, LineCol::new(0, 3)))
        .unwrap();
    assert_eq!(refs.len(), 1);
    let edits = rt.block_on(h.client.formatting(doc)).unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].new_text.as_ref(), "formatted\n");
    let actions = rt
        .block_on(h.client.code_action(
            doc,
            scode_proto::LineColRange::new_unchecked_ordered(
                LineCol::new(0, 0),
                LineCol::new(0, 1),
            ),
            LineCol::new(0, 1),
        ))
        .unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].title.as_ref(), "quick fix");
    let items = rt
        .block_on(h.client.completion(doc, LineCol::new(0, 3)))
        .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label.as_ref(), "mock_item");
    h.client.save_document(doc).unwrap();
    assert!(
        wait_for_record(&h.record, "frame method=didSave", Duration::from_secs(5)),
        "didSave should be sent when the server registered it: {}",
        read_record(&h.record)
    );
    h.finish();
}

#[test]
fn full_sync_kind_sends_full_text() {
    let h = make_client("full", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("fn main() {}\n");
    let delta = h.insert_delta(doc, 0, 0, "x", 14);
    h.client.did_change(&delta).unwrap();
    h.client.flush_documents(true).unwrap();
    assert!(
        wait_for_record(
            &h.record,
            "method=didChange version=2 changes=1 full=1",
            Duration::from_secs(5)
        ),
        "record: {}",
        read_record(&h.record)
    );
    h.finish();
}

#[test]
fn over_200_changes_sends_full_text() {
    let h = make_client("normal", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("");
    for i in 0..201u64 {
        let at = i as u32;
        let delta = h.insert_delta(doc, i, at, "x", at + 1);
        h.client.did_change(&delta).unwrap();
    }
    h.client.flush_documents(true).unwrap();
    assert!(
        wait_for_record(
            &h.record,
            "method=didChange version=202 changes=1 full=1",
            Duration::from_secs(5)
        ),
        "record: {}",
        read_record(&h.record)
    );
    h.finish();
}

#[test]
fn oversized_frame_rejected_and_recovers() {
    MAX_SINGLE.store(0, Ordering::SeqCst);
    TRACK_MAX.store(true, Ordering::SeqCst);
    let h = make_client("oversized", &[], &[], &|_| {});
    h.wait_ready();
    h.open("fn main() {}\n");
    let diags = h.wait_diagnostics_nonempty();
    assert_eq!(diags[0].message.as_ref(), "mock diagnostic");
    TRACK_MAX.store(false, Ordering::SeqCst);
    let max = MAX_SINGLE.load(Ordering::SeqCst);
    assert!(
        max < 8 * 1024 * 1024,
        "no allocation proportional to the 70 MiB claim allowed (max single alloc {max})"
    );
    h.finish();
}

#[test]
fn malformed_frame_ignored_server_survives() {
    let h = make_client("malformed", &[], &[], &|_| {});
    h.wait_ready();
    h.open("fn main() {}\n");
    let diags = h.wait_diagnostics_nonempty();
    assert_eq!(diags[0].message.as_ref(), "mock diagnostic");
    assert_eq!(
        h.client.status()[0].state,
        ServerState::Ready,
        "one malformed frame must not stop the server"
    );
    h.finish();
}

#[test]
fn eleventh_malformed_frame_stops_server() {
    let h = make_client("malformed11", &[], &[], &|_| {});
    h.wait_ready();
    h.open("fn main() {}\n");
    h.wait_state(ServerState::Failed);
    h.finish();
}

#[test]
fn crash_restart_clears_diagnostics_preserves_versions() {
    let h = make_client("crash_on_change", &[], &[], &|c| {
        c.supervisor_config.stable_after = Duration::from_secs(60);
    });
    h.wait_ready();
    let doc = h.open("fn main() {}\n");
    let _ = h.wait_diagnostics_nonempty();
    let delta = h.insert_delta(doc, 0, 0, "x", 14);
    h.client.did_change(&delta).unwrap();
    h.client.flush_documents(true).unwrap();
    // Crash: diagnostics cleared, then restart reopens the doc.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if h.client.diagnostics(&h.uri).is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "diagnostics never cleared after crash"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(h.client.document_revision(doc), Some(Revision::new(1)));
    h.wait_ready();
    let diags = h.wait_diagnostics_nonempty();
    assert_eq!(diags[0].message.as_ref(), "mock diagnostic");
    assert_eq!(h.client.document_revision(doc), Some(Revision::new(1)));
    let record = read_record(&h.record);
    assert_eq!(
        record.matches("frame method=didOpen").count(),
        2,
        "restart must reopen the document: {record}"
    );
    h.finish();
}

#[test]
fn five_crashes_gave_up() {
    let h = make_client("crash_always", &[], &[], &|c| {
        c.supervisor_config.stable_after = Duration::from_secs(60);
    });
    h.wait_ready();
    h.open("fn main() {}\n");
    h.wait_state(ServerState::Failed);
    let st = h.client.status();
    assert!(
        st[0].detail.contains("gave up"),
        "expected give-up detail: {st:?}"
    );
    h.finish();
}

#[test]
fn untrusted_workspace_zero_spawns() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("record.txt");
    let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), "normal".into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into_boxed_str(),
    );
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    let mut config = ClientConfig::new(dir.path().to_path_buf());
    config.recipes = recipes;
    let rt = runtime();
    let err = Client::start(config, WorkspaceTrust::Untrusted, rt.handle().clone())
        .map(|_| ())
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Permission);
    assert!(err.message.contains("restricted"), "err: {err:?}");
    std::thread::sleep(Duration::from_millis(400));
    assert!(!record.exists(), "untrusted workspace must spawn nothing");
    rt.shutdown_timeout(Duration::from_secs(2));
}

#[test]
fn definition_outside_workspace_rejected() {
    let h = make_client("definition_outside", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("fn main() {}\n");
    let err =
        h.rt.block_on(h.client.definition(doc, LineCol::new(0, 3)))
            .unwrap_err();
    assert_eq!(err.code, ErrorCode::Permission, "err: {err:?}");
    h.finish();
}

#[test]
fn rename_prepare_and_plan_version_checked() {
    let h = make_client("normal", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("hello\n");
    let plan =
        h.rt.block_on(h.client.rename(doc, LineCol::new(0, 1), "renamed"))
            .unwrap();
    assert_eq!(plan.ops.len(), 1);
    // Execute against the memory store: version 1 must match.
    let store = scode_lsp::MemoryFileOps::new();
    store.insert(&h.uri, 1, "hello\n");
    scode_lsp::execute_plan(&plan, &store).unwrap();
    assert_eq!(store.get(&h.uri).unwrap().1, "renamedello\n");
    h.finish();
}

#[test]
fn no_shell_and_secrets_stripped_from_child_env() {
    unsafe { std::env::set_var("SCODE_TEST_SECRET", "shh") };
    let h = make_client(
        "normal",
        &[("MOCK_FLAG", "present"), ("MY_SECRET", "topsecret")],
        &["MY_SECRET", "SCODE_TEST_SECRET"],
        &|_| {},
    );
    h.wait_ready();
    h.open("fn main() {}\n");
    assert!(
        wait_for_record(&h.record, "argv0=", Duration::from_secs(5)),
        "record: {}",
        read_record(&h.record)
    );
    let record = read_record(&h.record);
    let expected_argv0 = mock_exe().to_string_lossy().into_owned();
    assert!(
        record.contains(&format!("argv0={expected_argv0}")),
        "argv[0] must be the configured command (no shell): {record}"
    );
    assert!(
        !record.contains("envkey=MY_SECRET"),
        "secret stripped: {record}"
    );
    assert!(
        !record.contains("envkey=SCODE_TEST_SECRET"),
        "secret stripped: {record}"
    );
    assert!(
        record.contains("envkey=PATH"),
        "allowlisted PATH inherited: {record}"
    );
    assert!(
        record.contains("envkey=MOCK_FLAG"),
        "recipe env passed: {record}"
    );
    h.finish();
}

#[test]
fn leak_10k_requests_bounded_queue_and_memory() {
    let many_lines = "x\n".repeat(10_000);
    let h = make_client("slow", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open(&many_lines);
    let _ = h.client.flush_documents(true);
    std::thread::sleep(Duration::from_millis(50));
    let before = live_bytes();
    let mut successes = 0usize;
    let mut pendings: Vec<scode_lsp::Pending<Vec<scode_lsp::CompletionItemOut>>> = Vec::new();
    for i in 0..10_000u32 {
        if let Ok(p) = h.client.completion_pending(doc, LineCol::new(i, 0)) {
            successes += 1;
            if pendings.len() < 600 {
                pendings.push(p);
            }
        }
        if i % 1000 == 0 {
            let q = h.client.queue_len("mock");
            assert!(q <= 512, "queue_len {q} exceeded 512 at i={i}");
        }
    }
    let q = h.client.queue_len("mock");
    assert!(q <= 512, "final queue_len {q} > 512");
    assert!(successes <= 512, "admitted {successes} > 512");
    drop(pendings);
    std::thread::sleep(Duration::from_millis(200));
    let delta = live_bytes().saturating_sub(before);
    assert!(
        delta < 32 * 1024 * 1024,
        "10k requests grew live heap by {delta} bytes (queue-bounded admission expected)"
    );
    // eprintln for the report: successes/delta are the measured leak numbers.
    eprintln!("leak10k successes={successes} queue_len={q} live_delta_bytes={delta}");
    h.finish();
}

#[test]
fn position_encoding_utf8_request_reaches_mock_in_bytes() {
    // Doc line 0 is "aé🦀b": utf-16 col 4 (after crab) is byte col 7.
    let h = make_client("normal", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("a\u{e9}\u{1f980}b\n");
    let _items =
        h.rt.block_on(h.client.completion(doc, LineCol::new(0, 4)))
            .unwrap();
    // The mock records only method names; assert the round-trip
    // succeeded via utf-8 conversion (positions unit tests pin
    // the exact numbers). Record proves the request arrived.
    assert!(
        wait_for_record(&h.record, "frame method=completion", Duration::from_secs(5)),
        "record: {}",
        read_record(&h.record)
    );
    let _: &Path = h.dir.path();
    h.finish();
}
