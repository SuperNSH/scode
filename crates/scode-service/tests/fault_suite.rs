//! Fault suite against `scode-mock-service` (one test per failure mode).
//!
//! Each test spawns the mock through a real [`Supervisor`], injects one fault and asserts the
//! typed error, the sticky quarantine, process-group cleanup and the zero-idle end state.

mod common;

use std::ffi::OsString;
use std::time::{Duration, Instant};

use common::*;
use scode_proto::ErrorCode;
use scode_service::ipc::{Op, PixelSource, Reply};
use scode_service::supervisor::{Launch, ServiceState, Supervisor, SupervisorConfig};

fn request(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    op: Op,
    timeout: Duration,
) -> scode_proto::ScodeResult<scode_service::ipc::Delivered> {
    supervisor.request(handle, op, serde_json::json!({}), timeout)
}

#[test]
fn f1_hang_deadline_kills_group_and_quarantines() {
    let _serial = serial_lock();
    let dir = scratch("hang");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let started = Instant::now();
    let handle = spawn(&supervisor, doc, args("hang")).unwrap();
    let error = request(&supervisor, &handle, Op::Status, Duration::from_millis(300)).unwrap_err();
    let elapsed = started.elapsed();
    assert_eq!(error.code, ErrorCode::Timeout);
    assert_eq!(error.message, "deadline");
    assert_eq!(error.detail.as_deref(), Some("deadline:300"), "{error:?}");
    assert!(
        elapsed >= Duration::from_millis(300) && elapsed <= Duration::from_millis(300 + 250),
        "deadline answered in {elapsed:?}"
    );
    assert_eq!(
        handle.state(),
        ServiceState::Quarantined {
            reason: "deadline 300 ms".into()
        }
    );
    assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
    assert!(
        !proc_exists(handle.pid()),
        "pid {} still exists",
        handle.pid()
    );
    assert!(wait_zero_threads(&supervisor));
    let stats = supervisor.stats();
    assert_eq!(stats.quarantined, vec![handle.key().to_string()]);
}

#[test]
fn f2_lie_payload_is_parse_and_quarantines() {
    let _serial = serial_lock();
    let dir = scratch("lie");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("lie-payload")).unwrap();
    let error = request(&supervisor, &handle, Op::Render, Duration::from_secs(2)).unwrap_err();
    assert_eq!(error.code, ErrorCode::Parse, "{error:?}");
    assert!(error.message.contains("pixel length mismatch"), "{error:?}");
    assert!(matches!(handle.state(), ServiceState::Quarantined { .. }));
    assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn f3_flood_header_rejected_and_quarantines() {
    let _serial = serial_lock();
    for value in [u32::MAX as u64, 65_537] {
        let dir = scratch("flood");
        let supervisor = Supervisor::new(config(&dir));
        let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
        let argv = args("flood-header");
        let launch = with_env(
            Launch::new_unsandboxed(doc, argv),
            "SCODE_MOCK_FLOOD",
            &value.to_string(),
        );
        let handle = supervisor.spawn(&service_id(), launch).unwrap();
        let error = request(&supervisor, &handle, Op::Status, Duration::from_secs(2)).unwrap_err();
        assert_eq!(error.code, ErrorCode::Parse, "value {value}: {error:?}");
        assert!(error.message.contains("header_len"), "{error:?}");
        assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
        assert!(wait_zero_threads(&supervisor));
    }
}

