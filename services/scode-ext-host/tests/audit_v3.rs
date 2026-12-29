//! Audit v3 (`research/notes/audit-v3-fix-ext.md`): H3 on the ext-host side, M32 (a cancelled
//! broadcast keeps the extensions that were not visited), Improvement #4 (a 1 MiB document in
//! one frame) and the ext LOWs.

mod common;

use std::io::Read;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::*;
use scode_ext_host::service::{HostService, Options, PackageVerifier};
use scode_proto::ErrorCode;
use scode_service::child::{CancelHook, Dispatch};
use scode_service::ipc::{Channel, Limits, Op, Reply, Request};
use scode_service::supervisor::{ServiceState, Supervisor};

const BIG: usize = 100_000;

fn state_of(handle: &scode_service::supervisor::ServiceHandle) -> ServiceState {
    handle.state()
}

#[test]
fn h3_guest_reply_over_64_kib_is_answered_and_the_host_stays_healthy() {
    let dir = scratch("h3-reply");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![scx(BIG_STRINGS, &[]), scx(WELL_BEHAVED, &[])];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    ok(&install(&supervisor, &handle, "big").unwrap());
    ok(&install(&supervisor, &handle, "g").unwrap());
    ok(&activate(&supervisor, &handle, "big").unwrap());
    ok(&activate(&supervisor, &handle, "g").unwrap());
    let started = Instant::now();
    let reply = ok(&call(&supervisor, &handle, "big", "big", serde_json::json!({})).unwrap());
    let wall = started.elapsed();
    eprintln!("measured: 100 000-byte guest reply in {wall:?}");
    assert!(wall < Duration::from_secs(5), "{wall:?}");
    assert_eq!(reply["id"], "big");
    let result = reply["result"].as_str().unwrap();
    assert_eq!(result.len(), BIG, "{}", &result[..40]);
    assert!(result.bytes().all(|byte| byte == b'a'));
    assert_eq!(
        ok(&call(&supervisor, &handle, "g", "echo", serde_json::json!("x")).unwrap())["result"],
        "x"
    );
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["active"], 2, "{status}");
    assert_eq!(status["extensions"][0]["fault"], serde_json::Value::Null);
    assert!(matches!(state_of(&handle), ServiceState::Active));
    supervisor.close(&handle).unwrap();
}

#[test]
fn h3_guest_error_over_64_kib_is_answered_with_its_code_and_the_host_stays_healthy() {
    let dir = scratch("h3-error");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![scx(BIG_STRINGS, &[]), scx(WELL_BEHAVED, &[])];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    ok(&install(&supervisor, &handle, "big").unwrap());
    ok(&install(&supervisor, &handle, "g").unwrap());
    ok(&activate(&supervisor, &handle, "big").unwrap());
    ok(&activate(&supervisor, &handle, "g").unwrap());
    let started = Instant::now();
    let error = expect_err(
        &call(&supervisor, &handle, "big", "boom", serde_json::json!({})).unwrap(),
        ErrorCode::Parse,
    );
    let wall = started.elapsed();
    eprintln!(
        "measured: 100 000-byte guest error answered in {wall:?}: code {:?}, message {} bytes, detail {:?}",
        error.code,
        error.message.len(),
        error.detail.as_ref().map(String::len)
    );
    assert!(wall < Duration::from_secs(5), "{wall:?}");
    assert!(
        error.message.starts_with("extension refused boom: bbbb"),
        "{}",
        &error.message[..80.min(error.message.len())]
    );
    assert!(
        error.message.len() <= 4096
            && error
                .detail
                .as_ref()
                .is_none_or(|detail| detail.len() <= 16_384),
        "error reply stays inside the caps: {} / {:?}",
        error.message.len(),
        error.detail.as_ref().map(String::len)
    );
    assert_eq!(
        ok(&call(&supervisor, &handle, "g", "echo", serde_json::json!("x")).unwrap())["result"],
        "x"
    );
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["active"], 2, "{status}");
    assert_eq!(status["extensions"][0]["fault"], serde_json::Value::Null);
    assert!(matches!(state_of(&handle), ServiceState::Active));
    supervisor.close(&handle).unwrap();
}

