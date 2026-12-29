//! M17, second half (owner decision): a service reports the process groups it spawns
//! (`pgid` notices) and the host kills each of them wherever it kills the service — `close`,
//! a fault (a `SIGKILL` from outside, a request deadline), the supervisor's drop — and
//! forgets a group on `pgid_clear`. Only a group led by a descendant of the service is
//! taken: a service must not aim the host's `killpg` anywhere else (its own group is killed
//! anyway; the host's group would be the host).
//!
//! The mock's `pgid` mode starts `/bin/sleep 600.4171` in its own process group; the fixture
//! guard below kills every process carrying that argument, on every test path.

mod common;

use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use common::*;
use rustix::process::{Pid, Signal, getpgrp, kill_process, kill_process_group};
use scode_proto::ErrorCode;
use scode_service::ipc::{Op, Reply};
use scode_service::supervisor::{ServiceHandle, ServiceState, Supervisor, SupervisorConfig};

const SLEEP: &str = "600.4171";

/// Every guard kills every fixture sleeper in the box, so one test at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|guard| guard.into_inner())
}

/// Processes whose command line names the fixture sleeper.
fn sleepers() -> Vec<i32> {
    std::fs::read_dir("/proc")
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
                .filter(|pid| {
                    std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
                        .map(|cmdline| cmdline.contains(SLEEP))
                        .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn no_sleepers() -> bool {
    wait_until(Duration::from_secs(3), || sleepers().is_empty())
}

/// Kills the fixture sleepers (each leads its own group) when the test ends, however it ends.
struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        for pid in sleepers() {
            if let Some(pid) = Pid::from_raw(pid) {
                let _ = kill_process_group(pid, Signal::KILL);
                let _ = kill_process(pid, Signal::KILL);
            }
        }
        if !wait_until(Duration::from_secs(2), || sleepers().is_empty()) {
            eprintln!("pgid_notice: sleepers left: {:?}", sleepers());
        }
    }
}

fn pgid_mock(supervisor: &Supervisor, doc: OwnedFd) -> ServiceHandle {
    spawn(supervisor, doc, args("pgid")).unwrap()
}

/// The mock spawns a sleeper in its own group and hands it to the host; returns its pgid.
fn spawn_group(supervisor: &Supervisor, handle: &ServiceHandle) -> i32 {
    let delivered = supervisor
        .request(
            handle,
            Op::Custom("spawn".into()),
            serde_json::json!({}),
            Duration::from_secs(5),
        )
        .unwrap();
    let Reply::Ok(frame) = &delivered.reply else {
        panic!("{:?}", delivered.reply)
    };
    let pgid = frame.result["pgid"].as_i64().expect("pgid") as i32;
    assert!(
        wait_until(Duration::from_secs(2), || {
            std::fs::read_to_string(format!("/proc/{pgid}/cmdline"))
                .map(|cmdline| cmdline.contains(SLEEP))
                .unwrap_or(false)
        }),
        "the announced group {pgid} is not a live sleeper: {:?}",
        sleepers()
    );
    pgid
}

fn claim(supervisor: &Supervisor, handle: &ServiceHandle, pgid: i32) {
    let delivered = supervisor
        .request(
            handle,
            Op::Custom("claim".into()),
            serde_json::json!({ "pgid": pgid }),
            Duration::from_secs(5),
        )
        .unwrap();
    assert!(
        matches!(delivered.reply, Reply::Ok(_)),
        "{:?}",
        delivered.reply
    );
}

fn wait_reaped(handle: &ServiceHandle) -> bool {
    wait_until(Duration::from_secs(3), || handle.reaped())
}

#[test]
fn m17_a_sigkilled_service_takes_its_reported_groups_down() {
    let _serial = serial();
    let _guard = Guard;
    let dir = scratch("m17-kill");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = pgid_mock(&supervisor, doc);
    let _pgid = spawn_group(&supervisor, &handle);
    kill_process(Pid::from_raw(handle.pid()).unwrap(), Signal::KILL).unwrap();
    assert!(wait_reaped(&handle), "the service was not reaped");
    assert!(
        no_sleepers(),
        "the group the service reported outlived the SIGKILLed service: {:?}",
        sleepers()
    );
    assert_eq!(
        handle.state(),
        ServiceState::Quarantined {
            reason: "killed by signal 9".into()
        }
    );
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn m17_host_close_takes_the_reported_groups_down() {
    let _serial = serial();
    let _guard = Guard;
    let dir = scratch("m17-close");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = pgid_mock(&supervisor, doc);
    let _pgid = spawn_group(&supervisor, &handle);
    supervisor.close(&handle).unwrap();
    assert!(
        no_sleepers(),
        "the reported group outlived close(): {:?}",
        sleepers()
    );
    assert_eq!(handle.state(), ServiceState::Closed);
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn m17_a_request_deadline_takes_the_reported_groups_down() {
    let _serial = serial();
    let _guard = Guard;
    let dir = scratch("m17-deadline");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = pgid_mock(&supervisor, doc);
    let _pgid = spawn_group(&supervisor, &handle);
    let error = supervisor
        .request(
            &handle,
            Op::Custom("hang".into()),
            serde_json::json!({}),
            Duration::from_millis(500),
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout, "{error:?}");
    assert!(wait_reaped(&handle));
    assert!(
        no_sleepers(),
        "the reported group outlived the deadline that killed the service: {:?}",
        sleepers()
    );
    assert_eq!(
        handle.state(),
        ServiceState::Quarantined {
            reason: "deadline 500 ms".into()
        }
    );
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn m17_dropping_the_supervisor_takes_the_reported_groups_down() {
    let _serial = serial();
    let _guard = Guard;
    let dir = scratch("m17-drop");
    let supervisor = Supervisor::new(SupervisorConfig {
        request_timeout: Duration::from_secs(30),
        ..config(&dir)
    });
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = pgid_mock(&supervisor, doc);
    let pid = handle.pid();
    let _pgid = spawn_group(&supervisor, &handle);
    drop(handle);
    drop(supervisor);
    assert!(
        wait_until(Duration::from_secs(3), || !proc_exists(pid)),
        "the service outlived its supervisor: {pid}"
    );
    assert!(
        no_sleepers(),
        "the reported group outlived the dropped supervisor: {:?}",
        sleepers()
    );
}

/// `pgid_clear` retires a group: the host no longer kills it (a recycled pgid must never be
/// hit), here the sleeper outlives `close()` and the guard reaps it.
#[test]
fn m17_pgid_clear_makes_the_host_forget_the_group() {
    let _serial = serial();
    let _guard = Guard;
    let dir = scratch("m17-clear");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let handle = pgid_mock(&supervisor, doc);
    let pgid = spawn_group(&supervisor, &handle);
    let cleared = supervisor
        .request(
            &handle,
            Op::Custom("clear".into()),
            serde_json::json!({ "pgid": pgid }),
            Duration::from_secs(5),
        )
        .unwrap();
    assert!(matches!(cleared.reply, Reply::Ok(_)));
    std::thread::sleep(Duration::from_millis(100));
    supervisor.close(&handle).unwrap();
    assert!(wait_zero_threads(&supervisor));
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        proc_exists(pgid) && !sleepers().is_empty(),
        "a retired group was killed on close"
    );
}

/// A group the service did not spawn is ignored: the host's own group, pid 0 and a sleeper
/// the test itself started all survive the service's death, while the service's own sleeper
/// (spawned in the same service) is killed.
#[test]
fn m17_a_pgid_that_is_not_a_descendant_of_the_service_is_ignored() {
    let _serial = serial();
    let _guard = Guard;
    let dir = scratch("m17-foreign");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let mut mine = Command::new("/bin/sleep")
        .arg(SLEEP)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mine_pid = mine.id() as i32;
    let handle = pgid_mock(&supervisor, doc);
    let _own = spawn_group(&supervisor, &handle);
    claim(&supervisor, &handle, mine_pid);
    claim(&supervisor, &handle, 0);
    claim(&supervisor, &handle, getpgrp().as_raw_pid());
    claim(&supervisor, &handle, 1);
    assert_eq!(handle.state(), ServiceState::Active);
    kill_process(Pid::from_raw(handle.pid()).unwrap(), Signal::KILL).unwrap();
    assert!(wait_reaped(&handle));
    assert!(
        wait_until(Duration::from_secs(3), || sleepers() == vec![mine_pid]),
        "only the foreign sleeper must survive: {:?} (foreign {mine_pid})",
        sleepers()
    );
    let _ = mine.kill();
    let _ = mine.wait();
    assert!(wait_zero_threads(&supervisor));
}
