//! The real binary through the real `Supervisor`: install → activate → call → event →
//! deactivate → close, refusals, the three fault classes, the `editor.read` gate, redaction,
//! the S8 startup budget, panics, cancellation, `status`, the sandbox self-check and the
//! document cap.

mod common;

use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use common::*;

/// Epoch budgets widened so the 50 M fuel budget is the first to fire.
const SLOW_EPOCH: &str = r#"{"fuel_per_call":50000000,"epoch_deadline_ms":1000,"editor_read_deadline_ms":1000,"memory_pages":1024,"activation_budget_ms":500,"activation_kill_ms":2000,"empty_wasi":false}"#;
use scode_proto::ErrorCode;
use scode_service::ipc::{Channel, Limits, Op, Reply, Request};
use scode_service::supervisor::{ServiceState, Supervisor};

#[test]
fn install_activate_call_event_deactivate_close() {
    let dir = scratch("lifecycle");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, packages_fd(&[scx(WELL_BEHAVED, &[])]), true).unwrap();
    let reply = ok(&install(&supervisor, &handle, "w").unwrap());
    assert_eq!(reply["id"], "w");
    assert_eq!(reply["name"], "ext.test.fixture");
    assert_eq!(reply["version"], "1.0.0");
    assert_eq!(reply["grants"], serde_json::json!([]));
    assert_eq!(reply["installed"], 1);
    assert_eq!(reply["receipt"], "", "no grant, no receipt");

    assert_eq!(
        ok(&activate(&supervisor, &handle, "w").unwrap()),
        serde_json::json!({"id": "w", "active": 1})
    );
    let echoed = ok(&call(
        &supervisor,
        &handle,
        "w",
        "echo",
        serde_json::json!({"n": 1}),
    )
    .unwrap());
    assert_eq!(echoed["id"], "w");
    assert_eq!(echoed["result"], r#"{"n":1}"#);
    let event = ok(&req(
        &supervisor,
        &handle,
        custom("event"),
        serde_json::json!({"id": "*", "event": {"kind": "command", "fields": {"command-id": "x"}}}),
    )
    .unwrap());
    assert_eq!(event["delivered"][0]["id"], "w");
    assert_eq!(event["delivered"][0]["removed"], serde_json::json!([]));
    assert_eq!(
        ok(&deactivate(&supervisor, &handle, "w").unwrap()),
        serde_json::json!({"id": "w", "active": 0})
    );
    let closed = ok(&req(
        &supervisor,
        &handle,
        custom("close"),
        serde_json::json!({"id": "w"}),
    )
    .unwrap());
    assert_eq!(
        closed,
        serde_json::json!({"closed": "w", "installed": 0, "active": 0})
    );
    assert!(
        wait_until(Duration::from_secs(4), || handle.reaped()),
        "process gone"
    );
    assert!(!proc_exists(handle.pid()));
    assert_eq!(handle.state(), ServiceState::Closed);
    assert!(
        supervisor.quarantined().is_empty(),
        "{:?}",
        supervisor.quarantined()
    );
}