#[test]
fn improvement_4_one_mib_document_travels_in_one_frame() {
    let dir = scratch("document-one-frame");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![scx(EDITOR_READ, &["editor.read"])];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    ok(&install_with(&supervisor, &handle, "r", &["editor.read"], "policy").unwrap());
    ok(&activate(&supervisor, &handle, "r").unwrap());
    let text = format!("first\n{}last\n", "x".repeat(1024 * 1024 - 11));
    assert_eq!(text.len(), 1024 * 1024);
    let started = Instant::now();
    let reply = ok(&req(
        &supervisor,
        &handle,
        custom("document"),
        serde_json::json!({
            "doc": {"uri": "file:///big.rs", "language-id": "rust", "revision": 7},
            "text": text,
        }),
    )
    .unwrap());
    eprintln!(
        "measured: 1 MiB document in one frame in {:?}",
        started.elapsed()
    );
    assert_eq!(reply["bytes"], 1024 * 1024);
    assert_eq!(reply["final"], true);
    assert_eq!(reply["revision"], 7);
    let over = expect_err(
        &req(
            &supervisor,
            &handle,
            custom("document"),
            serde_json::json!({"doc": {"uri": "file:///big.rs", "language-id": "rust", "revision": 8}, "text": "y".repeat(1024 * 1024 + 1)}),
        )
        .unwrap(),
        ErrorCode::Parse,
    );
    assert!(over.message.contains("over"), "{over:?}");
    let read = ok(&call(
        &supervisor,
        &handle,
        "r",
        "editor.read",
        serde_json::json!({}),
    )
    .unwrap());
    let text = read["result"].as_str().unwrap();
    assert_eq!(text, "{\"text\":\"first\n\"}", "the guest read line 0");
    supervisor.close(&handle).unwrap();
}

#[test]
fn m31_a_start_function_looping_on_host_calls_times_out_at_install() {
    let dir = scratch("m31-start");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![scx(START_READS, &["editor.read"]), scx(WELL_BEHAVED, &[])];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    let started = Instant::now();
    let error = expect_err(
        &install_with(&supervisor, &handle, "loop", &["editor.read"], "policy").unwrap(),
        ErrorCode::Timeout,
    );
    let wall = started.elapsed();
    eprintln!("measured: looping start function at install: {wall:?}, {error}");
    assert!(wall < Duration::from_secs(2), "{wall:?}");
    assert!(error.message.contains("does not instantiate"), "{error:?}");
    ok(&install(&supervisor, &handle, "g").unwrap());
    ok(&activate(&supervisor, &handle, "g").unwrap());
    assert_eq!(
        ok(&call(&supervisor, &handle, "g", "echo", serde_json::json!("x")).unwrap())["result"],
        "x"
    );
    assert!(matches!(state_of(&handle), ServiceState::Active));
    supervisor.close(&handle).unwrap();
}

fn in_process(
    packages: &[Vec<u8>],
    hook: &CancelHook,
    document: scode_ext_host::document::DocumentHandle,
) -> HostService {
    let mut service = HostService::with_document(
        std::io::Cursor::new(packages.concat()),
        Options {
            verifier: PackageVerifier::AllowUnsigned,
            limits: scode_ext::wasm::Limits {
                epoch_deadline_ms: 5_000,
                editor_read_deadline_ms: 5_000,
                ..Options::default().limits
            },
            ..Options::default()
        },
        document,
    )
    .unwrap();
    service.set_cancel_hook(hook.clone());
    service
}

fn ask(
    service: &mut HostService,
    id: u64,
    op: &str,
    params: serde_json::Value,
) -> scode_service::child::Answer {
    service
        .call(&Request::new(id, 0, custom(op), params))
        .unwrap()
}

