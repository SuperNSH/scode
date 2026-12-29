//! Mock-server integration tests (060 section 11). The mock is
//! this same test binary spawned via current_exe (see
//! `scode_lsp::mock_server`, feature `mock-server`). A counting
//! global allocator backs the oversized-frame and 10k-request
//! leak assertions.

use scode_lsp::features::{
    FileOps, IncomingEditOp, PathPolicy, execute_plan, path_to_file_uri, plan_workspace_edit,
};
use scode_lsp::mock_server::{mock_args, mock_exe, read_record, wait_for_record};
use scode_lsp::router::{Recipe, Recipes};
use scode_lsp::server::{
    DiagnosticsStore, HookSlot, ServerState, ServerSupervisor, SupervisorConfig,
};
use scode_lsp::{Client, ClientConfig, WorkspaceTrust};
use scode_proto::{DocDelta, DocId, EditList, ErrorCode, LineCol, Revision, TextEdit};
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[test]
fn mock_server_entry() {
    scode_lsp::mock_server::maybe_run_mock_server();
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
        // Lazy spawn (M6): opening a doc for the language is the
        // trigger; open+close here so the pre-existing call order
        // (wait_ready before open) still works.
        if self.client.document_revision(self.doc).is_none() {
            let _ = self
                .client
                .open_document(self.doc, &self.uri, "rust", "fn main() {}\n");
            let _ = self.client.close_document(self.doc);
        }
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
    assert_eq!(items.items.len(), 1);
    assert_eq!(items.items[0].label.as_ref(), "mock_item");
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
fn oversized_frame_rejected_disconnects_and_restarts() {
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
    let record = read_record(&h.record);
    assert_eq!(
        record.matches("frame method=initialize").count(),
        2,
        "M49: parsing must not resume on the desynchronised stream"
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
fn definition_outside_workspace_location_skipped() {
    // F8 (W9 LOW, contract change): an outside-root location is
    // skipped (mirroring M1 drop-per-location) instead of failing
    // the whole definition response with E_PERMISSION.
    let h = make_client("definition_outside", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("fn main() {}\n");
    let defs =
        h.rt.block_on(h.client.definition(doc, LineCol::new(0, 3)))
            .unwrap();
    assert!(
        defs.is_empty(),
        "sole outside-root location must be skipped, got {defs:?}"
    );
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
    assert_eq!(plan.len(), 1);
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
    let mut pendings: Vec<scode_lsp::Pending<scode_lsp::CompletionOut>> = Vec::new();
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
    // H3: dropping pendings must cancel/release their queue slots.
    let drain_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if h.client.queue_len("mock") == 0 {
            break;
        }
        assert!(
            Instant::now() < drain_deadline,
            "queue never drained after dropping pendings: {}",
            h.client.queue_len("mock")
        );
        std::thread::sleep(Duration::from_millis(20));
    }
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
    // Byte-exact wire assertion: utf-16 col 4 on "a<e-acute><crab>b"
    // must reach the server as utf-8 byte column 7 on line 0.
    assert!(
        wait_for_record(
            &h.record,
            "frame method=completion position=0:7",
            Duration::from_secs(5)
        ),
        "record: {}",
        read_record(&h.record)
    );
    let _: &Path = h.dir.path();
    h.finish();
}

#[test]
fn m5_supervisor_start_without_attach_self_reaches_ready() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("mock-record.txt");
    let marker = dir.path().join("mock-marker.txt");
    let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), "normal".into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into_boxed_str(),
    );
    recipe.env.insert(
        "SCODE_MOCK_MARKER".into(),
        marker.to_string_lossy().into_owned().into_boxed_str(),
    );
    let sup_config = SupervisorConfig {
        init_timeout: Duration::from_secs(3),
        shutdown_timeout: Duration::from_millis(600),
        ..SupervisorConfig::default()
    };
    let sup = Arc::new(ServerSupervisor::new(
        "mock",
        recipe,
        dir.path().to_path_buf(),
        sup_config,
        Arc::new(DiagnosticsStore::new()),
        Arc::new(HookSlot::new()),
        Arc::new(|_| None),
    ));
    // Deliberately no attach_self call.
    let rt = runtime();
    let r = rt.block_on(sup.start());
    assert!(
        r.is_ok() && sup.status().state == ServerState::Ready,
        "start() without attach_self must reach Ready: {r:?} status={:?}",
        sup.status()
    );
    let _ = rt.block_on(sup.shutdown());
    rt.shutdown_timeout(Duration::from_secs(3));
}

