//! Audit v3 fix pass (`fix/service`): one red-first test per finding in `scode-service` that a
//! process-level test can express — H3 (oversized request, ok reply, error reply), M8 (a thread
//! that cannot start), M9 (EINTR), M12 (`bump_gen` on a full socket), M14 (deadline from the job
//! start), M15 (quarantine identity), the request/close race and the `~` font dirs.

mod common;

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use scode_proto::ErrorCode;
use scode_service::child::{Answer, run_concurrent_on};
use scode_service::ipc::{Channel, Frame, Limits, Op, Reply, Request};
use scode_service::supervisor::{Launch, ServiceState, Supervisor, SupervisorConfig};

static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|guard| guard.into_inner())
}

fn request(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    op: Op,
    params: serde_json::Value,
    timeout: Duration,
) -> scode_proto::ScodeResult<scode_service::ipc::Delivered> {
    supervisor.request(handle, op, params, timeout)
}

fn watchdog<T: Send + 'static>(
    bound: Duration,
    body: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let thread = std::thread::spawn(body);
    let waiter = std::thread::spawn(move || thread.join());
    wait_until(bound, || waiter.is_finished()).then(|| waiter.join().unwrap().unwrap())
}

fn memfd_doc(name: &str) -> OwnedFd {
    let memfd = memfd::MemfdOptions::new().create(name).expect("memfd");
    memfd.into_file().into()
}

fn err_of(frame: &scode_service::ipc::wire::ReplyErrFrame) -> &scode_service::ipc::WireError {
    &frame.error
}