#[test]
fn unsigned_package_without_the_flag_is_refused() {
    let dir = scratch("unsigned");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, packages_fd(&[scx(WELL_BEHAVED, &[])]), false).unwrap();
    let error = expect_err(
        &install(&supervisor, &handle, "w").unwrap(),
        ErrorCode::Permission,
    );
    assert!(error.message.contains("unsigned"), "{error:?}");
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["installed"], 0);
    let _ = req(
        &supervisor,
        &handle,
        custom("close"),
        serde_json::json!({"id": "w"}),
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn malformed_packages_are_e_parse() {
    let dir = scratch("malformed");
    let supervisor = Supervisor::new(config(&dir));
    let good = scx(WELL_BEHAVED, &[]);
    let mut bad_magic = good.clone();
    bad_magic[0] = b'X';
    let mut lie = good.clone();
    lie[8..12].copy_from_slice(&(good.len() as u32).to_le_bytes());
    let mut declared_huge = good.clone();
    declared_huge[8..12].copy_from_slice(&((20u32 * 1024 * 1024 + 1).to_le_bytes()));
    let mut bad_manifest = good.clone();
    bad_manifest[16] = b'!';
    let really_huge = {
        let mut bytes = declared_huge[..16].to_vec();
        bytes.extend_from_slice(&vec![0u8; 20 * 1024 * 1024 + 1]);
        bytes
    };

    // A package whose container is well-formed but invalid inside keeps the stream usable.
    let handle = spawn(
        &supervisor,
        packages_fd(&[bad_manifest, good.clone()]),
        true,
    )
    .unwrap();
    let error = expect_err(
        &install(&supervisor, &handle, "a").unwrap(),
        ErrorCode::Parse,
    );
    assert!(error.message.contains("manifest"), "{error:?}");
    assert_eq!(
        ok(&install(&supervisor, &handle, "ok").unwrap())["id"],
        "ok"
    );
    drop(handle);

    // A refused header leaves its body in the stream: one package per process for these.
    for (name, package, expected) in [
        ("magic", bad_magic, "scx magic mismatch"),
        ("declared", declared_huge, "component empty or over 20 MiB"),
        ("huge", really_huge, "component empty or over 20 MiB"),
        ("lie", lie, "do not add up"),
        ("short", good[..10].to_vec(), "shorter than 16 bytes"),
    ] {
        let handle = spawn(&supervisor, packages_fd(&[package]), true).unwrap();
        let error = expect_err(
            &install(&supervisor, &handle, "x").unwrap(),
            ErrorCode::Parse,
        );
        assert!(error.message.contains(expected), "{name}: {error:?}");
        eprintln!("{name}: {}", error.message);
        expect_err(
            &install(&supervisor, &handle, "y").unwrap(),
            ErrorCode::Parse,
        );
        drop(handle);
    }
}
#[test]
fn foreign_and_wasi_imports_are_refused_at_install() {
    let dir = scratch("imports");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![
        scx(FOREIGN_IMPORT, &[]),
        scx(WASI_IMPORT, &[]),
        scx(WELL_BEHAVED, &[]),
    ];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    let foreign = expect_err(
        &install(&supervisor, &handle, "f").unwrap(),
        ErrorCode::Permission,
    );
    assert!(
        foreign.message.contains("foreign:iface/ping@1.0.0"),
        "{foreign:?}"
    );
    let wasi = expect_err(
        &install(&supervisor, &handle, "w").unwrap(),
        ErrorCode::Permission,
    );
    assert!(wasi.message.contains("wasi:cli"), "{wasi:?}");
    assert_eq!(
        ok(&install(&supervisor, &handle, "ok").unwrap())["installed"],
        1
    );
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["installed"], 1);
    assert_eq!(
        ok(&req(
            &supervisor,
            &handle,
            custom("receipts"),
            serde_json::json!({})
        )
        .unwrap())["receipts"],
        serde_json::json!([])
    );
    supervisor.close(&handle).unwrap();
}

/// The classification and stickiness of the `fuel` fault, with the epoch budget widened
/// through `--limits` so the epoch can never be the fault.
#[test]
fn fuel_fault_is_sticky_until_close_or_reinstall() {
    let dir = scratch("fuel");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![
        scx(FUEL_LOOP, &[]),
        scx(FUEL_LOOP, &[]),
        scx(WELL_BEHAVED, &[]),
    ];
    let handle = spawn_with(
        &supervisor,
        packages_fd(&packages),
        &["--allow-unsigned", "--limits", SLOW_EPOCH],
    )
    .unwrap();
    ok(&install(&supervisor, &handle, "f").unwrap());
    ok(&activate(&supervisor, &handle, "f").unwrap());
    let started = Instant::now();
    let error = expect_err(
        &call(&supervisor, &handle, "f", "spin", serde_json::json!({})).unwrap(),
        ErrorCode::Cancelled,
    );
    let wall = started.elapsed();
    eprintln!("measured: fuel fault after {wall:?}");
    assert!(wall < Duration::from_secs(2), "{wall:?}");
    assert_eq!(error.message, "extension fault: fuel");
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["extensions"][0]["fault"], "fuel");
    assert!(
        status["extensions"][0]["faultDetail"]
            .as_str()
            .unwrap()
            .contains("50000000")
    );
    assert_eq!(status["active"], 0, "a quarantined extension is not active");
    expect_err(
        &call(&supervisor, &handle, "f", "echo", serde_json::json!({})).unwrap(),
        ErrorCode::Cancelled,
    );
    ok(&deactivate(&supervisor, &handle, "f").unwrap());
    let again = expect_err(
        &activate(&supervisor, &handle, "f").unwrap(),
        ErrorCode::Cancelled,
    );
    assert_eq!(
        again.message, "extension fault: fuel",
        "sticky across deactivate/activate"
    );
    ok(&req(
        &supervisor,
        &handle,
        custom("close"),
        serde_json::json!({"id": "f"}),
    )
    .unwrap());
    ok(&install(&supervisor, &handle, "f").unwrap());
    ok(&activate(&supervisor, &handle, "f").unwrap());
    let error = expect_err(
        &call(&supervisor, &handle, "f", "spin", serde_json::json!({})).unwrap(),
        ErrorCode::Cancelled,
    );
    assert_eq!(
        error.message, "extension fault: fuel",
        "a fresh fault after re-install"
    );
    ok(&req(
        &supervisor,
        &handle,
        custom("close"),
        serde_json::json!({"id": "f"}),
    )
    .unwrap());
    ok(&install(&supervisor, &handle, "g").unwrap());
    ok(&activate(&supervisor, &handle, "g").unwrap());
    assert_eq!(
        ok(&call(&supervisor, &handle, "g", "echo", serde_json::json!("x")).unwrap())["result"],
        "x"
    );
    ok(&deactivate(&supervisor, &handle, "g").unwrap());
    assert!(wait_until(Duration::from_secs(4), || handle.reaped()));
    assert_eq!(handle.state(), ServiceState::Closed);
}