#[test]
fn m32_cancelling_a_broadcast_keeps_the_extensions_not_visited() {
    let hook = CancelHook::default();
    let packages = vec![
        scx(WELL_BEHAVED, &[]),
        scx(EVENT_READS, &["editor.read"]),
        scx(EVENT_READS, &["editor.read"]),
    ];
    let document = scode_ext_host::document::new_handle();
    let mut service = in_process(&packages, &hook, std::sync::Arc::clone(&document));
    for (index, (id, grants)) in ["a", "b", "c"]
        .into_iter()
        .zip([
            serde_json::json!([]),
            serde_json::json!(["editor.read"]),
            serde_json::json!(["editor.read"]),
        ])
        .enumerate()
    {
        ask(
            &mut service,
            1,
            "install",
            serde_json::json!({"id": id, "grants": grants, "scope": "global", "source": "policy"}),
        );
        let activated = ask(&mut service, 2, "activate", serde_json::json!({"id": id}));
        assert_eq!(
            activated.result["active"],
            index + 1,
            "{:?}",
            activated.result
        );
    }
    let held = document.lock().unwrap();
    let event = serde_json::json!({"id": "*", "event": {"kind": "command", "fields": {}}});
    let started = Instant::now();
    let (answer, mut service) = std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let mut service = service;
            (ask(&mut service, 3, "event", event), service)
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !worker.is_finished(),
            "a (a no-op guest) is done and b is blocked inside editor.read (the slot is held)"
        );
        hook.cancel_through(0);
        drop(held);
        let (answer, service) = worker.join().unwrap();
        (answer, service)
    });
    eprintln!(
        "measured: cancel → broadcast reply in {:?}",
        started.elapsed()
    );
    let result = answer.result;
    eprintln!("broadcast reply: {result}");
    assert_eq!(
        result["delivered"],
        serde_json::json!([{"id": "a", "removed": []}]),
        "{result}"
    );
    let failed = result["failed"].as_array().unwrap();
    assert_eq!(
        failed.len(),
        1,
        "only b, in flight at the cancel, fails: {result}"
    );
    assert_eq!(failed[0]["id"], "b");
    assert_eq!(failed[0]["error"]["code"], "E_CANCELLED");
    assert_eq!(result["skipped"], serde_json::json!(["c"]), "{result}");
    assert_eq!(
        result["skippedReasons"],
        serde_json::json!({"c": "not_visited"}),
        "{result}"
    );
    let status = service
        .call(&Request::new(4, 0, Op::Status, serde_json::json!({})))
        .unwrap();
    let extensions = status.result["extensions"].as_array().unwrap().clone();
    for (index, extension) in extensions.iter().enumerate() {
        eprintln!("extension {index}: {extension}");
    }
    assert_eq!(extensions[0]["active"], true);
    assert_eq!(
        extensions[1]["active"], false,
        "b was in flight: cancelled and deactivated"
    );
    assert_eq!(
        extensions[2]["active"], true,
        "c was never visited: it stays active"
    );
    assert_eq!(extensions[2]["calls"], 0, "{:?}", extensions[2]);
    assert_eq!(status.result["active"], 2);
}

