//! Shared helpers for the `scode-acp` integration tests: a supervisor pointed at the real
//! binary, `open` params for the mock agent, `/proc` readers and orphan checks.

#![allow(dead_code)]

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::ipc::Op;
use scode_service::locator::ServiceId;
use scode_service::supervisor::{Launch, Supervisor, SupervisorConfig};
use serde_json::{Value, json};

pub const ID: &str = "scode-acp";

pub fn service_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_scode-acp"))
}

/// Per-test name of the mock agent (`acp-mock-agent-<scratch dir name>`), a symlink to the
/// built binary, so `pgrep -f` is exact for one test even while other tests run.
pub fn mock_tag(dir: &tempfile::TempDir) -> String {
    format!(
        "acp-mock-agent-{}",
        dir.path().file_name().unwrap().to_string_lossy()
    )
}

pub fn mock_exe(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join(mock_tag(dir))
}

pub fn scratch(tag: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix(&format!("scode-acp-{tag}-"))
        .tempdir_in(std::env::temp_dir())
        .expect("scratch dir");
    std::fs::create_dir_all(dir.path().join("services")).expect("services dir");
    std::os::unix::fs::symlink(service_exe(), dir.path().join("services").join(ID))
        .expect("symlink");
    std::os::unix::fs::symlink(
        PathBuf::from(env!("CARGO_BIN_EXE_acp-mock-agent")),
        mock_exe(&dir),
    )
    .expect("mock symlink");
    std::fs::create_dir_all(dir.path().join("ws")).expect("workspace dir");
    dir
}

pub fn root(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("ws")
}

pub fn config(dir: &tempfile::TempDir) -> SupervisorConfig {
    SupervisorConfig {
        services_dir: dir.path().join("services"),
        data_dir: dir.path().join("data"),
        request_timeout: Duration::from_secs(20),
        kill_grace: Duration::from_millis(250),
        hidden_shutdown: Duration::from_millis(200),
        memory_limit: None,
        ..SupervisorConfig::default()
    }
}

pub fn service_id() -> ServiceId {
    ServiceId::new(ID).expect("service id")
}

pub fn doc_fd() -> OwnedFd {
    let file = tempfile::tempfile_in(std::env::temp_dir()).expect("tmpfile");
    OwnedFd::from(file)
}

/// A dup of a document fd (same inode, so the supervisor keys it to the same quarantine slot).
pub fn dup_doc(doc: &OwnedFd) -> OwnedFd {
    doc.try_clone().expect("dup doc")
}

/// Spawns the real binary unsandboxed (it execs the agent CLI), with a minimal environment
/// the agent inherits.
pub fn spawn(supervisor: &Supervisor) -> ScodeResult<scode_service::supervisor::ServiceHandle> {
    spawn_with(supervisor, doc_fd())
}

/// [`spawn`] with an explicit document fd.
pub fn spawn_with(
    supervisor: &Supervisor,
    doc: OwnedFd,
) -> ScodeResult<scode_service::supervisor::ServiceHandle> {
    let mut launch = Launch::new(doc, Vec::<OsString>::new());
    launch.sandbox = false;
    launch.env = vec![
        (
            "PATH".into(),
            std::env::var("PATH").unwrap_or_default().into(),
        ),
        (
            "HOME".into(),
            std::env::var("HOME").unwrap_or_default().into(),
        ),
        (
            "TMPDIR".into(),
            std::env::temp_dir().to_string_lossy().into_owned().into(),
        ),
    ];
    supervisor.spawn(&service_id(), launch)
}

pub fn req(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    op: Op,
    params: Value,
) -> ScodeResult<scode_service::ipc::Delivered> {
    supervisor.request(handle, op, params, Duration::from_secs(20))
}

pub fn req_timeout(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    op: Op,
    params: Value,
    timeout: Duration,
) -> ScodeResult<scode_service::ipc::Delivered> {
    supervisor.request(handle, op, params, timeout)
}

pub fn custom(name: &str) -> Op {
    Op::Custom(name.into())
}

pub fn ok(delivered: &scode_service::ipc::Delivered) -> Value {
    match &delivered.reply {
        scode_service::ipc::Reply::Ok(frame) => frame.result.clone(),
        scode_service::ipc::Reply::Err(frame) => panic!("unexpected error {:?}", frame.error),
    }
}

pub fn err(delivered: &scode_service::ipc::Delivered) -> ScodeError {
    match &delivered.reply {
        scode_service::ipc::Reply::Ok(frame) => panic!("unexpected ok {:?}", frame.result),
        scode_service::ipc::Reply::Err(frame) => frame.error.to_scode(),
    }
}

