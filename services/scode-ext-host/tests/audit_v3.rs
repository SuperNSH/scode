//! Audit v3 (`research/notes/audit-v3-fix-ext.md`): H3 on the ext-host side, M32 (a cancelled
//! broadcast keeps the extensions that were not visited), Improvement #4 (a 1 MiB document in
//! one frame) and the ext LOWs.

mod common;

use std::time::{Duration, Instant};

use common::*;
use scode_proto::ErrorCode;
use scode_service::ipc::Op;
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
        error.message.len() <= 4096 && error.detail.as_ref().is_none_or(|detail| detail.len() <= 16_384),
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
    eprintln!("measured: 1 MiB document in one frame in {:?}", started.elapsed());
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
    let read = ok(&call(&supervisor, &handle, "r", "editor.read", serde_json::json!({})).unwrap());
    let text = read["result"].as_str().unwrap();
    assert_eq!(text, "{\"text\":\"first\n\"}", "the guest read line 0");
    supervisor.close(&handle).unwrap();
}
