//! The binary fails closed: no `--sandbox` and a malformed policy both exit 2 before fd 0 is
//! read; `--sandbox` without a policy proceeds to the fd 1 check; `--no-sandbox` is explicit.

mod common;

use std::io::Read;
use std::process::{Command, Stdio};

use common::exe;

fn run(argv: &[&str]) -> (Option<i32>, String) {
    let mut child = Command::new(exe())
        .args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let status = child.wait().unwrap();
    let mut stderr = String::new();
    child.stderr.unwrap().read_to_string(&mut stderr).unwrap();
    (status.code(), stderr)
}

#[test]
fn without_a_sandbox_flag_the_binary_exits_2() {
    let (code, stderr) = run(&[]);
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("refusing to run unsandboxed"), "{stderr}");
}

#[test]
fn malformed_policy_json_exits_2_instead_of_defaulting() {
    let (code, stderr) = run(&["--sandbox", "{not json"]);
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("policy json"), "{stderr}");
}

#[test]
fn sandbox_without_a_policy_passes_the_gate_and_fails_on_fd1() {
    let (code, stderr) = run(&["--sandbox", "not-a-json-policy"]);
    assert_ne!(code, Some(2), "{code:?} {stderr}");
    assert!(stderr.contains("fd 1"), "{stderr}");
}

#[test]
fn no_sandbox_flag_is_the_explicit_opt_out() {
    let (code, stderr) = run(&["--no-sandbox"]);
    assert_ne!(code, Some(2), "{code:?} {stderr}");
    assert!(stderr.contains("fd 1"), "{stderr}");
}
