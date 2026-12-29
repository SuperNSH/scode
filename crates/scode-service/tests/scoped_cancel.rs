//! M16 (owner decision, backward compatible): `cancel { gen, scope }` cancels only the work
//! registered under `scope` — no generation bump, waiters of other scopes stay, unrelated
//! work runs to completion, the next requests go out under the same generation — while a
//! cancel without `scope` keeps today's semantics (everything of the older generation).
//! The mock runs `cancellable --slow-ms N`: every request polls its cancellation for N ms.

mod common;

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use common::*;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::ipc::{Delivered, Op, Reply};
use scode_service::supervisor::{Launch, ServiceHandle, ServiceState, Supervisor};

const SLOW_MS: u64 = 1_200;

fn cancellable(tag: &str) -> (tempfile::TempDir, Arc<Supervisor>, ServiceHandle) {
    let dir = scratch(tag);
    let supervisor = Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let mut argv = args("cancellable");
    argv.extend([
        OsString::from("--slow-ms"),
        OsString::from(SLOW_MS.to_string()),
    ]);
    let mut launch = Launch::new_unsandboxed(doc, argv);
    launch.env.push((
        OsString::from("SCODE_MOCK_LOG"),
        dir.path().join("mock.log").into_os_string(),
    ));
    let handle = supervisor.spawn(&service_id(), launch).unwrap();
    (dir, supervisor, handle)
}

/// A scoped request on its own thread.
fn scoped(
    supervisor: &Arc<Supervisor>,
    handle: &ServiceHandle,
    op: Op,
    scope: &'static str,
) -> JoinHandle<ScodeResult<Delivered>> {
    let supervisor = Arc::clone(supervisor);
    let handle = handle.clone();
    std::thread::spawn(move || {
        supervisor.request_scoped(
            &handle,
            op,
            serde_json::json!({}),
            scope,
            Duration::from_secs(5),
        )
    })
}

/// Waits until the mock started dispatching `count` requests (it logs each one as it starts).
fn started(dir: &tempfile::TempDir, count: usize) -> bool {
    wait_until(Duration::from_secs(2), || mock_log(dir).len() >= count)
}