#[test]
fn f4_crash_answers_each_waiter_once_never_replays_and_stays_quarantined() {
    let _serial = serial_lock();
    let dir = scratch("crash");
    let log = dir.path().join("requests.log");
    let supervisor = std::sync::Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let launch = with_env(
        Launch::new_unsandboxed(doc, args("crash")),
        "SCODE_MOCK_LOG",
        log.to_str().unwrap(),
    );
    let handle = supervisor.spawn(&service_id(), launch).unwrap();
    let mut waiters = Vec::new();
    for _ in 0..2 {
        let supervisor = supervisor.clone();
        let handle = handle.clone();
        waiters.push(std::thread::spawn(move || {
            request(&supervisor, &handle, Op::Status, Duration::from_secs(5))
        }));
    }
    let results: Vec<_> = waiters
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    for result in &results {
        let error = result.as_ref().unwrap_err();
        // why: a waiter that arrives after the crash is refused by the sticky quarantine
        // (E_PERMISSION "is quarantined", same exit detail) instead of being settled.
        let settled = error.code == ErrorCode::Cancelled;
        let late = error.code == ErrorCode::Permission && error.message.contains("quarantined");
        assert!(settled || late, "{error:?}");
        assert!(
            error
                .detail
                .as_deref()
                .unwrap_or("")
                .contains("exit code 7"),
            "{error:?}"
        );
    }
    assert!(
        matches!(handle.state(), ServiceState::Quarantined { reason } if reason.contains("exit code 7"))
    );
    assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
    let logged = std::fs::read_to_string(&log).unwrap();
    let ids: Vec<&str> = logged.lines().collect();
    // why: two waiters race to send and the mock crashes on whichever frame lands first.
    assert!(
        ids.len() == 1 && (ids[0] == "1" || ids[0] == "2"),
        "exactly one of the two requests logged, nothing replayed: {logged:?}"
    );

    let doc_again = open_doc(&dir.path().join("a.pdf"));
    assert_eq!(
        spawn(&supervisor, doc_again, args("echo"))
            .unwrap_err()
            .code,
        ErrorCode::Permission,
        "same key must stay quarantined"
    );
    assert!(supervisor.release_quarantine(handle.key()));
    let handle2 = spawn(
        &supervisor,
        open_doc(&dir.path().join("a.pdf")),
        args("echo"),
    )
    .unwrap();
    assert_eq!(handle2.state(), ServiceState::Active);
    supervisor.close(&handle2).unwrap();
    assert!(wait_zero_threads(&supervisor));
    assert!(!supervisor.release_quarantine(handle.key()));
}