#[test]
fn default_budgets_stop_a_tight_loop_on_fuel_within_2s_and_bad_limits_exit_2() {
    let dir = scratch("defaults");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, packages_fd(&[scx(FUEL_LOOP, &[])]), true).unwrap();
    ok(&install(&supervisor, &handle, "f").unwrap());
    ok(&activate(&supervisor, &handle, "f").unwrap());
    let started = Instant::now();
    let error = expect_err(
        &call(&supervisor, &handle, "f", "spin", serde_json::json!({})).unwrap(),
        ErrorCode::Cancelled,
    );
    let wall = started.elapsed();
    eprintln!("measured: default budgets stopped the tight loop after {wall:?}: {error}");
    assert!(wall < Duration::from_secs(2), "{wall:?}");
    assert_eq!(
        error.message, "extension fault: fuel",
        "deterministic at the default budgets (D11: call deadline 120 ms > 50 M fuel)"
    );
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["extensions"][0]["fault"], "fuel");
    supervisor.close(&handle).unwrap();
    for limits in [
        "{bogus",
        "{\"epoch_deadline_ms\":0}",
        "{\"memory_pages\":0}",
    ] {
        let bad = spawn_with(&supervisor, packages_fd(&[]), &["--limits", limits]).unwrap();
        let error = req(&supervisor, &bad, Op::Status, serde_json::json!({})).unwrap_err();
        eprintln!("--limits {limits}: {error}");
        assert!(
            wait_until(Duration::from_secs(2), || bad.reaped()),
            "exit 2 is reaped"
        );
        assert!(
            matches!(bad.state(), ServiceState::Quarantined { .. }),
            "a host that refuses its argv is quarantined, not retried"
        );
    }
}
#[test]
fn epoch_fault_for_a_guest_looping_on_host_calls() {
    let dir = scratch("epoch");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![scx(EPOCH_BLOCKED, &["editor.read"])];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    ok(&install_with(&supervisor, &handle, "b", &["editor.read"], "policy").unwrap());
    ok(&activate(&supervisor, &handle, "b").unwrap());
    let started = Instant::now();
    let error = expect_err(
        &call(&supervisor, &handle, "b", "block", serde_json::json!({})).unwrap(),
        ErrorCode::Timeout,
    );
    let wall = started.elapsed();
    eprintln!("measured: epoch fault after {wall:?}");
    assert!(wall < Duration::from_secs(2), "{wall:?}");
    eprintln!("epoch error: {error:?}");
    assert_eq!(error.message, "extension fault: epoch");
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["extensions"][0]["fault"], "epoch");
    assert!(status["extensions"][0]["editorReads"].as_u64().unwrap() >= 1);
    assert!(status["epochTicks"].as_u64().unwrap() >= 50);
    supervisor.close(&handle).unwrap();
}

#[test]
fn memory_fault_is_e_permission() {
    let dir = scratch("memory");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![scx(MEMORY_HOG, &[])];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    ok(&install(&supervisor, &handle, "h").unwrap());
    ok(&activate(&supervisor, &handle, "h").unwrap());
    let error = expect_err(
        &call(&supervisor, &handle, "h", "hog", serde_json::json!({})).unwrap(),
        ErrorCode::Permission,
    );
    assert_eq!(error.message, "extension fault: memory");
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["extensions"][0]["fault"], "memory");
    supervisor.close(&handle).unwrap();
}