#[test]
fn m6_servers_spawn_lazily_on_first_open() {
    let h = make_client("normal", &[], &[], &|_| {});
    std::thread::sleep(Duration::from_millis(400));
    let st = h.client.status();
    assert_eq!(
        st[0].state,
        ServerState::Stopped,
        "no server may spawn before first open/feature for its language: {st:?}"
    );
    assert!(
        !h.record.exists(),
        "mock process must not have been spawned before first open"
    );
    h.open("fn main() {}\n");
    h.wait_ready();
    h.finish();
}

#[test]
fn m7_dropping_client_shuts_down_servers() {
    let h = make_client("normal", &[], &[], &|_| {});
    h.wait_ready();
    let _doc = h.open("fn main() {}\n");
    let record = h.record.clone();
    drop(h.client);
    assert!(
        wait_for_record(&record, "frame method=shutdown", Duration::from_secs(5)),
        "dropping Client must shut servers down: {}",
        read_record(&record)
    );
    h.rt.shutdown_timeout(Duration::from_secs(3));
}

#[test]
fn m4_manual_restart_after_give_up_resets_failures() {
    // Five unstable crash cycles (marker removed between cycles)
    // drive the supervisor to Failed; a manual restart reaching
    // Ready must reset the failure counter (M4), otherwise the
    // next single crash would immediately give up again.
    let h = make_client("crash_on_change", &[], &[], &|c| {
        c.supervisor_config.stable_after = Duration::from_secs(60);
    });
    h.wait_ready();
    let doc = h.open("fn main() {}\n");
    let marker = h.dir.path().join("mock-marker.txt");
    for cycle in 0..5u64 {
        let _ = h.wait_diagnostics_nonempty();
        let _ = std::fs::remove_file(&marker);
        let delta = h.insert_delta(doc, cycle, 0, "x", 14 + cycle as u32);
        h.client.did_change(&delta).unwrap();
        h.client.flush_documents(true).unwrap();
        // Wait for the disconnect (diagnostics cleared).
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if h.client.diagnostics(&h.uri).is_empty() {
                break;
            }
            assert!(Instant::now() < deadline, "disconnect never processed");
            std::thread::sleep(Duration::from_millis(20));
        }
        if cycle < 4 {
            h.wait_ready();
        }
    }
    h.wait_state(ServerState::Failed);
    let st = h.client.status();
    assert_eq!(
        st[0].failures, 5,
        "gave-up state must carry 5 failures: {st:?}"
    );
    let _ = std::fs::remove_file(&marker);
    h.rt.block_on(h.client.restart_server("mock")).unwrap();
    let st = h.client.status();
    assert_eq!(
        st[0].failures, 0,
        "manual restart reaching Ready must reset failures: {st:?}"
    );
    assert_eq!(st[0].state, ServerState::Ready);
    h.finish();
}

