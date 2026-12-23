//! Review C: supervisor — orphan prevention vs `setsid` grandchildren, `gen` ahead of the
//! current generation, zero-length fd messages, unknown ids, quarantine races, drop paths.

mod common;

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use scode_proto::{ErrorCode, ScodeError};
use scode_service::ipc::{Op, Reply};
use scode_service::supervisor::{Launch, ServiceState, Supervisor};

static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|guard| guard.into_inner())
}

fn pyagent() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/review_pyagent.py")
}

fn scratch_py(tag: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix(&format!("scode-review-{tag}-"))
        .tempdir_in(std::env::temp_dir())
        .expect("scratch dir");
    std::fs::create_dir_all(dir.path().join("services")).unwrap();
    std::fs::set_permissions(pyagent(), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(pyagent(), dir.path().join("services").join(MOCK)).unwrap();
    dir
}

fn spawn_py(
    supervisor: &Supervisor,
    dir: &tempfile::TempDir,
    doc: OwnedFd,
    mode: &str,
) -> scode_proto::ScodeResult<scode_service::supervisor::ServiceHandle> {
    let mut launch = Launch::new_unsandboxed(doc, vec![OsString::from(mode)]);
    launch.env.push((
        OsString::from("REVIEW_TMP"),
        dir.path().as_os_str().to_os_string(),
    ));
    supervisor.spawn(&service_id(), launch)
}

fn zombie(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map(|stat| stat.rsplit(')').next().unwrap_or("").starts_with(" Z"))
        .unwrap_or(false)
}

fn scode_threads() -> usize {
    let mut count = 0;
    for entry in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
        let status = std::fs::read_to_string(entry.path().join("status")).unwrap_or_default();
        if status
            .lines()
            .any(|line| line.starts_with("Name:") && line.contains("scode-service"))
        {
            count += 1;
        }
    }
    count
}

fn kill_review_sleepers() {
    let _ = std::process::Command::new("pkill")
        .args(["-f", "sleep 321"])
        .output();
}

#[test]
fn c1_f01_setsid_grandchild_holding_the_socket_blocks_close_forever() {
    let _serial = serial();
    let dir = scratch_py("setsid");
    let supervisor = Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn_py(&supervisor, &dir, doc, "setsid-grandchild").unwrap();
    let pid = handle.pid();
    assert!(
        wait_until(Duration::from_secs(2), || zombie(pid)),
        "child {pid} not a zombie"
    );
    let closer = {
        let supervisor = supervisor.clone();
        let handle = handle.clone();
        std::thread::spawn(move || supervisor.close(&handle))
    };
    let finished = wait_until(Duration::from_secs(4), || closer.is_finished());
    let survivors = pgrep("sleep 321");
    let threads = scode_threads();
    kill_review_sleepers();
    if !finished {
        eprintln!(
            "c1: close() still blocked after 4 s; sleeper survivors {survivors:?}; scode threads {threads}"
        );
    }
    assert!(
        finished,
        "close() did not return within 4 s while `setsid sleep 321` held fd 1"
    );
    let _ = closer.join();
}

#[test]
fn c2_f01_drop_with_setsid_grandchild_leaks_threads() {
    let _serial = serial();
    let dir = scratch_py("setsid-drop");
    let before = scode_threads();
    let pid = {
        let supervisor = Supervisor::new(config(&dir));
        let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
        let handle = spawn_py(&supervisor, &dir, doc, "setsid-grandchild").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        handle.pid()
    };
    std::thread::sleep(Duration::from_millis(500));
    let after = scode_threads();
    let still_present = proc_exists(pid);
    let survivors = pgrep("sleep 321");
    eprintln!(
        "c2: scode threads before {before}, 500 ms after Drop (grandchild alive) {after}; child {pid} still present: {still_present}; survivors {survivors:?}"
    );
    kill_review_sleepers();
    assert_eq!(after, before, "threads survived Drop for Supervisor");
    assert!(!still_present, "child {pid} never reaped");
}