#[test]
fn editor_read_is_gated_by_the_grant_and_serves_the_pushed_document() {
    let dir = scratch("editor");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![scx(EDITOR_READ, &[]), scx(EDITOR_READ, &["editor.read"])];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    let denied_doc = expect_err(
        &req(&supervisor, &handle, custom("document"), serde_json::json!({
            "doc": {"uri": "file:///a.rs", "language-id": "rust", "revision": 1}, "text": "fn main() {}\n"
        })).unwrap(),
        ErrorCode::Permission,
    );
    assert!(denied_doc.message.contains("editor.read"), "{denied_doc:?}");
    ok(&install(&supervisor, &handle, "n").unwrap());
    ok(&activate(&supervisor, &handle, "n").unwrap());
    let denied = expect_err(
        &call(
            &supervisor,
            &handle,
            "n",
            "editor.read",
            serde_json::json!({}),
        )
        .unwrap(),
        ErrorCode::Permission,
    );
    assert!(denied.message.contains("editor.read"), "{denied:?}");
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(
        status["extensions"][0]["editorReads"], 0,
        "backend never called"
    );

    ok(&install_with(&supervisor, &handle, "r", &["editor.read"], "policy").unwrap());
    ok(&activate(&supervisor, &handle, "r").unwrap());
    let pushed = ok(&req(&supervisor, &handle, custom("document"), serde_json::json!({
        "doc": {"uri": "file:///a.rs", "language-id": "rust", "revision": 7}, "text": "line one\nline two\nline three\n"
    })).unwrap());
    assert_eq!(pushed["final"], true);
    assert_eq!(pushed["revision"], 7);
    let read = ok(&call(
        &supervisor,
        &handle,
        "r",
        "editor.read",
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(read["result"], "{\"text\":\"line one\n\"}");
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["extensions"][1]["editorReads"], 1);
    ok(&deactivate(&supervisor, &handle, "r").unwrap());
    ok(&activate(&supervisor, &handle, "r").unwrap());
    let gone = expect_err(
        &call(
            &supervisor,
            &handle,
            "r",
            "editor.read",
            serde_json::json!({}),
        )
        .unwrap(),
        ErrorCode::Parse,
    );
    assert!(
        gone.message.contains("no document"),
        "{gone:?}: the snapshot is dropped on deactivate"
    );
    ok(&deactivate(&supervisor, &handle, "r").unwrap());
    ok(&deactivate(&supervisor, &handle, "n").unwrap());
    assert!(wait_until(Duration::from_secs(4), || handle.reaped()));
    assert_eq!(handle.state(), ServiceState::Closed);
    assert!(supervisor.quarantined().is_empty());
}

#[test]
fn event_fields_are_redacted_by_grants() {
    let dir = scratch("redact");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![
        scx(WELL_BEHAVED, &[]),
        scx(WELL_BEHAVED, &["editor.read", "editor.diagnostics"]),
    ];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    ok(&install(&supervisor, &handle, "plain").unwrap());
    ok(&activate(&supervisor, &handle, "plain").unwrap());
    let installed = ok(&install_with(
        &supervisor,
        &handle,
        "diag",
        &["editor.read", "editor.diagnostics"],
        "policy",
    )
    .unwrap());
    assert_eq!(
        installed["grants"],
        serde_json::json!(["editor.read", "editor.diagnostics"])
    );
    ok(&activate(&supervisor, &handle, "diag").unwrap());
    let event = ok(&req(
        &supervisor,
        &handle,
        custom("event"),
        serde_json::json!({"id": "*", "event": {"kind": "document-change", "fields": {
            "uri": "file:///a.rs", "revision": 3, "text": "secret", "files": ["/x"],
            "diagnostics": [{"message": "secret"}], "command-id": "run"
        }}}),
    )
    .unwrap());
    let delivered = event["delivered"].as_array().unwrap();
    let by_id = |id: &str| delivered.iter().find(|d| d["id"] == id).unwrap()["removed"].clone();
    assert_eq!(
        by_id("plain"),
        serde_json::json!(["diagnostics", "files", "revision", "text", "uri"])
    );
    assert_eq!(by_id("diag"), serde_json::json!(["diagnostics", "files"]));
    assert_eq!(event["skipped"], serde_json::json!([]));
    assert_eq!(event["failed"], serde_json::json!([]));
    let one = ok(&req(
        &supervisor,
        &handle,
        custom("event"),
        serde_json::json!({"id": "plain", "event": {"kind": "command", "fields": {"command-id": "run", "args": [1]}}}),
    )
    .unwrap());
    assert_eq!(one["delivered"][0]["removed"], serde_json::json!([]));
    let missing = expect_err(
        &req(
            &supervisor,
            &handle,
            custom("event"),
            serde_json::json!({"id": "nope", "event": {"kind": "command"}}),
        )
        .unwrap(),
        ErrorCode::NotFound,
    );
    assert!(missing.message.contains("nope"));
    ok(&deactivate(&supervisor, &handle, "plain").unwrap());
    let skipped = ok(&req(
        &supervisor,
        &handle,
        custom("event"),
        serde_json::json!({"id": "*", "event": {"kind": "command", "fields": {"command-id": "run"}}}),
    )
    .unwrap());
    assert_eq!(skipped["skipped"], serde_json::json!(["plain"]));
    assert_eq!(skipped["delivered"][0]["id"], "diag");
    supervisor.close(&handle).unwrap();
}

#[test]
fn ten_installs_five_activations_within_100_ms_and_64_mib() {
    let dir = scratch("startup");
    let supervisor = Supervisor::new(config(&dir));
    let packages: Vec<Vec<u8>> = (0..10).map(|_| scx(WELL_BEHAVED, &[])).collect();
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    let rss_before = vm_rss_kib(handle.pid());
    let started = Instant::now();
    for index in 0..10 {
        ok(&install(&supervisor, &handle, &format!("e{index}")).unwrap());
    }
    for index in 0..5 {
        ok(&activate(&supervisor, &handle, &format!("e{index}")).unwrap());
    }
    let wall = started.elapsed();
    let rss_after = vm_rss_kib(handle.pid());
    let delta_mib = (rss_after.saturating_sub(rss_before)) as f64 / 1024.0;
    eprintln!(
        "measured: 10 installs + 5 activations over the socket in {wall:?}; service VmRSS {rss_before} → {rss_after} KiB (Δ {delta_mib:.2} MiB)"
    );
    let budget = if cfg!(debug_assertions) {
        Duration::from_secs(2)
    } else {
        Duration::from_millis(100)
    };
    assert!(wall < budget, "{wall:?}");
    assert!(delta_mib <= 64.0, "{delta_mib} MiB");
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["installed"], 10);
    assert_eq!(status["active"], 5);
    assert_eq!(status["receipts"], 0);
    assert_eq!(threads_of(handle.pid()), 3, "main + worker + ticker");
    assert!(supervisor.quarantined().is_empty());
}