#[test]
fn l8_debounce_timer_flushes_without_manual_poll() {
    let h = make_client("normal", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("fn main() {}\n");
    let delta = h.insert_delta(doc, 0, 0, "x", 14);
    h.client.did_change(&delta).unwrap();
    // No flush_documents call: the debounce timer must flush.
    assert!(
        wait_for_record(&h.record, "frame method=didChange", Duration::from_secs(5)),
        "debounced didChange never flushed without manual poll: {}",
        read_record(&h.record)
    );
    h.finish();
}

#[test]
fn l3_client_fileops_rejects_outside_root() {
    let h = make_client("normal", &[], &[], &|_| {});
    let outside_dir = std::env::temp_dir().join(format!("w8-outside-{}", std::process::id()));
    std::fs::create_dir_all(&outside_dir).unwrap();
    let path = outside_dir.join("evil.txt");
    let _ = std::fs::remove_file(&path);
    let uri = path_to_file_uri(&path);
    let ops = h.client.file_ops();
    let r = ops.write_text(&uri, "evil");
    let created = path.exists();
    if created {
        let _ = std::fs::remove_file(&path);
    }
    assert!(
        r.is_err() && r.as_ref().unwrap_err().code == ErrorCode::Permission,
        "outside-root write via ClientFileOps must be E_PERMISSION: {r:?} created={created}"
    );
    let _ = std::fs::remove_dir(&outside_dir);
    h.finish();
}

#[test]
fn m2_capability_routing_skips_server_without_completion() {
    let h = make_client("normal", &[], &[], &|config| {
        let root = config.workspace_root.clone();
        let mk = |id: &str, script: &str, rec: &str| {
            let mut r = Recipe::new(id, &mock_exe().to_string_lossy(), &["rust"]);
            r.args = mock_args();
            r.env.insert("SCODE_MOCK_LSP".into(), script.into());
            r.env.insert(
                "SCODE_MOCK_RECORD".into(),
                root.join(rec)
                    .to_string_lossy()
                    .into_owned()
                    .into_boxed_str(),
            );
            r.env.insert(
                "SCODE_MOCK_MARKER".into(),
                root.join("marker.txt")
                    .to_string_lossy()
                    .into_owned()
                    .into_boxed_str(),
            );
            r
        };
        let mut recipes = Recipes::empty();
        recipes.upsert(mk("mocka", "nocaps", "record-a.txt"));
        recipes.upsert(mk("mockb", "normal", "record-b.txt"));
        config.recipes = recipes;
    });
    let doc = h.open("fn main() {}\n");
    // Both rust servers must come up (open triggers the language).
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let st = h.client.status();
        let ready: Vec<&str> = st
            .iter()
            .filter(|s| s.state == ServerState::Ready)
            .map(|s| s.server_id.as_ref())
            .collect();
        if ready.contains(&"mocka") && ready.contains(&"mockb") {
            break;
        }
        assert!(Instant::now() < deadline, "servers never ready: {st:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let items =
        h.rt.block_on(h.client.completion(doc, LineCol::new(0, 3)))
            .unwrap();
    assert_eq!(items.items.len(), 1);
    let rec_a = read_record(&h.dir.path().join("record-a.txt"));
    let rec_b = read_record(&h.dir.path().join("record-b.txt"));
    assert!(
        rec_b.contains("frame method=completion"),
        "capable server must receive completion: {rec_b}"
    );
    // F4: the routed-to server must have received didOpen before
    // the completion request (no per-(doc,server) open tracking
    // used to allow feature-before-didOpen routing).
    let open_pos = rec_b.find("frame method=didOpen");
    let completion_pos = rec_b.find("frame method=completion");
    assert!(
        open_pos.is_some() && completion_pos.is_some() && open_pos < completion_pos,
        "capable server must get didOpen before completion: open={open_pos:?} completion={completion_pos:?} rec_b={rec_b}"
    );
    assert!(
        !rec_a.contains("frame method=completion"),
        "capability-less primary must not receive completion: {rec_a}"
    );
    h.finish();
}

#[test]
fn f2_execute_plan_preserves_existing_binary_target() {
    let h = make_client("normal", &[], &[], &|_| {});
    let root = h.dir.path().to_path_buf();
    let src = root.join("src.txt");
    std::fs::write(&src, "hello").unwrap();
    let bin = root.join("target.bin");
    let bin_bytes: Vec<u8> = vec![0xff, 0xfe, 0x00, 0x41];
    std::fs::write(&bin, &bin_bytes).unwrap();
    let policy = PathPolicy::new(vec![root.clone()], vec![]);
    let ops = h.client.file_ops();
    let src_uri = path_to_file_uri(&src);
    let bin_uri = path_to_file_uri(&bin);
    // Rename onto an existing invalid-UTF-8 target must fail and
    // leave both files untouched (pre-fix it overwrote the binary).
    let plan = plan_workspace_edit(
        &[IncomingEditOp::Rename {
            old_uri: src_uri.clone().into_boxed_str(),
            new_uri: bin_uri.clone().into_boxed_str(),
        }],
        &ops,
        &policy,
    )
    .unwrap();
    let r = execute_plan(&plan, &ops);
    assert!(
        r.is_err(),
        "rename onto existing binary target must fail: {r:?}"
    );
    assert_eq!(
        std::fs::read(&bin).unwrap(),
        bin_bytes,
        "binary rename target must be byte-identical after a failed plan"
    );
    assert_eq!(std::fs::read_to_string(&src).unwrap(), "hello");
    // Create on the existing binary must fail without the
    // rollback deleting it (pre-fix rollback restored the
    // "missing" snapshot by deleting the file).
    let plan2 = plan_workspace_edit(
        &[IncomingEditOp::Create {
            uri: bin_uri.clone().into_boxed_str(),
        }],
        &ops,
        &policy,
    )
    .unwrap();
    let r2 = execute_plan(&plan2, &ops);
    assert!(r2.is_err(), "create on existing binary must fail: {r2:?}");
    assert_eq!(
        std::fs::read(&bin).unwrap(),
        bin_bytes,
        "rollback must not delete a pre-existing binary create target"
    );
    h.finish();
}

#[test]
fn f3_concurrent_starts_spawn_once() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("mock-record.txt");
    let marker = dir.path().join("mock-marker.txt");
    let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = mock_args();
    recipe
        .env
        .insert("SCODE_MOCK_LSP".into(), "slow_init".into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into_boxed_str(),
    );
    recipe.env.insert(
        "SCODE_MOCK_MARKER".into(),
        marker.to_string_lossy().into_owned().into_boxed_str(),
    );
    let sup_config = SupervisorConfig {
        init_timeout: Duration::from_secs(10),
        shutdown_timeout: Duration::from_millis(600),
        ..SupervisorConfig::default()
    };
    let sup = Arc::new(ServerSupervisor::new(
        "mock",
        recipe,
        dir.path().to_path_buf(),
        sup_config,
        Arc::new(DiagnosticsStore::new()),
        Arc::new(HookSlot::new()),
        Arc::new(|_| None),
    ));
    let rt = runtime();
    let sup_a = Arc::clone(&sup);
    let t1 = rt.handle().spawn(async move { sup_a.start().await });
    let sup_b = Arc::clone(&sup);
    let t2 = rt.handle().spawn(async move { sup_b.start().await });
    let r1 = rt.block_on(t1).unwrap();
    let r2 = rt.block_on(t2).unwrap();
    assert!(
        r1.is_ok() && r2.is_ok() && sup.status().state == ServerState::Ready,
        "concurrent starts must both succeed with one spawn: r1={r1:?} r2={r2:?} status={:?}",
        sup.status()
    );
    let rec = read_record(&record);
    assert_eq!(
        rec.matches("frame method=initialize").count(),
        1,
        "concurrent start() must spawn exactly one child: {rec}"
    );
    let _ = rt.block_on(sup.shutdown());
    rt.shutdown_timeout(Duration::from_secs(3));
}

#[test]
fn f4_slow_primary_no_didchange_to_unopened_secondary() {
    let h = make_client("normal", &[], &[], &|config| {
        let root = config.workspace_root.clone();
        let mk = |id: &str, script: &str, rec: &str| {
            let mut r = Recipe::new(id, &mock_exe().to_string_lossy(), &["rust"]);
            r.args = mock_args();
            r.env.insert("SCODE_MOCK_LSP".into(), script.into());
            r.env.insert(
                "SCODE_MOCK_RECORD".into(),
                root.join(rec)
                    .to_string_lossy()
                    .into_owned()
                    .into_boxed_str(),
            );
            r.env.insert(
                "SCODE_MOCK_MARKER".into(),
                root.join("marker.txt")
                    .to_string_lossy()
                    .into_owned()
                    .into_boxed_str(),
            );
            r
        };
        let mut recipes = Recipes::empty();
        recipes.upsert(mk("mocka", "slow_init", "record-a.txt"));
        recipes.upsert(mk("mockb", "normal", "record-b.txt"));
        config.recipes = recipes;
        config.supervisor_config.init_timeout = Duration::from_secs(10);
    });
    let doc = h.open("fn main() {}\n");
    // Wait only for the secondary to be Ready (primary still in
    // its 1.2 s slow initialize).
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let st = h.client.status();
        if st
            .iter()
            .any(|s| s.server_id.as_ref() == "mockb" && s.state == ServerState::Ready)
        {
            break;
        }
        assert!(Instant::now() < deadline, "mockb never Ready: {st:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    let delta = h.insert_delta(doc, 0, 0, "x", 14);
    h.client.did_change(&delta).unwrap();
    let _ = h.client.flush_documents(true);
    std::thread::sleep(Duration::from_millis(400));
    let rec_b_early = read_record(&h.dir.path().join("record-b.txt"));
    assert!(
        !rec_b_early.contains("method=didChange"),
        "didChange must not flush to a secondary that never got didOpen: {rec_b_early}"
    );
    // Wait for the primary, then flush: didOpen must precede
    // didChange on the primary, and the secondary stays clean.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let st = h.client.status();
        if st
            .iter()
            .any(|s| s.server_id.as_ref() == "mocka" && s.state == ServerState::Ready)
        {
            break;
        }
        assert!(Instant::now() < deadline, "mocka never Ready: {st:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    h.client.flush_documents(true).unwrap();
    // The held edit is absorbed by the primary's fresh didOpen
    // (full current text, incl. the "x"), so verify flow with a
    // NEW edit after Ready: it must arrive as didChange on the
    // primary, after that didOpen.
    let delta2 = h.insert_delta(doc, 1, 0, "y", 15);
    h.client.did_change(&delta2).unwrap();
    h.client.flush_documents(true).unwrap();
    let rec_a = h.dir.path().join("record-a.txt");
    assert!(
        wait_for_record(&rec_a, "method=didChange", Duration::from_secs(5)),
        "primary must receive post-open didChange after didOpen: {}",
        read_record(&rec_a)
    );
    let rec_a_text = read_record(&rec_a);
    let open_pos = rec_a_text.find("frame method=didOpen");
    let change_pos = rec_a_text.find("frame method=didChange");
    assert!(
        open_pos.is_some() && change_pos.is_some() && open_pos < change_pos,
        "primary didOpen must precede didChange: open={open_pos:?} change={change_pos:?} rec_a={rec_a_text}"
    );
    let rec_b = read_record(&h.dir.path().join("record-b.txt"));
    assert!(
        !rec_b.contains("method=didChange"),
        "secondary must never receive didChange without didOpen: {rec_b}"
    );
    h.finish();
}

#[test]
fn f5_shutdown_then_restart_reopens_documents() {
    let h = make_client("normal", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("fn main() {}\n");
    assert!(
        wait_for_record(&h.record, "frame method=didOpen", Duration::from_secs(5)),
        "initial didOpen expected: {}",
        read_record(&h.record)
    );
    std::thread::sleep(Duration::from_millis(200));
    let before = read_record(&h.record)
        .matches("frame method=didOpen")
        .count();
    assert_eq!(
        before, 1,
        "precondition: exactly one didOpen before shutdown"
    );
    h.rt.block_on(h.client.shutdown()).unwrap();
    h.rt.block_on(h.client.restart_server("mock")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let n = read_record(&h.record)
            .matches("frame method=didOpen")
            .count();
        if n == 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "restart must reopen the document (didOpen count stuck at {n}): {}",
            read_record(&h.record)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let items =
        h.rt.block_on(h.client.completion(doc, LineCol::new(0, 3)))
            .unwrap();
    assert_eq!(items.items.len(), 1);
    h.finish();
}

#[test]
fn f6_didopen_survives_queue_full_and_precedes_didchange() {
    let h = make_client("pause_init", &[], &[], &|config| {
        let root = config.workspace_root.clone();
        let mut r = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
        r.args = mock_args();
        r.env.insert("SCODE_MOCK_LSP".into(), "pause_init".into());
        r.env.insert(
            "SCODE_MOCK_RECORD".into(),
            root.join("mock-record.txt")
                .to_string_lossy()
                .into_owned()
                .into_boxed_str(),
        );
        r.env.insert(
            "SCODE_MOCK_MARKER".into(),
            root.join("mock-marker.txt")
                .to_string_lossy()
                .into_owned()
                .into_boxed_str(),
        );
        r.env.insert("SCODE_MOCK_PAUSE_MS".into(), "6000".into());
        let mut recipes = Recipes::empty();
        recipes.upsert(r);
        config.recipes = recipes;
    });
    let doc1 = h.open("fn main() {}\n");
    h.wait_ready();
    // Hammer doc1 until the bounded outgoing queue reports full
    // (mock is paused after initialize, writer blocked on pipe).
    let mut saw_full = false;
    for rev in 0..4000u64 {
        let len = 13 + rev as u32;
        let delta = h.insert_delta(doc1, rev, len, "x", len + 1);
        h.client.did_change(&delta).unwrap();
        if let Err(e) = h.client.flush_documents(true)
            && e.message.contains("queue full")
        {
            saw_full = true;
            break;
        }
    }
    assert!(saw_full, "test precondition: outgoing queue must fill");
    // Open doc2 while the queue is full: its didOpen cannot be
    // enqueued yet and must be retried, never silently dropped.
    let doc2 = DocId::new(2);
    let path2 = h.dir.path().join("second.rs");
    std::fs::write(&path2, "second\n").unwrap();
    let uri2 = path_to_file_uri(&path2);
    h.client
        .open_document(doc2, &uri2, "rust", "second\n")
        .unwrap();
    let delta2 = h.insert_delta(doc2, 0, 6, "y", 8);
    h.client.did_change(&delta2).unwrap();
    let _ = h.client.flush_documents(true);
    // Mock resumes after its pause; keep flushing until doc2's
    // didOpen lands in the record.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let _ = h.client.flush_documents(true);
        let rec = read_record(&h.record);
        if rec
            .lines()
            .any(|l| l.contains("method=didOpen") && l.contains(&format!("uri={uri2}")))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "doc2 didOpen never retried after queue drained: {rec}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // The held doc2 edit is absorbed into the retried didOpen
    // (full current text); a NEW edit must now flow as
    // didChange after that didOpen.
    let delta3 = h.insert_delta(doc2, 1, 8, "z", 9);
    h.client.did_change(&delta3).unwrap();
    let _ = h.client.flush_documents(true);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let rec = read_record(&h.record);
        if rec
            .lines()
            .any(|l| l.contains("method=didChange") && l.contains(&format!("uri={uri2}")))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "post-open doc2 didChange never arrived: {rec}"
        );
        let _ = h.client.flush_documents(true);
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(200));
    let rec = read_record(&h.record);
    let lines: Vec<&str> = rec.lines().collect();
    let open_idx = lines
        .iter()
        .position(|l| l.contains("method=didOpen") && l.contains(&format!("uri={uri2}")));
    let change_idx = lines
        .iter()
        .position(|l| l.contains("method=didChange") && l.contains(&format!("uri={uri2}")));
    assert!(
        open_idx.is_some(),
        "doc2 didOpen must eventually be sent: {rec}"
    );
    assert!(
        change_idx.is_some(),
        "doc2 didChange must eventually be sent: {rec}"
    );
    assert!(
        open_idx < change_idx,
        "first doc2 frame must be didOpen, not didChange: open={open_idx:?} change={change_idx:?} rec={rec}"
    );
    h.finish();
}

#[test]
fn f7_f8_definition_skips_outside_and_garbage_keeps_valid() {
    let h = make_client("definition_mixed", &[], &[], &|_| {});
    let other_path = h.dir.path().join("other.rs");
    std::fs::write(&other_path, "fn other() {}\n").unwrap();
    let other_uri = path_to_file_uri(&std::fs::canonicalize(&other_path).unwrap());
    h.wait_ready();
    let doc = h.open("fn main() {}\n");
    let defs =
        h.rt.block_on(h.client.definition(doc, LineCol::new(0, 3)))
            .unwrap();
    assert_eq!(
        defs.len(),
        2,
        "outside-root and garbage-range locations must be skipped, valid ones kept: {defs:?}"
    );
    assert!(
        defs.iter().any(|d| d.uri.as_ref() == other_uri.as_str()),
        "valid other-file location must be kept: {defs:?}"
    );
    assert!(
        defs.iter().any(|d| d.uri.as_ref() == h.uri.as_str()),
        "valid self location must be kept: {defs:?}"
    );
    h.finish();
}

#[test]
fn l2_definition_references_use_negotiated_utf8_encoding() {
    // L2 (W11 LOW): the mock negotiates utf-8 (default script
    // encoding) and replies with utf-8 byte range 4..5 for the
    // `x` in `\u{e9}\u{e9}x\n`. Decoded as utf-16 that range is
    // out of bounds (utf-16 length 3 before the newline) and the
    // location used to be dropped, yielding Ok([]).
    let h = make_client("definition_utf8", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("\u{e9}\u{e9}x\n");
    let defs =
        h.rt.block_on(h.client.definition(doc, LineCol::new(0, 2)))
            .unwrap();
    assert_eq!(
        defs.len(),
        1,
        "utf-8 location bytes 4..5 must convert, got {defs:?}"
    );
    assert_eq!(defs[0].range.start, LineCol::new(0, 2));
    assert_eq!(defs[0].range.end, LineCol::new(0, 3));
    let refs =
        h.rt.block_on(h.client.references(doc, LineCol::new(0, 2)))
            .unwrap();
    assert_eq!(
        refs.len(),
        1,
        "utf-8 references location bytes 4..5 must convert, got {refs:?}"
    );
    assert_eq!(refs[0].range.start, LineCol::new(0, 2));
    assert_eq!(refs[0].range.end, LineCol::new(0, 3));
    h.finish();
}

#[test]
fn capture_rev_before_params_stale_after_midflight_edit() {
    // Owner-note probe (W9 inspection-only): the responded_at
    // revision must be captured BEFORE request params are built
    // and sent. An edit landing while completion_pending is
    // executing must make the response stale (E_CANCELLED),
    // never Ok against pre-edit params.
    let h = make_client("delay_completion_50", &[], &[], &|_| {});
    h.wait_ready();
    let doc = h.open("fn main() {}\n");
    let go = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let mut ok_count = 0usize;
    let mut err_count = 0usize;
    const ROUNDS: u64 = 80;
    std::thread::scope(|scope| {
        let go_editor = Arc::clone(&go);
        let client_ref = &h.client;
        scope.spawn(move || {
            let mut seen: u64 = 0;
            let mut rev: u64 = 0;
            let mut len: u32 = 13;
            loop {
                let g = go_editor.load(Ordering::SeqCst);
                if g == u64::MAX {
                    break;
                }
                if g != seen {
                    seen = g;
                    let mut edits = EditList::new();
                    edits.push(TextEdit::insert(0, "x"));
                    let delta = DocDelta::new(
                        doc,
                        Revision::new(rev),
                        Revision::new(rev + 1),
                        scode_proto::ChangeOrigin::UserTyping,
                        edits,
                        len + 1,
                    );
                    let _ = client_ref.did_change(&delta);
                    rev += 1;
                    len += 1;
                }
            }
        });
        for round in 1..=ROUNDS {
            go.store(round, Ordering::SeqCst);
            let pending = h
                .client
                .completion_pending(doc, LineCol::new(0, 3))
                .unwrap();
            match h.rt.block_on(pending.finish()) {
                Ok(items) => {
                    assert_eq!(items.items.len(), 1);
                    ok_count += 1;
                }
                Err(e) => {
                    assert_eq!(e.code, ErrorCode::Cancelled, "err: {e:?}");
                    err_count += 1;
                }
            }
        }
        go.store(u64::MAX, Ordering::SeqCst);
    });
    eprintln!("capture_rev_probe ok={ok_count} err={err_count} rounds={ROUNDS}");
    assert!(
        ok_count <= err_count,
        "mid-flight edits must stale-drop responses (ok={ok_count} err={err_count});          capture-after-send applies pre-edit responses as current"
    );
    h.finish();
}