fn assert_healthy(supervisor: &Supervisor, handle: &scode_service::supervisor::ServiceHandle) {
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

#[test]
fn h3_oversized_request_is_answered_not_faulted() {
    let _serial = serial();
    let dir = scratch("h3-req");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("echo")).unwrap();
    let delivered = request(
        &supervisor,
        &handle,
        Op::Custom("prompt".into()),
        serde_json::json!({ "prompt": "p".repeat(70_000) }),
        Duration::from_secs(5),
    )
    .unwrap_or_else(|error| {
        panic!(
            "a 70 KB request must be answered: {error:?}; state {:?}",
            handle.state()
        )
    });
    let Reply::Ok(frame) = &delivered.reply else {
        panic!("{:?}", delivered.reply)
    };
    assert_eq!(
        frame.result["params"]["prompt"].as_str().map(str::len),
        Some(70_000)
    );
    assert_healthy(&supervisor, &handle);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn h3_oversized_ok_reply_with_pixels_is_e_unsupported_and_the_service_stays_healthy() {
    let _serial = serial();
    let dir = scratch("h3-ok");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("big-pixel-reply")).unwrap();
    let started = Instant::now();
    let delivered = request(
        &supervisor,
        &handle,
        Op::Render,
        serde_json::json!({ "n": 70_000 }),
        Duration::from_secs(2),
    )
    .unwrap_or_else(|error| {
        panic!(
            "an oversized pixel reply must be answered, not dropped: {error:?}; state {:?}",
            handle.state()
        )
    });
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "answered after {:?}",
        started.elapsed()
    );
    let Reply::Err(frame) = &delivered.reply else {
        panic!("expected an error reply, got {:?}", delivered.reply)
    };
    assert_eq!(err_of(frame).code, ErrorCode::Unsupported, "{frame:?}");
    assert_eq!(err_of(frame).message, "reply too large", "{frame:?}");
    assert_healthy(&supervisor, &handle);
    let small = request(
        &supervisor,
        &handle,
        Op::Render,
        serde_json::json!({ "n": 10 }),
        Duration::from_secs(2),
    )
    .unwrap();
    assert!(small.pixel_header().is_some(), "{:?}", small.reply);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn h3_oversized_error_reply_is_e_unsupported_and_the_service_stays_healthy() {
    let _serial = serial();
    let dir = scratch("h3-err");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("big-error-hostile")).unwrap();
    let started = Instant::now();
    let delivered = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "n": 70_000 }),
        Duration::from_secs(2),
    )
    .unwrap_or_else(|error| {
        panic!(
            "an oversized error reply must be answered, not kill the service: {error:?}; state {:?}",
            handle.state()
        )
    });
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "answered after {:?}",
        started.elapsed()
    );
    let Reply::Err(frame) = &delivered.reply else {
        panic!("expected an error reply, got {:?}", delivered.reply)
    };
    assert_eq!(err_of(frame).code, ErrorCode::Unsupported, "{frame:?}");
    assert_eq!(err_of(frame).message, "reply too large", "{frame:?}");
    assert_healthy(&supervisor, &handle);
    let small = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "n": 10 }),
        Duration::from_secs(2),
    )
    .unwrap();
    let Reply::Err(small) = &small.reply else {
        panic!("{:?}", small.reply)
    };
    assert_eq!(err_of(small).code, ErrorCode::Io, "{small:?}");
    assert_eq!(err_of(small).message, "\u{0001}".repeat(10));
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn h3_oversized_plain_error_reply_is_capped_and_keeps_its_code() {
    let _serial = serial();
    let dir = scratch("h3-cap");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("big-error")).unwrap();
    let delivered = request(
        &supervisor,
        &handle,
        Op::Find,
        serde_json::json!({ "n": 70_000 }),
        Duration::from_secs(2),
    )
    .unwrap_or_else(|error| {
        panic!(
            "a 70 KB error must be answered, not kill the service: {error:?}; state {:?}",
            handle.state()
        )
    });
    let Reply::Err(frame) = &delivered.reply else {
        panic!("expected an error reply, got {:?}", delivered.reply)
    };
    assert_eq!(err_of(frame).code, ErrorCode::NotFound, "{frame:?}");
    assert_eq!(err_of(frame).message, "m".repeat(4096));
    let detail = "d".repeat(16_384);
    assert_eq!(err_of(frame).detail.as_deref(), Some(detail.as_str()));
    assert_healthy(&supervisor, &handle);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn h3_oversized_ok_reply_travels_in_the_payload() {
    let _serial = serial();
    let dir = scratch("h3-pay");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("big-reply")).unwrap();
    let started = Instant::now();
    let delivered = request(
        &supervisor,
        &handle,
        Op::Export,
        serde_json::json!({ "n": 200_000 }),
        Duration::from_secs(2),
    )
    .unwrap_or_else(|error| {
        panic!(
            "a 200 KB reply must travel in the payload: {error:?}; state {:?}",
            handle.state()
        )
    });
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "answered after {:?}",
        started.elapsed()
    );
    let Reply::Ok(frame) = &delivered.reply else {
        panic!("{:?}", delivered.reply)
    };
    assert_eq!(frame.result["blob"].as_str().map(str::len), Some(200_000));
    assert_healthy(&supervisor, &handle);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

