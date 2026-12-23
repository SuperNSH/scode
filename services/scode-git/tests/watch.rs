//! The long-poll `watch` of the real binary: a quiet repository returns at `maxWaitMs` with
//! no events and no extra thread; `.git/HEAD` is one `head` event after the 300 ms debounce;
//! a burst of 50 writes collapses into one event; events page by cursor; `maxWaitMs: 0` is
//! immediate; `cancel` interrupts a pending `watch`.

mod common;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::*;
use scode_proto::ErrorCode;
use scode_service::ipc::Op;
use scode_service::supervisor::{ServiceHandle, Supervisor};
use serde_json::Value;

fn opened(
    tag: &str,
) -> (
    tempfile::TempDir,
    Supervisor,
    ServiceHandle,
    std::path::PathBuf,
) {
    let dir = repo(tag);
    let root = dir.path().join("repo");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    let info = open(&supervisor, &handle, &root);
    assert_eq!(info["branch"], "main");
    (dir, supervisor, handle, root)
}

/// Runs `watch` on another thread and returns a receiver for `(elapsed, result)`.
fn watch_in_background<'s>(
    scope: &'s std::thread::Scope<'s, '_>,
    supervisor: &'s Supervisor,
    handle: &'s ServiceHandle,
    params: Value,
) -> mpsc::Receiver<(Duration, ScodeResult<scode_service::ipc::Delivered>)> {
    let (tx, rx) = mpsc::channel();
    scope.spawn(move || {
        let started = Instant::now();
        let result = req(supervisor, handle, custom("watch"), params);
        let _ = tx.send((started.elapsed(), result));
    });
    rx
}

use scode_proto::ScodeResult;

