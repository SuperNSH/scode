//! Linux self-sandbox: spawn `scode-mock-service sandbox-selftest --sandbox` and read the probes.

#![cfg(all(target_os = "linux", feature = "sandbox"))]

mod common;

use std::time::Duration;

use common::*;
use scode_service::ipc::{Op, Reply};
use scode_service::supervisor::{Launch, Supervisor};

/// `LANDLOCK_ACCESS_FS_WRITE_FILE | REMOVE_DIR | REMOVE_FILE | MAKE_{CHAR,DIR,REG,SOCK,FIFO,BLOCK,SYM}`.
const WRITE_FAMILY_ABI1: u64 = 0x2 | 0x10 | 0x20 | 0x40 | 0x80 | 0x100 | 0x200 | 0x400 | 0x800;

#[test]
fn linux_sandbox_denies_fs_net_exec_but_keeps_threads_fd0_and_memfd() {
    let dir = scratch("sandbox");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"document bytes for fd 0");
    let probe_dir = dir.path().join("probe");
    std::fs::create_dir(&probe_dir).unwrap();
    std::fs::write(probe_dir.join("victim.txt"), b"victim").unwrap();
    let mut launch = Launch::new(doc, args("sandbox-selftest"));
    launch.sandbox = true;
    launch.env.push((
        std::ffi::OsString::from("SCODE_PROBE_DIR"),
        probe_dir.as_os_str().to_os_string(),
    ));
    let handle = supervisor.spawn(&service_id(), launch).unwrap();
    let delivered = supervisor
        .request(
            &handle,
            Op::Status,
            serde_json::json!({}),
            Duration::from_secs(10),
        )
        .unwrap();
    let Reply::Ok(frame) = &delivered.reply else {
        panic!("{:?}", delivered.reply);
    };
    let report = &frame.result["selftest"];
    eprintln!("{}", serde_json::to_string_pretty(report).unwrap());
    assert_eq!(report["applied"], true, "{report}");
    let abi = report["report"]["landlock_abi"].as_u64().unwrap();
    assert!((1..=6).contains(&abi), "abi {abi}");
    let err = |key: &str| report[key]["err"].as_str().unwrap_or_default().to_owned();
    let ok = |key: &str| report[key]["ok"].as_str().map(str::to_owned);
    assert!(
        err("read_etc_hostname").contains("denied"),
        "{}",
        err("read_etc_hostname")
    );
    assert!(
        err("udp_bind").contains("denied") || err("udp_bind").contains("Operation not permitted"),
        "{}",
        err("udp_bind")
    );
    assert!(
        err("tcp_connect").contains("denied")
            || err("tcp_connect").contains("Operation not permitted"),
        "{}",
        err("tcp_connect")
    );
    assert!(
        err("exec_true").contains("denied") || err("exec_true").contains("Operation not permitted"),
        "{}",
        err("exec_true")
    );
    assert_eq!(report["thread_ran"], true);
    assert_eq!(ok("fd0_bytes").as_deref(), Some("23"));
    assert_eq!(ok("memfd_size").as_deref(), Some("3"));
    let writes = &report["write_probes"];
    let werr = |key: &str| writes[key]["err"].as_str().unwrap_or_default().to_owned();
    for probe in ["create", "truncate", "unlink", "rename", "mkdir", "symlink"] {
        assert!(
            werr(probe).contains("denied") || werr(probe).contains("not permitted"),
            "{probe} was not denied under Landlock: {writes}"
        );
    }
    let handled = report["report"]["handled_access"].as_u64().unwrap_or(0);
    assert_eq!(
        handled & WRITE_FAMILY_ABI1,
        WRITE_FAMILY_ABI1,
        "write-family rights not handled: {}",
        report["report"]
    );
    assert_eq!(
        std::fs::read(probe_dir.join("victim.txt")).unwrap(),
        b"victim",
        "the sandboxed service changed the probe dir"
    );
    assert_eq!(std::fs::read_dir(&probe_dir).unwrap().count(), 1);
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
}