fn m8_scenario(kind: scode_service::supervisor::ThreadKind, tag: &str) {
    let dir = scratch(tag);
    let supervisor = Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    scode_service::supervisor::fail_thread_spawns(Some(kind));
    let outcome = watchdog(Duration::from_secs(3), {
        let supervisor = supervisor.clone();
        move || supervisor.spawn(&service_id(), Launch::new_unsandboxed(doc, args("echo")))
    });
    scode_service::supervisor::fail_thread_spawns(None);
    let result = outcome.expect("spawn() deadlocked when a supervisor thread could not start");
    let error = result.expect_err("spawn must fail when its thread cannot start");
    assert_eq!(error.code, ErrorCode::Io, "{error:?}");
    let thread = match kind {
        scode_service::supervisor::ThreadKind::Reader => "reader",
        scode_service::supervisor::ThreadKind::Timer => "timer",
    };
    assert!(error.message.contains(thread), "{error:?}");
    assert!(
        supervisor.quarantined().is_empty(),
        "a host-side thread failure must not quarantine: {:?}",
        supervisor.quarantined()
    );
    assert_eq!(supervisor.stats().active, 0);
    assert!(
        wait_until(Duration::from_secs(2), || {
            let stats = supervisor.stats();
            stats.threads_alive == 0 && !stats.reaper_alive
        }),
        "threads outlived the failed spawn: {:?}",
        supervisor.stats()
    );
    assert!(
        wait_until(Duration::from_secs(2), || pgrep(MOCK).is_empty()),
        "the child survived its failed spawn: {:?}",
        pgrep(MOCK)
    );
    let handle = spawn(
        &supervisor,
        open_doc(&dir.path().join("a.pdf")),
        args("echo"),
    )
    .expect("the key must be free after a failed spawn");
    request(
        &supervisor,
        &handle,
        Op::Status,
        serde_json::json!({}),
        Duration::from_secs(2),
    )
    .unwrap();
    assert_healthy(&supervisor, &handle);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn m8_a_reader_thread_that_cannot_start_removes_the_service_and_kills_the_child() {
    let _serial = serial();
    m8_scenario(scode_service::supervisor::ThreadKind::Reader, "m8-reader");
}

#[test]
fn m8_a_timer_thread_that_cannot_start_removes_the_service_and_kills_the_child() {
    let _serial = serial();
    m8_scenario(scode_service::supervisor::ThreadKind::Timer, "m8-timer");
}

#[cfg(target_arch = "x86_64")]
mod eintr {
    fn syscall6(nr: u64, a: i64, b: i64, c: i64, d: i64, e: i64, f: i64) -> i64 {
        let r: i64;
        unsafe {
            std::arch::asm!(
                "syscall",
                inlateout("rax") nr => r,
                in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e, in("r9") f,
                lateout("rcx") _, lateout("r11") _,
            );
        }
        r
    }

    core::arch::global_asm!(
        ".text",
        ".globl scode_audit_restorer",
        "scode_audit_restorer:",
        "mov rax, 15",
        "syscall",
    );

    unsafe extern "C" {
        #[link_name = "scode_audit_restorer"]
        fn restorer();
    }

    extern "C" fn ignore(_signal: i32) {}

    const RT_SIGACTION: u64 = 13;
    const TGKILL: u64 = 234;
    const SIGALRM: i64 = 14;
    const SA_RESTORER: u64 = 0x0400_0000;

    #[repr(C)]
    struct Sigaction {
        handler: usize,
        flags: u64,
        restorer: usize,
        mask: u64,
    }

    /// Installs a no-op SIGALRM handler **without** `SA_RESTART`, so every blocking syscall it
    /// interrupts fails with EINTR.
    pub fn install_handler() {
        let action = Sigaction {
            handler: ignore as *const () as usize,
            flags: SA_RESTORER,
            restorer: restorer as *const () as usize,
            mask: 0,
        };
        let installed = syscall6(
            RT_SIGACTION,
            SIGALRM,
            &action as *const Sigaction as i64,
            0,
            8,
            0,
            0,
        );
        assert!(installed >= 0, "rt_sigaction → {}", -installed);
    }

    /// Restores `SIG_DFL` for SIGALRM and disarms the timer.
    pub fn disarm() {
        let action = Sigaction {
            handler: 0,
            flags: 0,
            restorer: 0,
            mask: 0,
        };
        let restored = syscall6(
            RT_SIGACTION,
            SIGALRM,
            &action as *const Sigaction as i64,
            0,
            8,
            0,
            0,
        );
        assert!(restored >= 0);
    }

    /// Sends SIGALRM to exactly one thread of this process, the way a profiler's sampler
    /// would; a thread that is already gone is silently skipped.
    pub fn signal_thread(pid: i32, tid: i32) {
        let _ = syscall6(TGKILL, pid as i64, tid as i64, SIGALRM, 0, 0, 0);
    }

    pub fn tid() -> i32 {
        let link = std::fs::read_link("/proc/thread-self").unwrap();
        link.file_name().unwrap().to_str().unwrap().parse().unwrap()
    }
}

fn thread_tid(name: &str) -> Option<i32> {
    std::fs::read_dir("/proc/self/task")
        .ok()?
        .flatten()
        .find_map(|task| {
            let comm = std::fs::read_to_string(task.path().join("comm")).ok()?;
            (comm.trim() == name)
                .then(|| task.file_name().to_str()?.parse().ok())
                .flatten()
        })
}

#[cfg(target_arch = "x86_64")]
#[test]
fn m9_channel_recv_retries_on_eintr() {
    let _serial = serial();
    let (host, mut service) = Channel::pair(Limits::default()).unwrap();
    let me = eintr::tid();
    eintr::install_handler();
    let writer = std::thread::spawn(move || {
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(250) {
            eintr::signal_thread(std::process::id() as i32, me);
            std::thread::sleep(Duration::from_millis(1));
        }
        host.send_frame(&Frame::json(
            serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}}),
        ))
        .unwrap();
        host.shutdown_write().unwrap();
    });
    let started = Instant::now();
    let result = service.recv();
    let received = result.expect("recv must not fail on EINTR");
    assert!(received.is_some());
    assert!(
        started.elapsed() >= Duration::from_millis(240),
        "answered after {:?}",
        started.elapsed()
    );
    assert!(service.recv().unwrap().is_none());
    writer.join().unwrap();
    eintr::disarm();
}