#[test]
fn low_reinstall_failing_late_keeps_the_working_version() {
    let dir = scratch("low-reinstall");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![
        scx(EDITOR_READ, &["editor.read"]),
        scx(EDITOR_READ, &["editor.read"]),
    ];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    ok(&install_with(&supervisor, &handle, "r", &["editor.read"], "policy").unwrap());
    ok(&activate(&supervisor, &handle, "r").unwrap());
    let document = serde_json::json!({"doc": {"uri": "file:///a.rs", "language-id": "rust", "revision": 1}, "text": "first\nx"});
    ok(&req(&supervisor, &handle, custom("document"), document.clone()).unwrap());
    assert_eq!(
        ok(&call(
            &supervisor,
            &handle,
            "r",
            "editor.read",
            serde_json::json!({})
        )
        .unwrap())["result"],
        "{\"text\":\"first\n\"}"
    );
    let long_scope = "x".repeat(1025);
    let error = expect_err(
        &req(
            &supervisor,
            &handle,
            custom("install"),
            serde_json::json!({"id": "r", "grants": ["editor.read"], "scope": long_scope, "source": "policy"}),
        )
        .unwrap(),
        ErrorCode::Parse,
    );
    eprintln!("re-install with an invalid scope: {error}");
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["installed"], 1, "{status}");
    assert_eq!(status["extensions"][0]["id"], "r", "{status}");
    assert_eq!(status["active"], 1, "{status}");
    let served = ok(&call(
        &supervisor,
        &handle,
        "r",
        "editor.read",
        serde_json::json!({}),
    )
    .unwrap())["result"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        served.contains("first\n"),
        "the working version still serves: {served:?}"
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn low_receipts_are_bound_to_the_package_digest() {
    let dir = scratch("low-digest");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![
        scx(EDITOR_READ, &["editor.read"]),
        scx(EDITOR_READ, &["editor.read"]),
        scx(FUEL_LOOP, &["editor.read"]),
    ];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    let first = ok(&req(
        &supervisor,
        &handle,
        custom("install"),
        serde_json::json!({"id": "one", "grants": ["editor.read"], "scope": "global", "source": "user"}),
    )
    .unwrap());
    let same = ok(&req(
        &supervisor,
        &handle,
        custom("install"),
        serde_json::json!({"id": "two", "grants": ["editor.read"], "scope": "global", "source": "user"}),
    )
    .unwrap());
    let digest_of = |reply: &serde_json::Value| -> String {
        let line: serde_json::Value =
            serde_json::from_str(reply["receipt"].as_str().unwrap()).unwrap();
        line["digest"].as_str().unwrap().to_owned()
    };
    let digest = digest_of(&first);
    eprintln!("digest one: {digest}");
    assert!(
        digest.starts_with("sha256:") && digest.len() == 7 + 64,
        "{digest}"
    );
    assert_eq!(
        digest_of(&same),
        digest,
        "the same package bytes, the same digest"
    );
    assert_eq!(first["digest"], digest);
    let other = ok(&req(
        &supervisor,
        &handle,
        custom("install"),
        serde_json::json!({"id": "three", "grants": ["editor.read"], "scope": "global", "source": "user"}),
    )
    .unwrap());
    let other_digest = digest_of(&other);
    eprintln!("digest three (other bytes, same name and version): {other_digest}");
    assert_ne!(other_digest, digest, "other package bytes, another digest");
    let receipts = ok(&req(
        &supervisor,
        &handle,
        custom("receipts"),
        serde_json::json!({}),
    )
    .unwrap());
    let stored: Vec<&str> = receipts["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|receipt| receipt["digest"].as_str().unwrap())
        .collect();
    assert_eq!(
        stored,
        vec![digest.as_str(), other_digest.as_str()],
        "the same bytes re-consented replace; other bytes are kept beside"
    );
    supervisor.close(&handle).unwrap();
}

/// Child half of [`low_idle_exit_waits_for_the_reply`] (the socket on fd 2, libtest owns fd 1):
/// the service in this test process, its document slot locked by a helper thread for the first
/// 2.6 s, so an `activate` that reads the document blocks inside the host call past the idle
/// deadline and the 2 s kill mark.
fn idle_race_child() {
    let mut packages = Vec::new();
    scode_service::child::document()
        .unwrap()
        .read_to_end(&mut packages)
        .unwrap();
    let document = scode_ext_host::document::new_handle();
    let holder = {
        let document = std::sync::Arc::clone(&document);
        std::thread::spawn(move || {
            let _held = document.lock().unwrap_or_else(|e| e.into_inner());
            std::thread::sleep(Duration::from_millis(2_600));
        })
    };
    let socket = UnixStream::from(std::io::stderr().as_fd().try_clone_to_owned().unwrap());
    let channel = Channel::new(socket, Limits::default());
    let service = HostService::with_document(
        std::io::Cursor::new(packages),
        Options {
            verifier: PackageVerifier::AllowUnsigned,
            ..Options::default()
        },
        document,
    )
    .unwrap();
    let _ = scode_service::child::run_concurrent_on(channel, service);
    holder.join().unwrap();
    std::process::exit(0);
}

#[test]
fn low_idle_exit_waits_for_the_reply() {
    const CHILD: &str = "SCODE_EXT_IDLE_RACE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        idle_race_child();
        return;
    }
    let step = |channel: &mut Channel, id: u64, op: &str, params: serde_json::Value| {
        send(channel, &Request::new(id, 0, custom(op), params));
        let reply = channel.recv_reply().unwrap().expect("reply");
        Reply::from_header(&reply.frame.header).unwrap()
    };
    let mut lost = 0;
    let rounds = 3;
    for round in 0..rounds {
        let packages = vec![scx(FUEL_LOOP, &[]), scx(ACTIVATE_READS, &["editor.read"])];
        let (parent, child_end) = UnixStream::pair().unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "low_idle_exit_waits_for_the_reply",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .stdin(Stdio::from(packages_fd(&packages)))
            .stdout(Stdio::null())
            .stderr(Stdio::from(OwnedFd::from(child_end)))
            .spawn()
            .unwrap();
        let child = std::sync::Arc::new(std::sync::Mutex::new(child));
        let watchdog = {
            let child = std::sync::Arc::clone(&child);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(6));
                let _ = child.lock().unwrap().kill();
            })
        };
        let mut channel = Channel::new(parent, Limits::default());
        assert!(matches!(
            step(
                &mut channel,
                1,
                "install",
                serde_json::json!({"id": "g", "grants": serde_json::json!([]), "scope": "global", "source": "policy"})
            ),
            Reply::Ok(_)
        ));
        assert!(matches!(
            step(
                &mut channel,
                2,
                "install",
                serde_json::json!({"id": "a", "grants": serde_json::json!(["editor.read"]), "scope": "global", "source": "policy"})
            ),
            Reply::Ok(_)
        ));
        assert!(matches!(
            step(&mut channel, 3, "activate", serde_json::json!({"id": "g"})),
            Reply::Ok(_)
        ));
        send(
            &channel,
            &Request::new(
                4,
                0,
                custom("call"),
                serde_json::json!({"id": "g", "op": "spin", "params": {}}),
            ),
        );
        std::thread::sleep(Duration::from_millis(30));
        let writer = UnixStream::try_clone(channel.stream()).unwrap();
        let cancel_channel = Channel::new(writer, Limits::default());
        send(
            &cancel_channel,
            &Request::new(5, 0, Op::Cancel, serde_json::json!({"gen": 0})),
        );
        let first = Reply::from_header(&channel.recv_reply().unwrap().expect("reply").frame.header)
            .unwrap();
        let second =
            Reply::from_header(&channel.recv_reply().unwrap().expect("reply").frame.header)
                .unwrap();
        let pair = match &first {
            Reply::Ok(frame) if frame.id == 5 => (&second, &first),
            other => (other, &second),
        };
        assert!(
            matches!(pair.0, Reply::Err(frame) if frame.id == 4 && frame.error.code == ErrorCode::Cancelled)
                && matches!(pair.1, Reply::Ok(frame) if frame.id == 5),
            "{first:?} {second:?}"
        );
        let started = Instant::now();
        send(
            &channel,
            &Request::new(6, 1, custom("activate"), serde_json::json!({"id": "a"})),
        );
        let reply = channel.recv_reply().unwrap();
        let wall = started.elapsed();
        let _ = channel.shutdown_write();
        let status = child.lock().unwrap().wait().unwrap();
        eprintln!("round {round}: activate reply after {wall:?}: {reply:?}; child exit {status}");
        match reply {
            None => lost += 1,
            Some(received) => {
                let reply = Reply::from_header(&received.frame.header).unwrap();
                assert!(
                    matches!(reply, Reply::Err(ref frame) if frame.id == 6 && frame.error.code == ErrorCode::Timeout),
                    "{reply:?}"
                );
            }
        }
        assert_eq!(status.code(), Some(0));
        watchdog.join().unwrap();
    }
    assert_eq!(lost, 0, "{lost} of {rounds} replies lost to the idle exit");
}