#[test]
fn c3_f02_reply_with_gen_ahead_of_current_is_dropped() {
    let _serial = serial();
    let dir = scratch_py("gen");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn_py(&supervisor, &dir, doc, "gen-ahead").unwrap();
    let started = Instant::now();
    let result = supervisor.request(
        &handle,
        Op::Status,
        serde_json::json!({}),
        Duration::from_millis(500),
    );
    let error = result.expect_err("a reply with gen ahead of the current gen was delivered");
    eprintln!(
        "c3: request at gen {} answered with {:?} after {:?}; stale_dropped {}",
        handle.generation(),
        (error.code, error.detail.clone()),
        started.elapsed(),
        supervisor.stats().stale_dropped
    );
    assert_eq!(error.code, ErrorCode::Timeout);
    assert_eq!(error.detail.as_deref(), Some("deadline:500"), "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(
        wait_until(Duration::from_secs(2), || supervisor.stats().stale_dropped
            == 1),
        "stale_dropped = {}",
        supervisor.stats().stale_dropped
    );
    assert!(matches!(handle.state(), ServiceState::Quarantined { .. }));
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn c4_zero_length_fd_message_does_not_disturb_the_reader() {
    let _serial = serial();
    let dir = scratch_py("zerolen");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn_py(&supervisor, &dir, doc, "zero-length-fd").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(proc_exists(handle.pid()));
    let delivered = supervisor
        .request(
            &handle,
            Op::Status,
            serde_json::json!({}),
            Duration::from_millis(2000),
        )
        .unwrap();
    assert!(matches!(delivered.reply, Reply::Ok(_)));
    eprintln!(
        "c4: request after a zero-length fd message answered; fds delivered with it: {}",
        delivered.fds.len()
    );
    assert_eq!(handle.state(), ServiceState::Active);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn c5_f06_non_memfd_fd_is_a_protocol_violation_not_the_shm_slot() {
    let dir = scratch_py("nonmemfd");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn_py(&supervisor, &dir, doc, "non-memfd-fd").unwrap();
    let error = supervisor
        .request(
            &handle,
            Op::Status,
            serde_json::json!({}),
            Duration::from_secs(2),
        )
        .expect_err("a linked regular file was handed over as the shm slot");
    assert_eq!(error.code, ErrorCode::Parse, "{error:?}");
    assert!(
        error
            .message
            .starts_with("shm slot is not a sealed memfd: shm slot is a linked file"),
        "{error:?}"
    );
    assert!(matches!(handle.state(), ServiceState::Quarantined { .. }));
    assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
    assert!(!proc_exists(handle.pid()), "the faulting service survived");
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn c7_unknown_reply_id_is_ignored_and_the_real_reply_is_delivered() {
    let _serial = serial();
    let dir = scratch_py("unknownid");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn_py(&supervisor, &dir, doc, "unknown-id-then-answer").unwrap();
    let delivered = supervisor
        .request(
            &handle,
            Op::Status,
            serde_json::json!({}),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(matches!(delivered.reply, Reply::Ok(_)));
    assert_eq!(handle.state(), ServiceState::Active);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn c8_late_reply_after_the_deadline_is_dropped_and_service_quarantined() {
    let _serial = serial();
    let dir = scratch_py("late");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn_py(&supervisor, &dir, doc, "late-reply").unwrap();
    let started = Instant::now();
    let error = supervisor
        .request(
            &handle,
            Op::Status,
            serde_json::json!({}),
            Duration::from_millis(200),
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout);
    assert_eq!(error.message, "deadline");
    assert_eq!(error.detail.as_deref(), Some("deadline:200"), "{error:?}");
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "{:?}",
        started.elapsed()
    );
    assert!(matches!(handle.state(), ServiceState::Quarantined { .. }));
    assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
    assert!(!proc_exists(handle.pid()), "late-reply service survived");
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn c9_many_waiters_mixed_deadlines_are_each_settled_exactly_once() {
    let _serial = serial();
    let dir = scratch_py("crash");
    let supervisor = Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn_py(&supervisor, &dir, doc, "crash-after").unwrap();
    let mut threads = Vec::new();
    for (index, timeout) in [50u64, 100, 250, 1000, 5000].iter().enumerate() {
        let supervisor = supervisor.clone();
        let handle = handle.clone();
        threads.push(std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(index as u64 * 10));
            let result: Result<scode_service::ipc::Delivered, ScodeError> = supervisor.request(
                &handle,
                Op::Status,
                serde_json::json!({}),
                Duration::from_millis(*timeout),
            );
            (
                index,
                result
                    .map(|_| ())
                    .map_err(|e| (e.code, e.detail.unwrap_or_default())),
            )
        }));
    }
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    for (index, result) in &results {
        let Err((code, detail)) = result else {
            panic!("waiter {index} unexpectedly succeeded");
        };
        assert!(
            matches!(
                code,
                ErrorCode::Timeout | ErrorCode::Cancelled | ErrorCode::Permission
            ),
            "{result:?}"
        );
        let _ = detail;
    }
    assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
    assert!(!proc_exists(handle.pid()), "crashed service survived");
    assert!(wait_zero_threads(&supervisor));
    assert_eq!(supervisor.stats().quarantined.len(), 1);
}

#[test]
fn c10_release_quarantine_racing_spawn_keeps_one_process_per_key() {
    let _serial = serial();
    let dir = scratch_py("race");
    let supervisor = Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let first = spawn_py(&supervisor, &dir, doc, "exit-on-request").unwrap();
    assert!(
        supervisor
            .request(
                &first,
                Op::Status,
                serde_json::json!({}),
                Duration::from_secs(2)
            )
            .is_err()
    );
    assert!(wait_until(Duration::from_secs(2), || first.reaped()));
    assert!(matches!(first.state(), ServiceState::Quarantined { .. }));
    let key = first.key().clone();
    let mut racers = Vec::new();
    for _ in 0..8 {
        let supervisor = supervisor.clone();
        let dir_doc = open_doc(&dir.path().join("a.pdf"));
        let key = key.clone();
        let tmp = dir.path().as_os_str().to_os_string();
        racers.push(std::thread::spawn(move || {
            supervisor.release_quarantine(&key);
            let mut launch =
                Launch::new_unsandboxed(dir_doc, vec![OsString::from("exit-on-request")]);
            launch.env.push((OsString::from("REVIEW_TMP"), tmp));
            let spawned = supervisor.spawn(&service_id(), launch);
            if let Ok(handle) = &spawned {
                let _ = supervisor.request(
                    handle,
                    Op::Status,
                    serde_json::json!({}),
                    Duration::from_millis(300),
                );
                let _ = supervisor.close(handle);
            }
            spawned.map(|_| ()).map_err(|e| e.code)
        }));
    }
    let outcomes: Vec<_> = racers.into_iter().map(|t| t.join().unwrap()).collect();
    for (index, outcome) in outcomes.iter().enumerate() {
        assert!(
            outcome.is_ok()
                || matches!(
                    outcome,
                    Err(ErrorCode::Permission | ErrorCode::Conflict | ErrorCode::Io)
                ),
            "racer {index}: {outcome:?}"
        );
    }
    assert!(
        wait_until(Duration::from_secs(3), || {
            let stats = supervisor.stats();
            stats.active == 0 && stats.threads_alive == 0
        }),
        "{:?}",
        supervisor.stats()
    );
    assert!(
        pgrep("review_pyagent.py").is_empty(),
        "survivors: {:?}",
        pgrep("review_pyagent.py")
    );
}
