//! Review E: the per-service memory limit through a systemd user scope — enforced and
//! reported when the user manager is reachable, reported honestly and skipped cleanly when
//! it is not, never a refused spawn.

mod common;

use std::path::Path;
use std::time::Duration;

use common::*;
use scode_proto::ErrorCode;
use scode_service::cgroup::{MemoryScope, PROBE_TIMEOUT};
use scode_service::ipc::{Op, Reply};
use scode_service::supervisor::{MemoryLimitStatus, Supervisor, SupervisorConfig};

const LIMIT: u64 = 64 * 1024 * 1024;

fn limited(dir: &tempfile::TempDir) -> Supervisor {
    Supervisor::new(SupervisorConfig {
        memory_limit: Some(LIMIT),
        ..config(dir)
    })
}

#[test]
fn e1_memory_limit_is_enforced_through_a_scope_or_skipped_with_the_reason() {
    let dir = scratch("review-cgroup");
    let supervisor = limited(&dir);
    let status = supervisor.stats().memory_limit;
    eprintln!("e1: memory_limit status: {status:?}");
    let MemoryLimitStatus::Applied(description) = status else {
        if let MemoryLimitStatus::MemtagOnly(reason) = &status {
            eprintln!("e1: skipped, no user manager scope on this box: {reason}");
            return;
        }
        panic!("memory_limit configured but status is {status:?}");
    };
    assert!(description.contains("MemoryMax=67108864"), "{description}");
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("cgroup-selftest")).unwrap();
    let delivered = supervisor
        .request(
            &handle,
            Op::Status,
            serde_json::json!({}),
            Duration::from_secs(10),
        )
        .unwrap();
    let Reply::Ok(frame) = &delivered.reply else {
        panic!("{:?}", delivered.reply)
    };
    eprintln!("e1: service cgroup: {}", frame.result["cgroup"]);
    let cgroup = frame.result["cgroup"]["cgroup"]
        .as_str()
        .unwrap_or_default();
    assert!(
        cgroup.starts_with("user.slice/") && cgroup.ends_with(".scope"),
        "the service does not run in a user scope: {cgroup}"
    );
    assert_eq!(frame.result["cgroup"]["memory.max"], "67108864");
    assert!(handle.pid() > 0);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn e2_a_missing_systemd_run_is_reported_not_fatal() {
    let started = std::time::Instant::now();
    let probe = MemoryScope::probe("/nonexistent/systemd-run", Duration::from_secs(2));
    let reason = probe.expect_err("a nonexistent wrapper must not probe clean");
    eprintln!("e2: probe → {reason}");
    assert!(reason.contains("No such file"), "{reason}");
    assert!(started.elapsed() < Duration::from_secs(2));
    let dir = scratch("review-cgroup-none");
    let disabled = Supervisor::new(config(&dir));
    assert_eq!(disabled.stats().memory_limit, MemoryLimitStatus::Disabled);
    let scope = MemoryScope::available(LIMIT, PROBE_TIMEOUT);
    match &scope {
        Ok(scope) => {
            assert_eq!(scope.limit_bytes(), LIMIT);
            assert!(scope.describe().ends_with("MemoryMax=67108864"));
            assert_eq!(scope.program(), Path::new("systemd-run"));
            let argv: Vec<String> = scope
                .prefix("scode-test-unit")
                .unwrap()
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            assert_eq!(
                argv,
                [
                    "--user",
                    "--scope",
                    "--quiet",
                    "--collect",
                    "--unit",
                    "scode-test-unit",
                    "-p",
                    "MemoryMax=67108864",
                    "--"
                ]
            );
            let error = scope.prefix("bad/unit").unwrap_err();
            assert_eq!(error.code, ErrorCode::Parse);
        }
        Err(reason) => eprintln!("e2: skipped, no user manager scope on this box: {reason}"),
    }
}

#[test]
fn e3_a_scope_unit_cannot_outlive_its_service_on_close() {
    let dir = scratch("review-cgroup-close");
    let supervisor = limited(&dir);
    if !matches!(
        supervisor.stats().memory_limit,
        MemoryLimitStatus::Applied(_)
    ) {
        eprintln!("e3: skipped, no user manager scope on this box");
        return;
    }
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = spawn(&supervisor, doc, args("ignore-eof")).unwrap();
    let pid = handle.pid();
    assert!(proc_exists(pid));
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
    assert!(!proc_exists(pid), "the scoped service survived close()");
}