#[test]
fn f5_ignore_eof_is_killed_after_grace_and_reaped() {
    let _serial = serial_lock();
    let dir = scratch("eof");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("ignore-eof")).unwrap();
    request(&supervisor, &handle, Op::Status, Duration::from_secs(2)).unwrap();
    let started = Instant::now();
    supervisor.close(&handle).unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(200),
        "closed in {elapsed:?} without waiting the grace"
    );
    assert!(
        elapsed <= Duration::from_millis(1_500),
        "close took {elapsed:?}"
    );
    assert!(
        !proc_exists(handle.pid()),
        "zombie or survivor {}",
        handle.pid()
    );
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn f6_spawn_child_group_is_killed_on_close() {
    let _serial = serial_lock();
    let dir = scratch("child");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("spawn-child")).unwrap();
    request(&supervisor, &handle, Op::Status, Duration::from_secs(2)).unwrap();
    let sleepers = pgrep_in_group(handle.pid(), "sleep 60");
    assert_eq!(sleepers.len(), 1, "expected the mock's /bin/sleep 60");
    supervisor.close(&handle).unwrap();
    assert!(
        wait_until(Duration::from_secs(2), || pgrep_in_group(
            handle.pid(),
            "sleep 60"
        )
        .is_empty()),
        "sleep 60 survived killpg"
    );
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn f7_gen_bump_drops_stale_reply_and_answers_new_gen() {
    let _serial = serial_lock();
    let dir = scratch("gen");
    let supervisor = std::sync::Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let mut argv = args("slow");
    argv.push(OsString::from("--slow-ms"));
    argv.push(OsString::from("400"));
    let handle = spawn(&supervisor, doc, argv).unwrap();
    let stale = {
        let supervisor = supervisor.clone();
        let handle = handle.clone();
        std::thread::spawn(move || {
            request(&supervisor, &handle, Op::Render, Duration::from_secs(5))
        })
    };
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(handle.bump_gen(), 1);
    let fresh = {
        let supervisor = supervisor.clone();
        let handle = handle.clone();
        std::thread::spawn(move || {
            request(&supervisor, &handle, Op::Status, Duration::from_secs(5))
        })
    };
    let stale = stale.join().unwrap().unwrap_err();
    assert_eq!(stale.code, ErrorCode::Cancelled);
    assert_eq!(stale.detail.as_deref(), Some("generation:1"));
    let fresh = fresh.join().unwrap().unwrap();
    assert!(matches!(fresh.reply, Reply::Ok(_)));
    assert_eq!(fresh.reply.generation(), 1);
    assert!(
        wait_until(Duration::from_secs(2), || supervisor.stats().stale_dropped
            == 1),
        "stale_dropped = {}",
        supervisor.stats().stale_dropped
    );
    assert_eq!(handle.state(), ServiceState::Active);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn f8_zero_idle_processes_threads_and_reaper() {
    let _serial = serial_lock();
    let dir = scratch("idle");
    let supervisor = Supervisor::new(config(&dir));
    let before = supervisor.stats();
    assert_eq!(
        (before.active, before.threads_alive, before.reaper_alive),
        (0, 0, false)
    );
    let (_p1, doc1) = write_doc(&dir, "a.pdf", b"doc");
    let (_p2, doc2) = write_doc(&dir, "b.pdf", b"doc2");
    let h1 = spawn(&supervisor, doc1, args("echo")).unwrap();
    let h2 = spawn(&supervisor, doc2, args("echo")).unwrap();
    assert_eq!(supervisor.stats().active, 2);
    assert!(supervisor.stats().reaper_alive);
    assert_eq!(supervisor.stats().threads_alive, 3);
    request(&supervisor, &h1, Op::Status, Duration::from_secs(2)).unwrap();
    request(&supervisor, &h2, Op::Status, Duration::from_secs(2)).unwrap();
    assert_eq!(
        spawn(
            &supervisor,
            open_doc(&dir.path().join("a.pdf")),
            args("echo")
        )
        .unwrap_err()
        .code,
        ErrorCode::Conflict,
        "one process per document"
    );
    supervisor.close(&h1).unwrap();
    assert!(supervisor.stats().active == 1 && supervisor.stats().reaper_alive);
    supervisor.close(&h2).unwrap();
    assert!(wait_zero_threads(&supervisor), "{:?}", supervisor.stats());
    assert!(pgrep(MOCK).is_empty(), "mock survivors: {:?}", pgrep(MOCK));
    assert_eq!(supervisor.stats().spawned_total, 2);
}

#[test]
#[ignore = "60 s voluntary context-switch delta; run with -- --ignored"]
fn f8b_idle_supervisor_has_zero_voluntary_context_switches() {
    let _serial = serial_lock();
    struct Sample {
        supervisor_threads: usize,
        others: u64,
    }
    fn sample() -> Sample {
        let self_tid = std::fs::read_link("/proc/thread-self")
            .ok()
            .and_then(|target| target.file_name().map(|name| name.to_os_string()));
        let mut supervisor_threads = 0;
        let mut others = 0;
        for entry in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
            let tid = entry.file_name();
            let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
                continue;
            };
            let name = status
                .lines()
                .find_map(|line| line.strip_prefix("Name:"))
                .map(str::trim)
                .unwrap_or("");
            let switches = status
                .lines()
                .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
                .and_then(|value| value.trim().parse::<u64>().ok())
                .unwrap_or(0);
            if name.starts_with("scode-service") {
                supervisor_threads += 1;
            }
            let is_harness = Some(&tid) == self_tid.as_ref()
                || tid.to_string_lossy() == std::process::id().to_string();
            if !is_harness {
                others += switches;
            }
        }
        Sample {
            supervisor_threads,
            others,
        }
    }
    let dir = scratch("ctx");
    let supervisor = Supervisor::new(config(&dir));
    let (_p, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("echo")).unwrap();
    request(&supervisor, &handle, Op::Status, Duration::from_secs(2)).unwrap();
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor), "{:?}", supervisor.stats());
    std::thread::sleep(Duration::from_millis(200));
    let before = sample();
    let mut max_supervisor_threads = before.supervisor_threads;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_secs(5));
        max_supervisor_threads = max_supervisor_threads.max(sample().supervisor_threads);
    }
    let after = sample();
    assert_eq!(
        max_supervisor_threads, 0,
        "supervisor threads alive while idle"
    );
    assert_eq!(
        after.others - before.others,
        0,
        "non-harness threads made {} voluntary switches while idle",
        after.others - before.others
    );
    eprintln!(
        "f8b: 60 s idle window, supervisor threads 0, non-harness voluntary switches {}",
        after.others - before.others
    );
}