#[test]
fn panicking_dispatch_answers_e_internal_with_the_same_id() {
    if !cfg!(debug_assertions) {
        eprintln!("dev.panic exists in debug builds only; skipped in release");
        return;
    }
    let dir = scratch("panic");
    let mut raw = spawn_raw(
        &["--allow-unsigned", "--sandbox"],
        packages_fd(&[scx(WELL_BEHAVED, &[])]),
    );
    send(
        &raw.channel,
        &Request::new(4242, 0, custom("dev.panic"), serde_json::json!({})),
    );
    let reply = recv(&mut raw.channel);
    match reply {
        Reply::Err(frame) => {
            assert_eq!(frame.id, 4242);
            assert_eq!(frame.error.code, ErrorCode::Internal);
            assert!(frame.error.message.contains("panic"));
        }
        other => panic!("{other:?}"),
    }
    send(
        &raw.channel,
        &Request::new(7, 0, Op::Status, serde_json::json!({})),
    );
    assert!(
        matches!(recv(&mut raw.channel), Reply::Ok(_)),
        "the loop survives a panic"
    );
    let _ = dir;
    drop(raw.channel.shutdown_write());
    let _ = raw.child.wait();
}

#[test]
fn cancel_mid_call_answers_e_cancelled() {
    let packages = vec![scx(FUEL_LOOP, &[])];
    let mut raw = spawn_raw(&["--allow-unsigned", "--sandbox"], packages_fd(&packages));
    send(
        &raw.channel,
        &Request::new(
            1,
            0,
            custom("install"),
            serde_json::json!({"id": "f", "grants": [], "scope": "global", "source": "policy"}),
        ),
    );
    assert!(matches!(recv(&mut raw.channel), Reply::Ok(_)));
    send(
        &raw.channel,
        &Request::new(2, 0, custom("activate"), serde_json::json!({"id": "f"})),
    );
    assert!(matches!(recv(&mut raw.channel), Reply::Ok(_)));
    let writer = UnixStream::try_clone(raw.channel.stream()).unwrap();
    let reader = UnixStream::try_clone(raw.channel.stream()).unwrap();
    let cancel_channel = Channel::new(writer, Limits::default());
    let reader = std::thread::spawn(move || {
        let mut channel = Channel::new(reader, Limits::default());
        let first = recv(&mut channel);
        let second = recv(&mut channel);
        (first, second)
    });
    send(
        &raw.channel,
        &Request::new(
            3,
            0,
            custom("call"),
            serde_json::json!({"id": "f", "op": "spin", "params": {}}),
        ),
    );
    std::thread::sleep(Duration::from_millis(30));
    let started = Instant::now();
    send(
        &cancel_channel,
        &Request::new(4, 0, Op::Cancel, serde_json::json!({"gen": 0})),
    );
    let (first, second) = reader.join().unwrap();
    let elapsed = started.elapsed();
    eprintln!("measured: cancel → call reply in {elapsed:?}");
    assert!(elapsed < Duration::from_millis(500), "{elapsed:?}");
    let (cancel_reply, call_reply) = match &first {
        Reply::Ok(frame) if frame.id == 4 => (first, second),
        other => (second, other.clone()),
    };
    assert!(
        matches!(cancel_reply, Reply::Ok(ref frame) if frame.id == 4 && frame.result["cancelled"] == 1),
        "{cancel_reply:?}"
    );
    match call_reply {
        Reply::Err(frame) => {
            assert_eq!(frame.id, 3);
            assert_eq!(frame.error.code, ErrorCode::Cancelled);
        }
        other => panic!("{other:?}"),
    }
    send(
        &raw.channel,
        &Request::new(5, 1, Op::Status, serde_json::json!({})),
    );
    let status = match recv(&mut raw.channel) {
        Reply::Ok(frame) => frame.result,
        other => panic!("{other:?}"),
    };
    assert_eq!(status["active"], 0);
    assert_eq!(status["extensions"][0]["active"], false);
    assert_eq!(status["idleExitArmed"], true);
    let started = Instant::now();
    let status = raw.child.wait().unwrap();
    eprintln!(
        "measured: self-exit after cancel in {:?}",
        started.elapsed()
    );
    assert_eq!(status.code(), Some(0));
}

