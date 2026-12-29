//! M17, second half: `scode-acp` reports its agent's process group to the host — a `pgid`
//! notice right after the spawn, `pgid_clear` once the agent is gone — so the host kills the
//! agent wherever it kills the service: a `SIGKILL` of the service, a request deadline,
//! `close()`. Before, an agent that ignored stdin EOF outlived a SIGKILLed service
//! (`research/notes/audit-v3-fix-acp.md`, M17 second half).
//!
//! Fixtures: `tests/sleeper_agent.sh` (answers the handshake, then sleeps; its own marker
//! `1002.5177`) and a bare `/bin/sleep 1002.5177` as the agent. The guard kills every process
//! carrying the marker, on every path.

mod common;

use std::os::fd::OwnedFd;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use common::*;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use scode_proto::ErrorCode;
use scode_service::ipc::{Channel, Frame, Limits, Notice, Op, Received, Reply, Request, as_notice};
use scode_service::supervisor::{ServiceHandle, ServiceState, Supervisor};
use serde_json::{Value, json};

const MARKER: &str = "1002.5177";

/// Every guard kills every process carrying the marker, so one test at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|guard| guard.into_inner())
}

/// Every process whose command line carries the fixture marker (the sleeper of the deaf
/// script, or a bare `/bin/sleep`): the whole process group is the agent's.
fn sleepers() -> Vec<i32> {
    std::fs::read_dir("/proc")
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
                .filter(|pid| {
                    std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
                        .map(|cmdline| cmdline.contains(MARKER))
                        .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn sleepers_up() -> bool {
    wait_until(Duration::from_secs(3), || !sleepers().is_empty())
}

fn no_sleepers(what: &str) {
    assert!(
        wait_until(Duration::from_secs(3), || sleepers().is_empty()),
        "{what}: the agent's process group outlived the service: {:?}",
        sleepers()
    );
}

fn wait_reaped(handle: &ServiceHandle) -> bool {
    wait_until(Duration::from_secs(3), || handle.reaped())
}

fn idle(supervisor: &Supervisor) -> bool {
    wait_until(Duration::from_secs(3), || {
        let stats = supervisor.stats();
        stats.threads_alive == 0 && !stats.reaper_alive && stats.active == 0
    })
}

/// Kills the fixture agents and mock agents on every path, panics included.
struct Fixtures {
    tag: Tag,
}

impl Drop for Fixtures {
    fn drop(&mut self) {
        for pid in sleepers() {
            if let Some(pid) = Pid::from_raw(pid) {
                let _ = kill_process_group(pid, Signal::KILL);
                let _ = kill_process(pid, Signal::KILL);
            }
        }
        let _ = kill_survivors(&self.tag);
        if !wait_until(Duration::from_secs(3), || {
            sleepers().is_empty() && self.tag.alive().is_empty()
        }) {
            eprintln!(
                "pgid_notice: fixtures left: sleepers {:?}, agents {:?}",
                sleepers(),
                self.tag.alive()
            );
        }
    }
}

/// The deaf script under this test's tag, so the tag guard sees its `sh`.
fn deaf_script(dir: &tempfile::TempDir) -> PathBuf {
    let script = dir.path().join(format!("{}.sh", mock_tag(dir)));
    let agent = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/sleeper_agent.sh");
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    if let Err(error) = symlink(&agent, &script)
        && error.kind() != std::io::ErrorKind::AlreadyExists
    {
        panic!("symlink {script:?}: {error}");
    }
    script
}

fn open_with(
    supervisor: &Supervisor,
    handle: &ServiceHandle,
    dir: &tempfile::TempDir,
    agent: Value,
) {
    let opened = req(
        supervisor,
        handle,
        Op::Open,
        json!({ "root": root(dir), "trusted": true, "agent": agent }),
    )
    .unwrap();
    ok(&opened);
}

fn open_deaf(supervisor: &Supervisor, handle: &ServiceHandle, dir: &tempfile::TempDir) {
    open_with(
        supervisor,
        handle,
        dir,
        json!({ "command": deaf_script(dir) }),
    );
}

fn open_sleep(supervisor: &Supervisor, handle: &ServiceHandle, dir: &tempfile::TempDir) {
    open_with(
        supervisor,
        handle,
        dir,
        json!({ "command": "/bin/sleep", "args": [MARKER] }),
    );
}

#[test]
fn m17b_a_sigkilled_service_takes_the_agent_group_down() {
    let _serial = serial();
    let dir = scratch("m17b-kill");
    let _guard = Fixtures { tag: tag(&dir) };
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open_deaf(&supervisor, &handle, &dir);
    let reply = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "p" }),
    )
    .unwrap());
    assert_eq!(reply["status"], "running", "{reply}");
    assert!(sleepers_up(), "the deaf agent's sleeper is up");
    kill_process(Pid::from_raw(handle.pid()).unwrap(), Signal::KILL).unwrap();
    assert!(wait_reaped(&handle), "the service was not reaped");
    no_sleepers("a SIGKILLed service");
    assert_eq!(
        handle.state(),
        ServiceState::Quarantined {
            reason: "killed by signal 9".into()
        }
    );
    assert!(idle(&supervisor));
}