#[test]
fn f9_dispatch_panic_becomes_internal_reply_with_same_id() {
    let _serial = serial_lock();
    let dir = scratch("panic");
    let log = dir.path().join("requests.log");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let mut argv = args("panic-on-op");
    argv.push(OsString::from("--panic-op"));
    argv.push(OsString::from("status"));
    let launch = with_env(
        Launch::new_unsandboxed(doc, argv),
        "SCODE_MOCK_LOG",
        log.to_str().unwrap(),
    );
    let handle = supervisor.spawn(&service_id(), launch).unwrap();
    let delivered = request(&supervisor, &handle, Op::Status, Duration::from_secs(2)).unwrap();
    let Reply::Err(frame) = &delivered.reply else {
        panic!("expected error reply, got {:?}", delivered.reply);
    };
    assert_eq!(frame.error.code, ErrorCode::Internal);
    assert!(
        frame
            .error
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("mock panic"),
        "{:?}",
        frame.error
    );
    let logged = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        logged
            .lines()
            .last()
            .map(|line| line.parse::<u64>().unwrap()),
        Some(frame.id)
    );
    assert_eq!(handle.state(), ServiceState::Active);
    let ok = request(&supervisor, &handle, Op::Open, Duration::from_secs(2)).unwrap();
    assert!(matches!(ok.reply, Reply::Ok(_)));
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn hidden_timer_stops_service_and_show_cancels() {
    let _serial = serial_lock();
    let dir = scratch("hide");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("echo")).unwrap();
    supervisor.hide(&handle);
    assert_eq!(handle.state(), ServiceState::Hidden);
    std::thread::sleep(Duration::from_millis(80));
    supervisor.show(&handle);
    assert_eq!(handle.state(), ServiceState::Active);
    std::thread::sleep(Duration::from_millis(250));
    assert!(!handle.reaped(), "show did not cancel the timer");
    supervisor.hide(&handle);
    assert!(
        wait_until(Duration::from_secs(2), || handle.reaped()),
        "hidden service not stopped"
    );
    assert!(!proc_exists(handle.pid()));
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn shm_pixels_arrive_as_sealed_memfd_and_inline_matches_contract() {
    let _serial = serial_lock();
    let dir = scratch("shm");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("shm-pixels")).unwrap();
    let delivered = supervisor
        .request(
            &handle,
            Op::Render,
            serde_json::json!({"w": 8, "h": 4}),
            Duration::from_secs(2),
        )
        .unwrap();
    let Reply::Ok(frame) = &delivered.reply else {
        panic!("{:?}", delivered.reply);
    };
    assert_eq!(
        frame.pixels,
        Some(PixelSource::Shm(scode_service::ipc::ShmSlot {
            slot: 1,
            len: 128
        }))
    );
    assert!(delivered.pixels.is_empty());
    assert_eq!(delivered.fds.len(), 1);
    let file = std::fs::File::from(delivered.fds[0].try_clone().unwrap());
    let seals = memfd::Memfd::try_from_file(file).unwrap().seals().unwrap();
    for seal in [
        memfd::FileSeal::SealWrite,
        memfd::FileSeal::SealShrink,
        memfd::FileSeal::SealGrow,
        memfd::FileSeal::SealSeal,
    ] {
        assert!(seals.contains(&seal), "missing {seal:?}");
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::from(delivered.fds[0].try_clone().unwrap())
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes.len(), 128);
    assert!(bytes.iter().all(|byte| *byte == 0));

    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn echo_inline_pixels_and_fd0_document() {
    let _serial = serial_lock();
    let dir = scratch("echo");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"hello document");
    let handle = spawn(&supervisor, doc, args("echo")).unwrap();
    let delivered = supervisor
        .request(
            &handle,
            Op::Render,
            serde_json::json!({"w": 61, "h": 40}),
            Duration::from_secs(2),
        )
        .unwrap();
    assert_eq!(
        delivered.pixel_header(),
        Some(scode_service::ipc::PixelHeader { w: 61, h: 40 })
    );
    assert_eq!(delivered.pixels.len(), 61 * 40 * 4);
    assert!(delivered.elapsed > Duration::ZERO);
    supervisor.close(&handle).unwrap();
    let (_p, doc) = write_doc(&dir, "b.pdf", b"0123456789");
    let handle = spawn(&supervisor, doc, args("fd0")).unwrap();
    let delivered = request(&supervisor, &handle, Op::Open, Duration::from_secs(2)).unwrap();
    let Reply::Ok(frame) = delivered.reply else {
        panic!()
    };
    assert_eq!(frame.result["bytes"], 10);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn dropping_supervisor_kills_active_services() {
    let _serial = serial_lock();
    let dir = scratch("drop");
    let pid = {
        let supervisor = Supervisor::new(config(&dir));
        let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
        let handle = spawn(&supervisor, doc, args("ignore-eof")).unwrap();
        request(&supervisor, &handle, Op::Status, Duration::from_secs(2)).unwrap();
        handle.pid()
    };
    assert!(
        wait_until(Duration::from_secs(2), || !proc_exists(pid)),
        "pid {pid} survived supervisor drop"
    );
}