#[test]
fn watch_times_out_with_no_events_and_no_extra_threads() {
    let (_dir, supervisor, handle, _root) = opened("watch-quiet");
    let threads = threads_of(handle.pid());
    assert_eq!(threads, 3, "main + worker + notify backend");
    let started = Instant::now();
    let result = ok(&req(
        &supervisor,
        &handle,
        custom("watch"),
        serde_json::json!({"maxWaitMs": 400}),
    )
    .unwrap());
    let elapsed = started.elapsed();
    eprintln!("quiet watch 400 ms → {elapsed:?}");
    assert_eq!(result["events"], serde_json::json!([]));
    assert_eq!(result["cursor"], 0);
    assert_eq!(result["truncated"], false);
    assert!(elapsed >= Duration::from_millis(400), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(1_200), "{elapsed:?}");
    assert_eq!(threads_of(handle.pid()), threads, "no thread per watch");
    let (ticks, voluntary) = cpu_ticks_and_voluntary(handle.pid());
    std::thread::sleep(Duration::from_millis(500));
    let again = ok(&req(
        &supervisor,
        &handle,
        custom("watch"),
        serde_json::json!({"maxWaitMs": 200}),
    )
    .unwrap());
    assert_eq!(again["events"], serde_json::json!([]));
    eprintln!(
        "after two quiet watches: ticks {} → {}, voluntary switches {} → {}",
        ticks,
        cpu_ticks_and_voluntary(handle.pid()).0,
        voluntary,
        cpu_ticks_and_voluntary(handle.pid()).1
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn touching_head_is_one_head_event_after_the_debounce() {
    let (_dir, supervisor, handle, root) = opened("watch-head");
    std::thread::scope(|scope| {
        let rx = watch_in_background(
            scope,
            &supervisor,
            &handle,
            serde_json::json!({"maxWaitMs": 5_000}),
        );
        std::thread::sleep(Duration::from_millis(150));
        let touched = Instant::now();
        std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let (elapsed, result) = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("watch returned");
        let since_touch = touched.elapsed();
        let result = ok(&result.unwrap());
        eprintln!("head touch → reply after {since_touch:?} (watch took {elapsed:?}): {result}");
        let events = result["events"].as_array().unwrap();
        assert_eq!(events.len(), 1, "{result}");
        assert_eq!(events[0]["kind"], "head");
        assert_eq!(events[0]["seq"], 1);
        assert!(events[0]["at_ms"].as_u64().unwrap() > 1_700_000_000_000);
        assert_eq!(result["cursor"], 1);
        assert!(
            since_touch >= Duration::from_millis(300),
            "before the debounce: {since_touch:?}"
        );
        assert!(
            since_touch < Duration::from_millis(300 + 100 + 150),
            "300 ms debounce + 100 ms + scheduling slack: {since_touch:?}"
        );
    });
    supervisor.close(&handle).unwrap();
}

#[test]
fn a_burst_of_50_writes_in_100_ms_is_one_event() {
    let dir = repo("watch-burst");
    let root = dir.path().join("repo");
    std::fs::write(root.join("tracked.txt"), "0\n").unwrap();
    git(&root, &["add", "tracked.txt"]);
    git(&root, &["commit", "-q", "-m", "tracked"]);
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, &root, &dir.path().join("home")).unwrap();
    open(&supervisor, &handle, &root);
    std::thread::scope(|scope| {
        let rx = watch_in_background(
            scope,
            &supervisor,
            &handle,
            serde_json::json!({"maxWaitMs": 5_000}),
        );
        std::thread::sleep(Duration::from_millis(150));
        let started = Instant::now();
        for i in 0..50 {
            std::fs::write(root.join("tracked.txt"), format!("{i}\n")).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        let burst = started.elapsed();
        let (elapsed, result) = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("watch returned");
        let since_burst = started.elapsed();
        let result = ok(&result.unwrap());
        eprintln!(
            "burst of 50 writes in {burst:?} → {since_burst:?} (watch {elapsed:?}): {result}"
        );
        let events = result["events"].as_array().unwrap();
        assert_eq!(events.len(), 1, "one event per burst: {result}");
        assert_eq!(events[0]["kind"], "workdir");
        assert!(
            since_burst < burst + Duration::from_millis(300 + 100 + 150),
            "debounced once after the last write: {since_burst:?}"
        );
    });
    supervisor.close(&handle).unwrap();
}

#[test]
fn events_are_paged_by_cursor() {
    let (_dir, supervisor, handle, root) = opened("watch-cursor");
    let none = ok(&req(
        &supervisor,
        &handle,
        custom("watch"),
        serde_json::json!({"maxWaitMs": 0}),
    )
    .unwrap());
    assert_eq!(none["events"], serde_json::json!([]));
    std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let first = ok(&req(
        &supervisor,
        &handle,
        custom("watch"),
        serde_json::json!({"maxWaitMs": 5_000}),
    )
    .unwrap());
    assert_eq!(first["events"][0]["kind"], "head");
    std::fs::write(root.join("untracked.txt"), "x\n").unwrap();
    let second = ok(&req(
        &supervisor,
        &handle,
        custom("watch"),
        serde_json::json!({"cursor": 1, "maxWaitMs": 5_000}),
    )
    .unwrap());
    assert_eq!(second["events"][0]["kind"], "workdir");
    assert_eq!(second["cursor"], 2);
    let both = ok(&req(
        &supervisor,
        &handle,
        custom("watch"),
        serde_json::json!({"cursor": 0, "maxWaitMs": 0}),
    )
    .unwrap());
    assert_eq!(both["events"].as_array().unwrap().len(), 2);
    assert_eq!(both["truncated"], false);
    let after = ok(&req(
        &supervisor,
        &handle,
        custom("watch"),
        serde_json::json!({"cursor": 2, "maxWaitMs": 0}),
    )
    .unwrap());
    assert_eq!(after["events"], serde_json::json!([]));
    assert_eq!(after["cursor"], 2);
    supervisor.close(&handle).unwrap();
}

#[test]
fn max_wait_zero_is_immediate() {
    let (_dir, supervisor, handle, _root) = opened("watch-zero");
    let started = Instant::now();
    let result = ok(&req(
        &supervisor,
        &handle,
        custom("watch"),
        serde_json::json!({"maxWaitMs": 0}),
    )
    .unwrap());
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(result["events"], serde_json::json!([]));
    supervisor.close(&handle).unwrap();
}

#[test]
fn cancel_interrupts_a_pending_watch() {
    let (_dir, supervisor, handle, _root) = opened("watch-cancel");
    std::thread::scope(|scope| {
        let rx = watch_in_background(
            scope,
            &supervisor,
            &handle,
            serde_json::json!({"maxWaitMs": 25_000}),
        );
        std::thread::sleep(Duration::from_millis(150));
        let started = Instant::now();
        let cancelled = ok(&req(
            &supervisor,
            &handle,
            Op::Cancel,
            serde_json::json!({"gen": 0}),
        )
        .unwrap());
        assert_eq!(cancelled["cancelled"], 1, "the watch's canceller fired");
        let (elapsed, result) = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("watch returned");
        let error = err(&result.unwrap());
        assert_eq!(error.code, ErrorCode::Cancelled);
        eprintln!(
            "cancel → watch answered in {elapsed:?}, cancel in {:?}",
            started.elapsed()
        );
        assert!(elapsed < Duration::from_secs(2));
        assert_eq!(handle.generation(), 0);
        handle.bump_gen();
        let status = ok(&req(
            &supervisor,
            &handle,
            custom("status"),
            serde_json::json!({}),
        )
        .unwrap());
        assert_eq!(
            status["branch"], "main",
            "serving again under the new generation"
        );
    });
    supervisor.close(&handle).unwrap();
}