#[test]
fn m17b_a_deadline_fault_takes_the_probe_agent_down() {
    let _serial = serial();
    let dir = scratch("m17b-deadline");
    let _guard = Fixtures { tag: tag(&dir) };
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    let error = req_timeout(
        &supervisor,
        &handle,
        custom("catalog"),
        json!({ "root": root(&dir), "trusted": true, "agent": { "command": "/bin/sleep", "args": [MARKER] } }),
        Duration::from_millis(500),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout, "{error:?}");
    assert!(wait_reaped(&handle));
    no_sleepers("a deadline that killed the service");
    assert_eq!(
        handle.state(),
        ServiceState::Quarantined {
            reason: "deadline 500 ms".into()
        }
    );
    assert!(idle(&supervisor));
}

#[test]
fn m17b_host_close_takes_the_agent_group_down() {
    let _serial = serial();
    let dir = scratch("m17b-close");
    let _guard = Fixtures { tag: tag(&dir) };
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor).unwrap();
    open_sleep(&supervisor, &handle, &dir);
    let reply = ok(&req(
        &supervisor,
        &handle,
        custom("prompt"),
        json!({ "text": "p" }),
    )
    .unwrap());
    assert_eq!(reply["status"], "running", "{reply}");
    assert!(sleepers_up());
    supervisor.close(&handle).unwrap();
    no_sleepers("close()");
    assert_eq!(handle.state(), ServiceState::Closed);
    assert!(idle(&supervisor));
}

/// The exact frames: the `pgid` notice is on the wire while the turn runs, the `pgid_clear`
/// for the same group once the agent is gone, both before the next reply.
#[test]
fn the_pgid_notice_is_written_during_the_turn_and_pgid_clear_after_it() {
    let _serial = serial();
    let dir = scratch("m17b-wire");
    let _guard = Fixtures { tag: tag(&dir) };
    let (mut host, mut child, doc) = spawn_raw();
    send(&host, 1, Op::Open, open_params(&dir, &[]));
    assert!(matches!(reply_of(&mut host), Reply::Ok(_)));
    send(&host, 2, custom("prompt"), json!({ "text": "hello" }));
    let mut pgid = None;
    let mut answered = false;
    while pgid.is_none() || !answered {
        let received = recv_within(&mut host, Duration::from_secs(5)).unwrap_or_else(|| {
            panic!("no pgid notice ({pgid:?}) or no prompt reply ({answered}) in time")
        });
        match as_notice(&received.frame.header) {
            Some(Notice::Pgid(p)) => pgid = Some(p),
            Some(Notice::PgidClear(p)) => panic!("pgid_clear {p} before pgid"),
            Some(Notice::Started { .. }) => {}
            None => {
                let reply = Reply::from_header(&received.frame.header).unwrap();
                assert_eq!(reply.id(), 2, "{reply:?}");
                assert_eq!(reply.generation(), 0);
                answered = true;
            }
        }
    }
    let pgid = pgid.unwrap();
    assert!(pgid > 1);
    let mut cleared = None;
    while cleared.is_none() {
        let received = recv_within(&mut host, Duration::from_secs(5))
            .unwrap_or_else(|| panic!("no pgid_clear {pgid} after the turn"));
        if let Some(Notice::PgidClear(p)) = as_notice(&received.frame.header) {
            cleared = Some(p);
        }
    }
    assert_eq!(cleared, Some(pgid), "pgid_clear names the retired group");
    assert!(
        wait_until(Duration::from_secs(2), || !proc_exists(pgid as i32)),
        "the agent {pgid} outlived its pgid_clear"
    );
    send(&host, 3, custom("events"), json!({}));
    let events = reply_of(&mut host);
    let Reply::Ok(frame) = events else {
        panic!("{events:?}")
    };
    assert_eq!(frame.result["status"], "done", "{}", frame.result);
    drop(doc);
    host.shutdown_write().unwrap();
    let status = child.0.wait().unwrap();
    assert!(status.success(), "{status}");
}

/// The raw service process: killed on every path, waited for.
struct RawChild(Child);

impl Drop for RawChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The service over a raw channel (no supervisor): fd 0 a document, fd 1 the socket.
fn spawn_raw() -> (Channel, RawChild, OwnedFd) {
    let (parent, child_end) = UnixStream::pair().unwrap();
    let child_end: OwnedFd = child_end.into();
    let doc = doc_fd();
    let child = Command::new(service_exe())
        .stdin(Stdio::from(doc.try_clone().unwrap()))
        .stdout(Stdio::from(child_end))
        .stderr(Stdio::null())
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", std::env::var("HOME").unwrap_or_default())
        .env(
            "TMPDIR",
            std::env::temp_dir().to_string_lossy().into_owned(),
        )
        .process_group(0)
        .spawn()
        .unwrap();
    (
        Channel::new(parent, Limits::default()),
        RawChild(child),
        doc,
    )
}

fn send(host: &Channel, id: u64, op: Op, params: Value) {
    let request = Request::new(id, 0, op, params);
    host.send_frame(&Frame::json(serde_json::to_value(&request).unwrap()))
        .unwrap();
}

fn reply_of(host: &mut Channel) -> Reply {
    loop {
        let received = recv_within(host, Duration::from_secs(10)).expect("no reply in time");
        if as_notice(&received.frame.header).is_some() {
            continue;
        }
        return Reply::from_header(&received.frame.header).unwrap();
    }
}

/// The next frame, or `None` when none arrived within `timeout`.
fn recv_within(host: &mut Channel, timeout: Duration) -> Option<Received> {
    let mut fds = [PollFd::new(host.stream(), PollFlags::IN)];
    let ready = poll(&mut fds, Some(&timeout.try_into().ok()?)).ok()?;
    (ready > 0).then(|| host.recv().unwrap().expect("frame"))
}