#[test]
fn install_omissions_fail_closed() {
    let dir = scratch("consent");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![
        scx(WELL_BEHAVED, &["editor.read"]),
        scx(WELL_BEHAVED, &[]),
        scx(WELL_BEHAVED, &[]),
        scx(WELL_BEHAVED, &[]),
        scx(WELL_BEHAVED, &[]),
        scx(WELL_BEHAVED, &[]),
    ];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    let omitted = expect_err(
        &req(
            &supervisor,
            &handle,
            custom("install"),
            serde_json::json!({"id": "a"}),
        )
        .unwrap(),
        ErrorCode::Permission,
    );
    assert!(omitted.message.contains("not granted"), "{omitted:?}");
    for (params, what) in [
        (serde_json::json!({"id": "b"}), "scope"),
        (serde_json::json!({"id": "b", "scope": "global"}), "source"),
        (
            serde_json::json!({"id": "b", "scope": "global", "grants": []}),
            "source",
        ),
    ] {
        let error = expect_err(
            &req(&supervisor, &handle, custom("install"), params.clone()).unwrap(),
            ErrorCode::Parse,
        );
        assert!(error.message.contains(what), "{what}: {error:?}");
    }
    let nothing = ok(&req(
        &supervisor,
        &handle,
        custom("install"),
        serde_json::json!({"id": "c", "scope": "global", "source": "policy"}),
    )
    .unwrap());
    assert_eq!(nothing["grants"], serde_json::json!([]));
    assert_eq!(nothing["receipt"], "");
    let policy = ok(&req(
        &supervisor,
        &handle,
        custom("install"),
        serde_json::json!({"id": "d", "scope": "workspace:w1", "workspaceId": "w1", "source": "policy"}),
    )
    .unwrap());
    assert_eq!(policy["grants"], serde_json::json!([]));
    let receipts = ok(&req(
        &supervisor,
        &handle,
        custom("receipts"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(receipts["receipts"], serde_json::json!([]));
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["installed"], 2, "{status}");
    supervisor.close(&handle).unwrap();
}

#[test]
fn cancel_mid_activate_answers_e_cancelled_and_is_not_sticky() {
    let packages = vec![scx(ACTIVATE_LOOP, &[])];
    let mut raw = spawn_raw(&["--allow-unsigned", "--sandbox"], packages_fd(&packages));
    send(
        &raw.channel,
        &Request::new(
            1,
            0,
            custom("install"),
            serde_json::json!({"id": "a", "grants": [], "scope": "global", "source": "policy"}),
        ),
    );
    assert!(matches!(recv(&mut raw.channel), Reply::Ok(_)));
    let writer = UnixStream::try_clone(raw.channel.stream()).unwrap();
    let reader = UnixStream::try_clone(raw.channel.stream()).unwrap();
    let cancel_channel = Channel::new(writer, Limits::default());
    let reader = std::thread::spawn(move || {
        let mut channel = Channel::new(reader, Limits::default());
        let first = recv(&mut channel);
        let second = recv(&mut channel);
        (first, second)
    });
    send(
        &raw.channel,
        &Request::new(2, 0, custom("activate"), serde_json::json!({"id": "a"})),
    );
    std::thread::sleep(Duration::from_millis(30));
    let started = Instant::now();
    send(
        &cancel_channel,
        &Request::new(3, 0, Op::Cancel, serde_json::json!({"gen": 0})),
    );
    let (first, second) = reader.join().unwrap();
    let elapsed = started.elapsed();
    eprintln!("measured: cancel → activate reply in {elapsed:?}");
    assert!(elapsed < Duration::from_millis(500), "{elapsed:?}");
    let (cancel_reply, activate_reply) = match &first {
        Reply::Ok(frame) if frame.id == 3 => (first, second),
        other => (second, other.clone()),
    };
    assert!(
        matches!(cancel_reply, Reply::Ok(ref frame) if frame.id == 3 && frame.result["cancelled"] == 1),
        "{cancel_reply:?}"
    );
    match activate_reply {
        Reply::Err(frame) => {
            assert_eq!(frame.id, 2);
            assert_eq!(frame.error.code, ErrorCode::Cancelled, "{:?}", frame.error);
        }
        other => panic!("{other:?}"),
    }
    send(
        &raw.channel,
        &Request::new(4, 1, Op::Status, serde_json::json!({})),
    );
    let status = match recv(&mut raw.channel) {
        Reply::Ok(frame) => frame.result,
        other => panic!("{other:?}"),
    };
    assert_eq!(status["extensions"][0]["active"], false, "{status}");
    assert_eq!(
        status["extensions"][0]["fault"],
        serde_json::Value::Null,
        "{status}"
    );
    assert_eq!(status["active"], 0);
    let _ = raw.channel.shutdown_write();
    let _ = raw.child.wait();
}

#[test]
fn status_shape() {
    let dir = scratch("status");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![
        scx(WELL_BEHAVED, &["editor.read", "ui.status"]),
        scx(WELL_BEHAVED, &[]),
    ];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    let empty = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    for key in [
        "installed",
        "active",
        "receipts",
        "memtag",
        "threads",
        "epochTicks",
        "idleExitArmed",
        "extensions",
    ] {
        assert!(empty.get(key).is_some(), "{key} missing from {empty}");
    }
    assert_eq!(empty["memtag"], serde_json::Value::Null);
    assert_eq!(empty["threads"], 3);
    assert_eq!(empty["epochTicks"], 0);
    assert_eq!(empty["idleExitArmed"], false);
    assert_eq!(empty["extensions"], serde_json::json!([]));
    let installed = ok(&install_with(
        &supervisor,
        &handle,
        "s",
        &["editor.read", "ui.status"],
        "user",
    )
    .unwrap());
    assert_eq!(
        installed["grants"],
        serde_json::json!(["editor.read", "ui.status"])
    );
    let receipts = ok(&req(
        &supervisor,
        &handle,
        custom("receipts"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(receipts["receipts"].as_array().unwrap().len(), 2);
    assert_eq!(receipts["receipts"][0]["capability"], "editor.read");
    assert_eq!(receipts["receipts"][0]["source"], "user");
    assert!(receipts["receipts"][0]["granted_at_ms"].as_u64().unwrap() > 1_700_000_000_000);
    let ndjson = receipts["ndjson"].as_str().unwrap();
    let mut log = scode_ext::receipt::ReceiptLog::new();
    let stats = log.load_ndjson(ndjson.as_bytes()).unwrap();
    assert_eq!(stats.loaded, 2);
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["installed"], 1);
    assert_eq!(status["receipts"], 2);
    assert_eq!(status["extensions"][0]["id"], "s");
    assert_eq!(status["extensions"][0]["active"], false);
    assert_eq!(status["extensions"][0]["fault"], serde_json::Value::Null);
    let over = expect_err(
        &req(
            &supervisor,
            &handle,
            custom("install"),
            serde_json::json!({"id": "t", "grants": ["fs.read"], "scope": "global", "source": "policy"}),
        )
        .unwrap(),
        ErrorCode::Permission,
    );
    assert!(over.message.contains("over-grant"), "{over:?}");
    let unknown = expect_err(
        &req(
            &supervisor,
            &handle,
            custom("install"),
            serde_json::json!({"id": "t", "bogus": 1}),
        )
        .unwrap(),
        ErrorCode::Parse,
    );
    assert!(unknown.message.contains("bogus"));
    let dup = expect_err(
        &install(&supervisor, &handle, "s").unwrap(),
        ErrorCode::Parse,
    );
    assert!(dup.message.contains("no package"), "{dup:?}");
    let _ = dir;
    supervisor.close(&handle).unwrap();
}

#[test]
fn sandbox_selftest_reports_every_denial() {
    let dir = scratch("selftest");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, packages_fd(&[]), true).unwrap();
    let report = ok(&req(
        &supervisor,
        &handle,
        custom("selftest"),
        serde_json::json!({}),
    )
    .unwrap());
    eprintln!("selftest: {report}");
    for check in ["read", "bind", "exec", "memfd", "thread"] {
        assert_eq!(report[check]["pass"], true, "{check}: {report}");
    }
    supervisor.close(&handle).unwrap();
}

#[test]
fn document_over_one_mib_is_e_parse_and_chunking_works() {
    let dir = scratch("document");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![scx(EDITOR_READ, &["editor.read"])];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    ok(&install_with(&supervisor, &handle, "r", &["editor.read"], "policy").unwrap());
    let chunk = "x".repeat(32 * 1024);
    let doc = serde_json::json!({"uri": "file:///big.rs", "language-id": "rust", "revision": 1});
    let mut params = serde_json::json!({"doc": doc, "text": chunk, "more": true});
    for index in 0..32 {
        let reply = ok(&req(&supervisor, &handle, custom("document"), params.clone()).unwrap());
        assert_eq!(reply["final"], false);
        params = serde_json::json!({"text": chunk, "more": true});
        let _ = index;
    }
    let error = expect_err(
        &req(&supervisor, &handle, custom("document"), params).unwrap(),
        ErrorCode::Parse,
    );
    assert!(error.message.contains("over"), "{error:?}");
    let final_reply = ok(&req(
        &supervisor,
        &handle,
        custom("document"),
        serde_json::json!({
            "doc": doc, "text": "small\n", "more": false
        }),
    )
    .unwrap());
    assert_eq!(final_reply["bytes"], 6);
    assert_eq!(final_reply["final"], true);
    let too_big = expect_err(
        &req(
            &supervisor,
            &handle,
            custom("document"),
            serde_json::json!({"doc": doc, "text": "y".repeat(1024 * 1024 + 1)}),
        )
        .unwrap(),
        ErrorCode::Parse,
    );
    assert!(
        too_big.message.contains("over"),
        "a 1 MiB + 1 request travels in the payload and is refused by the host: {too_big:?}"
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn source_keeps_one_clock_and_no_unsafe_or_deserialize() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files: Vec<_> = std::fs::read_dir(&src)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    files.sort();
    let mut instant_files = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap();
        assert!(
            !text.contains("unsafe {") && !text.contains("unsafe fn"),
            "{}",
            path.display()
        );
        assert!(!text.contains(".deserialize("), "{}", path.display());
        assert!(!text.contains("tokio::"), "{}", path.display());
        assert!(
            !text.contains("RLIMIT_AS") && !text.contains("PDEATHSIG"),
            "{}",
            path.display()
        );
        if text.contains("Instant::now()") || text.contains("SystemTime::now()") {
            instant_files.push(path.file_name().unwrap().to_str().unwrap().to_owned());
        }
        let spawns = text.matches(".spawn(").count();
        match path.file_name().unwrap().to_str().unwrap() {
            "epoch.rs" => assert_eq!(spawns, 1),
            "service.rs" => assert_eq!(spawns, 1, "only the selftest thread"),
            other => assert_eq!(spawns, 0, "{other} spawns a thread"),
        }
    }
    assert_eq!(instant_files, vec!["epoch.rs".to_owned()]);
}