static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial_lock() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|guard| guard.into_inner())
}

#[test]
fn f10_cgroup_memory_max_outcome_on_this_box() {
    let dir = scratch("cgroup");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("cgroup-selftest")).unwrap();
    let delivered = request(&supervisor, &handle, Op::Status, Duration::from_secs(5)).unwrap();
    let Reply::Ok(frame) = &delivered.reply else {
        panic!("{:?}", delivered.reply);
    };
    eprintln!("cgroup selftest: {}", frame.result["cgroup"]);
    assert_eq!(
        frame.result["cgroup"]["created"], false,
        "cgroup unexpectedly available: {}",
        frame.result["cgroup"]
    );
    assert_eq!(frame.result["cgroup"]["code"], "E_UNSUPPORTED");
    let limited = Supervisor::new(SupervisorConfig {
        memory_limit: Some(256 * 1024 * 1024),
        ..config(&dir)
    });
    let stats = limited.stats();
    eprintln!("supervisor memory_limit status: {:?}", stats.memory_limit);
    assert!(
        matches!(
            stats.memory_limit,
            scode_service::supervisor::MemoryLimitStatus::MemtagOnly(_)
        ),
        "{:?}",
        stats.memory_limit
    );
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

fn logged_grandchild(log: &std::path::Path) -> Option<i32> {
    std::fs::read_to_string(log)
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("grandchild ")?.parse::<i32>().ok())
}