#[cfg(target_arch = "x86_64")]
#[test]
fn m9_supervisor_reader_survives_eintr_in_poll() {
    let _serial = serial();
    let dir = scratch("m9-poll");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("echo")).unwrap();
    let reader = wait_until(Duration::from_secs(2), || {
        thread_tid("scode-service-r").is_some()
    })
    .then(|| thread_tid("scode-service-r").unwrap())
    .expect("reader thread");
    eintr::install_handler();
    let alarm = std::thread::spawn(move || {
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(300) {
            eintr::signal_thread(std::process::id() as i32, reader);
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let delivered = request(
        &supervisor,
        &handle,
        Op::Status,
        serde_json::json!({}),
        Duration::from_secs(2),
    );
    alarm.join().unwrap();
    eintr::disarm();
    let delivered =
        delivered.expect("a SIGALRM during poll must not count as a dead service (EINTR)");
    assert!(matches!(delivered.reply, Reply::Ok(_)));
    assert_healthy(&supervisor, &handle);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[cfg(target_arch = "x86_64")]
#[test]
fn m9_concurrent_child_loop_survives_eintr_in_poll() {
    let _serial = serial();
    let (mut host, service) = Channel::pair(Limits::default()).unwrap();
    let (tid_tx, tid_rx) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        tid_tx.send(eintr::tid()).unwrap();
        run_concurrent_on(service, |request: &Request| {
            Ok(Answer::from(serde_json::json!({ "op": request.op })))
        })
    });
    let tid = tid_rx.recv().unwrap();
    eintr::install_handler();
    let alarm = std::thread::spawn(move || {
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(300) {
            eintr::signal_thread(std::process::id() as i32, tid);
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    std::thread::sleep(Duration::from_millis(50));
    host.send_frame(&Frame::json(
        serde_json::to_value(Request::new(1, 0, Op::Status, serde_json::json!({}))).unwrap(),
    ))
    .unwrap();
    let received = host
        .recv()
        .expect("a SIGALRM during poll must not end the service loop (EINTR)")
        .expect("reply");
    assert_eq!(received.frame.header["id"], 1);
    alarm.join().unwrap();
    eintr::disarm();
    host.shutdown_write().unwrap();
    assert_eq!(server.join().unwrap(), std::process::ExitCode::SUCCESS);
}

/// Issues one 50 KB request per thread until the service's socket buffer (208 KiB by default)
/// is full and the surplus writers block inside `send`, holding the channel's writer lock.
fn fill_socket(
    supervisor: &Arc<Supervisor>,
    handle: &scode_service::supervisor::ServiceHandle,
) -> Vec<std::thread::JoinHandle<scode_proto::ScodeResult<scode_service::ipc::Delivered>>> {
    let padding = "x".repeat(50_000);
    let fillers: Vec<_> = (0..24)
        .map(|_| {
            let supervisor = supervisor.clone();
            let handle = handle.clone();
            let padding = padding.clone();
            std::thread::spawn(move || {
                supervisor.request(
                    &handle,
                    Op::Status,
                    serde_json::json!({ "padding": padding }),
                    Duration::from_secs(30),
                )
            })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(500));
    fillers
}

#[test]
fn m12_bump_gen_never_blocks_on_a_full_socket() {
    let _serial = serial();
    let dir = scratch("m12");
    let supervisor = Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("hang")).unwrap();
    let fillers = fill_socket(&supervisor, &handle);
    let blocked_writing = fillers.iter().filter(|f| !f.is_finished()).count();
    assert_eq!(blocked_writing, 24, "the fillers should all be stuck");
    let bumper = {
        let handle = handle.clone();
        std::thread::spawn(move || handle.bump_gen())
    };
    let finished = wait_until(Duration::from_secs(2), || bumper.is_finished());
    let _ = supervisor.close(&handle);
    for filler in fillers {
        let _ = filler.join();
    }
    assert!(
        finished,
        "bump_gen blocked on a full socket: the waiters were released but the caller hung"
    );
    assert!(bumper.join().unwrap() >= 1);
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn m14_request_deadline_starts_when_the_service_starts_the_job() {
    let _serial = serial();
    let dir = scratch("m14");
    let supervisor = Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let mut argv = args("slow");
    argv.push(OsString::from("--slow-ms"));
    argv.push(OsString::from("600"));
    let handle = spawn(&supervisor, doc, argv).unwrap();
    let first = {
        let supervisor = supervisor.clone();
        let handle = handle.clone();
        std::thread::spawn(move || {
            request(
                &supervisor,
                &handle,
                Op::Render,
                serde_json::json!({}),
                Duration::from_secs(3),
            )
        })
    };
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    let queued = request(
        &supervisor,
        &handle,
        Op::Status,
        serde_json::json!({}),
        Duration::from_millis(900),
    );
    let waited = started.elapsed();
    let first = first.join().unwrap();
    let queued = queued.expect(
        "a request queued 100 ms behind a 600 ms job must not time out: 900 ms of deadline counted from the job start, not the enqueue",
    );
    assert!(matches!(queued.reply, Reply::Ok(_)));
    assert!(first.is_ok(), "{first:?}");
    assert!(
        waited >= Duration::from_millis(1_000),
        "the queued job answered after {waited:?}"
    );
    assert_healthy(&supervisor, &handle);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn m15_quarantine_sticks_for_an_explicit_identity_across_fresh_memfds() {
    let _serial = serial();
    let dir = scratch("m15");
    let supervisor = Supervisor::new(config(&dir));
    let identity = "sha256:9f2c".to_owned();
    let first = supervisor
        .spawn(
            &service_id(),
            Launch::with_identity(memfd_doc("m15-a"), args("crash"), identity.clone()),
        )
        .unwrap();
    assert_eq!(first.key().to_string(), "scode-mock-service:sha256:9f2c");
    let error = request(
        &supervisor,
        &first,
        Op::Status,
        serde_json::json!({}),
        Duration::from_secs(2),
    )
    .unwrap_err();
    assert!(
        error
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("exit code 7")),
        "{error:?}"
    );
    assert!(wait_until(Duration::from_secs(2), || first.reaped()));
    assert!(matches!(first.state(), ServiceState::Quarantined { .. }));
    let again = supervisor.spawn(
        &service_id(),
        Launch::with_identity(memfd_doc("m15-b"), args("echo"), identity),
    );
    let error = again.expect_err("a fresh memfd must not launder the quarantine key");
    assert_eq!(error.code, ErrorCode::Permission, "{error:?}");
    assert!(supervisor.release_quarantine(first.key()));
    let live = supervisor
        .spawn(
            &service_id(),
            Launch::with_identity(memfd_doc("m15-c"), args("echo"), "sha256:9f2c"),
        )
        .unwrap();
    assert_eq!(live.key(), first.key());
    let duplicate = supervisor.spawn(
        &service_id(),
        Launch::with_identity(memfd_doc("m15-d"), args("echo"), "sha256:9f2c"),
    );
    assert_eq!(duplicate.unwrap_err().code, ErrorCode::Conflict);
    let other = supervisor.spawn(
        &service_id(),
        Launch::with_identity(memfd_doc("m15-e"), args("echo"), "sha256:other"),
    );
    assert!(other.is_ok(), "another identity is another key");
    for handle in [live, other.unwrap()] {
        supervisor.close(&handle).unwrap();
    }
    assert!(wait_zero_threads(&supervisor));
}

/// Without an identity the key is the document fd: a fresh memfd is a fresh key by design.
#[test]
fn m15_without_identity_the_document_fd_is_the_key() {
    let _serial = serial();
    let dir = scratch("m15-doc");
    let supervisor = Supervisor::new(config(&dir));
    let (path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let first = spawn(&supervisor, doc, args("crash")).unwrap();
    assert!(first.key().to_string().starts_with("scode-mock-service:"));
    let _ = request(
        &supervisor,
        &first,
        Op::Status,
        serde_json::json!({}),
        Duration::from_secs(2),
    )
    .unwrap_err();
    assert!(wait_until(Duration::from_secs(2), || first.reaped()));
    let again = spawn(&supervisor, open_doc(&path), args("echo"));
    assert_eq!(again.unwrap_err().code, ErrorCode::Permission);
}

#[test]
fn low_request_racing_close_never_quarantines_the_key() {
    let _serial = serial();
    let dir = scratch("low-close");
    let supervisor = Arc::new(Supervisor::new(config(&dir)));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("hang")).unwrap();
    let fillers = fill_socket(&supervisor, &handle);
    let late = {
        let supervisor = supervisor.clone();
        let handle = handle.clone();
        std::thread::spawn(move || {
            request(
                &supervisor,
                &handle,
                Op::Status,
                serde_json::json!({}),
                Duration::from_secs(10),
            )
        })
    };
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !late.is_finished(),
        "the request should be stuck behind the full socket"
    );
    let closed = supervisor.close(&handle);
    let late = late.join().unwrap();
    for filler in fillers {
        let _ = filler.join();
    }
    closed.expect("close must succeed");
    assert!(
        matches!(late, Err(ref error) if error.code == ErrorCode::Cancelled && error.message == "service closed"),
        "{late:?}"
    );
    assert_eq!(
        handle.state(),
        ServiceState::Closed,
        "{:?}",
        supervisor.stats()
    );
    assert!(
        supervisor.quarantined().is_empty(),
        "a host-initiated close quarantined the key: {:?}",
        supervisor.quarantined()
    );
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn low_show_racing_the_hidden_timer_keeps_the_service() {
    let _serial = serial();
    let dir = scratch("low-show");
    let mut wrongly_closed = 0;
    for round in 0..300 {
        let supervisor = Supervisor::new(SupervisorConfig {
            hidden_shutdown: Duration::ZERO,
            ..config(&dir)
        });
        let (_path, doc) = write_doc(&dir, &format!("a{round}.pdf"), b"doc");
        let handle = spawn(&supervisor, doc, args("echo")).unwrap();
        supervisor.hide(&handle);
        supervisor.show(&handle);
        if handle.state() == ServiceState::Active {
            std::thread::sleep(Duration::from_millis(20));
            if matches!(
                handle.state(),
                ServiceState::Closed | ServiceState::Quarantined { .. }
            ) {
                wrongly_closed += 1;
            }
        }
        let _ = supervisor.close(&handle);
        assert!(wait_zero_threads(&supervisor));
    }
    assert_eq!(
        wrongly_closed, 0,
        "the hidden timer closed a service that show() had made visible again"
    );
}

#[test]
fn low_tilde_font_dirs_never_resolve_against_the_cwd() {
    use scode_service::sandbox::{SandboxPolicy, default_font_dirs};
    const CHILD: &str = "SCODE_AUDIT_V3_CHILD";
    if std::env::var_os(CHILD).is_some() {
        assert!(
            std::env::var_os("HOME").is_none(),
            "the child runs without $HOME"
        );
        let policy = SandboxPolicy::default();
        assert!(
            policy.font_dirs.is_empty(),
            "the default policy must not name font dirs: {:?}",
            policy.font_dirs
        );
        let explicit = SandboxPolicy::with_font_dirs(default_font_dirs());
        let expanded = explicit.expanded_font_dirs();
        assert!(
            expanded.iter().all(|dir| dir.is_absolute()),
            "without $HOME, `~` entries resolved against the cwd: {expanded:?}"
        );
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "low_tilde_font_dirs_never_resolve_against_the_cwd",
            "--nocapture",
        ])
        .env_clear()
        .env(CHILD, "1")
        .env("TMPDIR", std::env::temp_dir())
        .output()
        .expect("child test binary");
    assert!(
        output.status.success(),
        "child without $HOME failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