fn mock_log(dir: &tempfile::TempDir) -> Vec<String> {
    std::fs::read_to_string(dir.path().join("mock.log"))
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

fn healthy(supervisor: &Supervisor, handle: &ServiceHandle) {
    assert_eq!(
        handle.state(),
        ServiceState::Active,
        "{:?}",
        supervisor.stats()
    );
    assert!(
        supervisor.quarantined().is_empty(),
        "{:?}",
        supervisor.quarantined()
    );
}

/// `search` (scope `search`) and `render` (scope `render`) started together: `search` is in
/// flight on the mock's one worker, `render` is queued behind it.
fn search_and_render(
    supervisor: &Arc<Supervisor>,
    handle: &ServiceHandle,
    dir: &tempfile::TempDir,
) -> (
    JoinHandle<ScodeResult<Delivered>>,
    Instant,
    JoinHandle<ScodeResult<Delivered>>,
) {
    let search = scoped(supervisor, handle, Op::Find, "search");
    assert!(
        started(dir, 1),
        "the search never started: {:?}",
        mock_log(dir)
    );
    let render_at = Instant::now();
    let render = scoped(supervisor, handle, Op::Render, "render");
    std::thread::sleep(Duration::from_millis(150));
    assert!(
        mock_log(dir).len() == 1,
        "render must be queued behind search"
    );
    (search, render_at, render)
}

#[test]
fn m16_cancel_scope_cancels_search_leaves_render_and_the_generation_alone() {
    let (dir, supervisor, handle) = cancellable("m16-scope");
    let (search, render_at, render) = search_and_render(&supervisor, &handle, &dir);
    let cancelled_at = Instant::now();
    assert!(
        handle.cancel_scope("search"),
        "the scoped cancel was not written"
    );
    let search = search.join().unwrap().unwrap();
    let search_after = cancelled_at.elapsed();
    let Reply::Err(frame) = &search.reply else {
        panic!("search must be cancelled, got {:?}", search.reply)
    };
    assert_eq!(frame.error.code, ErrorCode::Cancelled, "{frame:?}");
    assert_eq!(frame.generation, 0, "a scoped cancel bumps nothing");
    assert!(
        search_after < Duration::from_millis(SLOW_MS),
        "search answered after the full {SLOW_MS} ms: {search_after:?}"
    );
    let render = render.join().unwrap().unwrap();
    let Reply::Ok(frame) = &render.reply else {
        panic!(
            "render of another scope must complete, got {:?}",
            render.reply
        )
    };
    assert_eq!(frame.result["op"], "render");
    assert_eq!(frame.generation, 0);
    assert!(
        render_at.elapsed() >= Duration::from_millis(SLOW_MS),
        "render did not run to completion: {:?}",
        render_at.elapsed()
    );
    assert_eq!(handle.generation(), 0);
    healthy(&supervisor, &handle);
    let next = scoped(&supervisor, &handle, Op::Find, "search");
    assert!(started(&dir, 3));
    assert!(matches!(next.join().unwrap().unwrap().reply, Reply::Ok(_)));
    let status = supervisor
        .request(
            &handle,
            Op::Status,
            serde_json::json!({}),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(matches!(status.reply, Reply::Ok(_)));
    assert_eq!(handle.generation(), 0);
    healthy(&supervisor, &handle);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

/// The same frame sent as a request by a host that reads the reply itself.
#[test]
fn m16_a_cancel_request_with_a_scope_on_the_wire_is_scoped() {
    let (dir, supervisor, handle) = cancellable("m16-wire");
    let (search, render_at, render) = search_and_render(&supervisor, &handle, &dir);
    let cancel = supervisor
        .request(
            &handle,
            Op::Cancel,
            serde_json::json!({ "gen": 0, "scope": "search" }),
            Duration::from_secs(2),
        )
        .unwrap();
    let Reply::Ok(cancel) = cancel.reply else {
        panic!("{:?}", cancel.reply)
    };
    assert!(
        cancel.result["cancelled"].as_u64().is_some_and(|n| n >= 1),
        "{}",
        cancel.result
    );
    assert!(
        matches!(search.join().unwrap().unwrap().reply, Reply::Err(frame) if frame.error.code == ErrorCode::Cancelled)
    );
    let render = render.join().unwrap().unwrap();
    assert!(
        matches!(&render.reply, Reply::Ok(frame) if frame.result["op"] == "render"),
        "{:?}",
        render.reply
    );
    assert!(render_at.elapsed() >= Duration::from_millis(SLOW_MS));
    assert_eq!(handle.generation(), 0);
    healthy(&supervisor, &handle);
    assert_eq!(
        mock_log(&dir),
        vec!["1".to_owned(), "2".to_owned()],
        "search was dispatched then cancelled, render ran; the cancel never reaches the dispatch"
    );
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

/// A queued request of the cancelled scope is refused before it starts; the request of
/// another scope in front of it still runs.
#[test]
fn m16_cancel_scope_reaches_a_queued_request_of_that_scope() {
    let (dir, supervisor, handle) = cancellable("m16-queued");
    let render = scoped(&supervisor, &handle, Op::Render, "render");
    assert!(started(&dir, 1));
    let search = scoped(&supervisor, &handle, Op::Find, "search");
    let other = scoped(&supervisor, &handle, Op::Find, "search");
    std::thread::sleep(Duration::from_millis(150));
    assert!(handle.cancel_scope("search"));
    let render = render.join().unwrap().unwrap();
    assert!(matches!(render.reply, Reply::Ok(_)), "{:?}", render.reply);
    for joined in [search.join().unwrap(), other.join().unwrap()] {
        let delivered = joined.unwrap();
        let Reply::Err(frame) = &delivered.reply else {
            panic!("a queued search must be refused, got {:?}", delivered.reply)
        };
        assert_eq!(frame.error.code, ErrorCode::Cancelled, "{frame:?}");
        assert!(
            frame
                .error
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("cancelled before start")),
            "{frame:?}"
        );
    }
    assert_eq!(
        mock_log(&dir).len(),
        1,
        "only render was dispatched: {:?}",
        mock_log(&dir)
    );
    assert_eq!(handle.generation(), 0);
    healthy(&supervisor, &handle);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn m16_bump_gen_still_cancels_every_scope() {
    let (dir, supervisor, handle) = cancellable("m16-bump");
    let (search, _render_at, render) = search_and_render(&supervisor, &handle, &dir);
    let bumped_at = Instant::now();
    assert_eq!(handle.bump_gen(), 1);
    for joined in [search.join().unwrap(), render.join().unwrap()] {
        let error: ScodeError = joined.unwrap_err();
        assert_eq!(error.code, ErrorCode::Cancelled, "{error:?}");
        assert!(
            error.message.contains("superseded"),
            "both waiters are released by the bump: {error:?}"
        );
    }
    assert!(bumped_at.elapsed() < Duration::from_millis(500));
    assert_eq!(handle.generation(), 1);
    healthy(&supervisor, &handle);
    let next = supervisor
        .request(
            &handle,
            Op::Status,
            serde_json::json!({}),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(matches!(next.reply, Reply::Ok(frame) if frame.generation == 1));
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn m16_an_unscoped_cancel_request_keeps_today_s_semantics() {
    let dir = scratch("m16-unscoped");
    let supervisor = Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc): (std::path::PathBuf, OwnedFd) = write_doc(&dir, "a.pdf", b"doc");
    let mut argv = args("cancellable");
    argv.extend([
        OsString::from("--slow-ms"),
        OsString::from(SLOW_MS.to_string()),
    ]);
    let handle = spawn(&supervisor, doc, argv).unwrap();
    let find = scoped(&supervisor, &handle, Op::Find, "search");
    let render = scoped(&supervisor, &handle, Op::Render, "render");
    std::thread::sleep(Duration::from_millis(200));
    let cancel = supervisor
        .request(
            &handle,
            Op::Cancel,
            serde_json::json!({ "gen": 0 }),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(
        matches!(&cancel.reply, Reply::Ok(frame) if frame.result["cancelled"].as_u64().is_some_and(|n| n >= 1))
    );
    for joined in [find.join().unwrap(), render.join().unwrap()] {
        let delivered = joined.unwrap();
        assert!(
            matches!(&delivered.reply, Reply::Err(frame) if frame.error.code == ErrorCode::Cancelled),
            "an unscoped cancel cancels every scope: {:?}",
            delivered.reply
        );
    }
    assert_eq!(handle.generation(), 0);
    assert_eq!(handle.state(), ServiceState::Active);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}