pub fn open_params(dir: &tempfile::TempDir, args: &[&str]) -> Value {
    open_params_trusted(dir, args, true, false)
}

pub fn open_params_trusted(
    dir: &tempfile::TempDir,
    args: &[&str],
    trusted: bool,
    auto_approve: bool,
) -> Value {
    json!({
        "root": root(dir),
        "trusted": trusted,
        "autoApprove": auto_approve,
        "agent": {
            "command": mock_exe(dir),
            "args": args,
            "env": { "ACP_MOCK_PIDFILE": pidfile(dir), "ACP_MOCK_LOG": dir.path().join("mock.log") }
        }
    })
}

pub fn agent_params(dir: &tempfile::TempDir, args: &[&str]) -> Value {
    json!({
        "root": root(dir),
        "trusted": true,
        "agent": {
            "command": mock_exe(dir),
            "args": args,
            "env": { "ACP_MOCK_PIDFILE": pidfile(dir), "ACP_MOCK_LOG": dir.path().join("mock.log") }
        }
    })
}

pub fn pidfile(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("mock.pid")
}

pub fn mock_pid(dir: &tempfile::TempDir) -> Option<i32> {
    std::fs::read_to_string(pidfile(dir))
        .ok()
        .and_then(|s| s.trim().parse().ok())
}