#[test]
fn f11_close_unblocks_a_reader_stuck_mid_frame_behind_a_detached_grandchild() {
    let _serial = serial_lock();
    let dir = scratch("wedge");
    let log = dir.path().join("requests.log");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let launch = with_env(
        Launch::new_unsandboxed(doc, args("wedge")),
        "SCODE_MOCK_LOG",
        log.to_str().unwrap(),
    );
    let handle = supervisor.spawn(&service_id(), launch).unwrap();
    let grandchild = wait_until(Duration::from_secs(3), || logged_grandchild(&log).is_some());
    assert!(
        grandchild,
        "the wedge grandchild never started: {:?}",
        std::fs::read_to_string(&log)
    );
    let pid = logged_grandchild(&log).unwrap();
    let started = Instant::now();
    let closed = supervisor.close(&handle);
    let elapsed = started.elapsed();
    let _ = std::process::Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status();
    closed.expect("close must not depend on the grandchild releasing fd 1");
    assert!(
        elapsed < Duration::from_secs(2),
        "close took {elapsed:?} while the grandchild held fd 1"
    );
    assert!(wait_zero_threads(&supervisor), "{:?}", supervisor.stats());
    assert_eq!(handle.state(), ServiceState::Closed);
    assert!(
        supervisor.quarantined().is_empty(),
        "{:?}",
        supervisor.quarantined()
    );
    let again = spawn(
        &supervisor,
        open_doc(&dir.path().join("a.pdf")),
        args("echo"),
    )
    .unwrap();
    supervisor.close(&again).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn f12_bystander_waiters_of_a_deadline_fault_answer_timeout() {
    let _serial = serial_lock();
    let dir = scratch("bystander");
    let supervisor = std::sync::Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let mut argv = args("slow");
    argv.push(OsString::from("--slow-ms"));
    argv.push(OsString::from("2000"));
    let handle = spawn(&supervisor, doc, argv).unwrap();
    let first = {
        let supervisor = supervisor.clone();
        let handle = handle.clone();
        std::thread::spawn(move || {
            request(&supervisor, &handle, Op::Render, Duration::from_millis(300))
        })
    };
    std::thread::sleep(Duration::from_millis(50));
    let started = Instant::now();
    let bystander = request(&supervisor, &handle, Op::Status, Duration::from_secs(5)).unwrap_err();
    let waited = started.elapsed();
    let first = first.join().unwrap().unwrap_err();
    assert_eq!(first.code, ErrorCode::Timeout, "{first:?}");
    assert_eq!(first.detail.as_deref(), Some("deadline:300"), "{first:?}");
    assert_eq!(bystander.code, ErrorCode::Timeout, "{bystander:?}");
    assert_eq!(bystander.message, "service faulted");
    assert!(
        waited < Duration::from_secs(1),
        "the bystander waited {waited:?} for a fault raised at 300 ms"
    );
    assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn f13_bump_gen_sends_cancel_to_the_service_and_keeps_it_healthy() {
    let _serial = serial_lock();
    let dir = scratch("cancel");
    let log = dir.path().join("requests.log");
    let supervisor = std::sync::Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let mut argv = args("slow");
    argv.push(OsString::from("--slow-ms"));
    argv.push(OsString::from("300"));
    let launch = with_env(
        Launch::new_unsandboxed(doc, argv),
        "SCODE_MOCK_LOG",
        log.to_str().unwrap(),
    );
    let handle = supervisor.spawn(&service_id(), launch).unwrap();
    let stale = {
        let supervisor = supervisor.clone();
        let handle = handle.clone();
        std::thread::spawn(move || {
            request(&supervisor, &handle, Op::Render, Duration::from_secs(5))
        })
    };
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(handle.bump_gen(), 1);
    assert_eq!(
        stale.join().unwrap().unwrap_err().code,
        ErrorCode::Cancelled
    );
    assert!(
        wait_until(Duration::from_secs(2), || {
            std::fs::read_to_string(&log)
                .map(|text| text.contains("cancel 0"))
                .unwrap_or(false)
        }),
        "the service never received a cancel for generation 0: {:?}",
        std::fs::read_to_string(&log)
    );
    let fresh = request(&supervisor, &handle, Op::Status, Duration::from_secs(5)).unwrap();
    assert!(matches!(fresh.reply, Reply::Ok(_)), "{:?}", fresh.reply);
    assert_eq!(fresh.reply.generation(), 1);
    assert_eq!(handle.state(), ServiceState::Active);
    assert!(supervisor.quarantined().is_empty());
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn f14_requests_racing_bump_gen_are_never_stranded() {
    let _serial = serial_lock();
    let dir = scratch("race");
    let supervisor = std::sync::Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("echo")).unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let bumper = scope.spawn(|| {
            let mut bumps = 0u32;
            while !stop.load(std::sync::atomic::Ordering::Acquire) {
                handle.bump_gen();
                bumps += 1;
                std::thread::sleep(Duration::from_micros(200));
            }
            bumps
        });
        let requesters: Vec<_> = (0..3)
            .map(|_| {
                scope.spawn(|| {
                    for _ in 0..200 {
                        let result = supervisor.request(
                            &handle,
                            Op::Status,
                            serde_json::json!({}),
                            Duration::from_millis(500),
                        );
                        assert!(
                            result.is_ok()
                                || matches!(
                                    result.as_ref().unwrap_err().code,
                                    ErrorCode::Cancelled
                                ),
                            "{result:?}"
                        );
                    }
                })
            })
            .collect();
        for requester in requesters {
            requester.join().unwrap();
        }
        stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = bumper.join().unwrap();
    });
    assert_eq!(
        handle.state(),
        ServiceState::Active,
        "{:?}",
        supervisor.stats()
    );
    assert!(supervisor.quarantined().is_empty());
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}