pub fn mock_log(dir: &tempfile::TempDir) -> Vec<String> {
    std::fs::read_to_string(dir.path().join("mock.log"))
        .map(|s| s.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

pub fn proc_exists(pid: i32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// `pgrep -f acp-mock-agent-<this test's tag>`: the mock agents of this test only.
pub fn mock_agents_alive(dir: &tempfile::TempDir) -> Vec<i32> {
    let tag = mock_tag(dir);
    let output = Command::new("pgrep")
        .args(["-f", &tag])
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .filter(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
                .map(|c| c.contains(&tag))
                .unwrap_or(false)
        })
        .collect()
}

pub fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    predicate()
}

/// Waits until no mock agent of this test is alive; panics with the survivors otherwise.
pub fn assert_no_agents(dir: &tempfile::TempDir, what: &str) {
    if !wait_until(Duration::from_secs(2), || mock_agents_alive(dir).is_empty()) {
        panic!(
            "{what}: mock agents still alive: {:?}",
            mock_agents_alive(dir)
        );
    }
}

/// Per-test process-name tag for the orphan guard.
#[derive(Clone)]
pub struct Tag(pub PathBuf);

impl Tag {
    /// `pgrep -f` survivors of this test.
    pub fn alive(&self) -> Vec<i32> {
        let tag = mock_tag_by_name(&self.0);
        let output = Command::new("pgrep")
            .args(["-f", &tag])
            .output()
            .expect("pgrep");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .filter(|pid| {
                std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
                    .map(|c| c.contains(&tag))
                    .unwrap_or(false)
            })
            .collect()
    }
}

fn mock_tag_by_name(dir: &Path) -> String {
    format!(
        "acp-mock-agent-{}",
        dir.file_name().unwrap().to_string_lossy()
    )
}

/// Tag of a scratch dir.
pub fn tag(dir: &tempfile::TempDir) -> Tag {
    Tag(dir.path().to_path_buf())
}

/// Kills the process group of every survivor of `tag` (the mock and the deaf agent run as
/// their own group leaders), waits briefly, and returns the survivors that could not be
/// reaped. Called by the test guards on every path, panics included, so no fixture outlives
/// its test or holds an inherited lock fd.
pub fn kill_survivors(tag: &Tag) -> Vec<i32> {
    use rustix::process::{Pid, Signal, kill_process_group};
    for pid in tag.alive() {
        if let Some(pgid) = Pid::from_raw(pid) {
            let _ = kill_process_group(pgid, Signal::KILL);
        }
    }
    let _ = wait_until(Duration::from_millis(500), || tag.alive().is_empty());
    tag.alive()
}

/// Opens a panel and asserts no agent was spawned by `open`.
pub fn open(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    dir: &tempfile::TempDir,
    args: &[&str],
) -> Value {
    let opened = req(supervisor, handle, Op::Open, open_params(dir, args)).unwrap();
    let receipt = ok(&opened);
    assert!(
        mock_agents_alive(dir).is_empty(),
        "open alone never spawns an agent"
    );
    receipt
}

/// Opens a panel, runs one `prompt` to its first interruption or end and returns the reply.
pub fn prompt(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    dir: &tempfile::TempDir,
    args: &[&str],
    text: &str,
) -> Value {
    open(supervisor, handle, dir, args);
    let reply = req(
        supervisor,
        handle,
        custom("prompt"),
        json!({ "text": text }),
    )
    .unwrap();
    ok(&reply)
}

pub fn status(supervisor: &Supervisor, handle: &scode_service::supervisor::ServiceHandle) -> Value {
    ok(&req(supervisor, handle, Op::Status, json!({})).unwrap())
}

pub fn close(supervisor: &Supervisor, handle: &scode_service::supervisor::ServiceHandle) {
    let closed = req(supervisor, handle, Op::Close, json!({})).unwrap();
    assert_eq!(ok(&closed)["ok"], true);
}

/// Kinds of the `events` array.
pub fn kinds(reply: &Value) -> Vec<&str> {
    reply["events"]
        .as_array()
        .expect("events")
        .iter()
        .map(|e| e["kind"].as_str().unwrap_or(""))
        .collect()
}

pub fn pss_kib(pid: i32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
        .unwrap()
        .lines()
        .find(|line| line.starts_with("Pss:"))
        .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

/// (utime + stime ticks, voluntary context switches) from `/proc/<pid>/stat` and `/status`.
pub fn cpu_ticks_and_voluntary(pid: i32) -> (u64, u64) {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields: Vec<&str> = stat
        .rsplit(')')
        .next()
        .unwrap()
        .split_whitespace()
        .collect();
    let ticks: u64 = fields[11].parse().unwrap_or(0) + fields[12].parse().unwrap_or(0);
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let voluntary = status
        .lines()
        .find(|line| line.starts_with("voluntary_ctxt_switches:"))
        .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0);
    (ticks, voluntary)
}

pub fn threads_of(pid: i32) -> usize {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap()
        .lines()
        .find(|line| line.starts_with("Threads:"))
        .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

pub fn host_pss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/smaps_rollup")
        .unwrap()
        .lines()
        .find(|line| line.starts_with("Pss:"))
        .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

pub fn open_doc(path: &Path) -> OwnedFd {
    rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .expect("open doc")
}

#[must_use]
pub fn is_code(error: &ScodeError, code: ErrorCode) -> bool {
    error.code == code
}

/// Every event of the current turn, paged through `next`, with the last page's reply.
pub fn turn_events(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
) -> (Value, Vec<Value>) {
    let mut reply = ok(&req(supervisor, handle, custom("events"), json!({ "cursor": 0 })).unwrap());
    let mut events = reply["events"].as_array().cloned().unwrap_or_default();
    while let Some(next) = reply["next"].as_u64() {
        reply = ok(&req(
            supervisor,
            handle,
            custom("events"),
            json!({ "cursor": next }),
        )
        .unwrap());
        events.extend(reply["events"].as_array().cloned().unwrap_or_default());
    }
    (reply, events)
}

/// Polls `events` until `pred(reply, events)` holds; returns the matching reply and every
/// event of the turn so far. Panics with the last reply after `timeout`.
pub fn follow(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    timeout: Duration,
    mut pred: impl FnMut(&Value, &[Value]) -> bool,
) -> (Value, Vec<Value>) {
    let started = Instant::now();
    loop {
        let (reply, events) = turn_events(supervisor, handle);
        if pred(&reply, &events) {
            return (reply, events);
        }
        assert!(
            started.elapsed() < timeout,
            "the turn did not reach the expected state in {timeout:?}: {reply}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// [`follow`] until the turn is not `running` (its first interruption or its end).
pub fn settled(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
) -> (Value, Vec<Value>) {
    follow(supervisor, handle, Duration::from_secs(10), |reply, _| {
        reply["status"] != "running"
    })
}

/// `prompt` then [`settled`]: the reply once the turn first stops running.
pub fn prompt_settled(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    dir: &tempfile::TempDir,
    args: &[&str],
    text: &str,
) -> (Value, Vec<Value>) {
    open(supervisor, handle, dir, args);
    let reply = ok(&req(
        supervisor,
        handle,
        custom("prompt"),
        json!({ "text": text }),
    )
    .unwrap());
    assert_eq!(reply["status"], "running", "{reply}");
    settled(supervisor, handle)
}

/// [`follow`] until the host's answer to `request_id` was applied and the turn is not
/// `running` (its next interruption or its end).
pub fn settled_after(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    request_id: &Value,
) -> (Value, Vec<Value>) {
    follow(supervisor, handle, Duration::from_secs(10), |reply, _| {
        reply["status"] != "running" && reply["request"]["requestId"] != *request_id
    })
}
