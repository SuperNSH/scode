//! Shared helpers for the `scode-ext-host` integration tests: `.scx` builders over the WAT
//! fixtures of `crates/scode-ext`, a memfd "fd 0" carrying a stream of packages, a supervisor
//! pointed at the real binary, and `/proc` readers.

#![allow(dead_code)]

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::fs::{MemfdFlags, memfd_create};
use scode_ext::receipt::Package;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::ipc::{Channel, Delivered, Frame, Limits, Op, Reply, Request};
use scode_service::locator::ServiceId;
use scode_service::sandbox::SandboxPolicy;
use scode_service::supervisor::{Launch, Supervisor, SupervisorConfig};

pub const ID: &str = "scode-ext-host";

pub const WELL_BEHAVED: &str =
    include_str!("../../../../crates/scode-ext/tests/fixtures/well_behaved.wat");
pub const ACTIVATE_LOOP: &str = include_str!("../fixtures/activate_loop.wat");
pub const FUEL_LOOP: &str =
    include_str!("../../../../crates/scode-ext/tests/fixtures/fuel_loop.wat");
pub const EPOCH_BLOCKED: &str = include_str!("../fixtures/epoch_blocked.wat");
pub const MEMORY_HOG: &str =
    include_str!("../../../../crates/scode-ext/tests/fixtures/memory_hog.wat");
pub const FOREIGN_IMPORT: &str =
    include_str!("../../../../crates/scode-ext/tests/fixtures/foreign_import.wat");
pub const WASI_IMPORT: &str =
    include_str!("../../../../crates/scode-ext/tests/fixtures/wasi_import.wat");
pub const EDITOR_READ: &str = include_str!("../fixtures/editor_read.wat");
pub const BIG_STRINGS: &str = include_str!("../fixtures/big_strings.wat");
pub const START_READS: &str = include_str!("../fixtures/start_reads.wat");
pub const EVENT_READS: &str = include_str!("../fixtures/event_reads.wat");
pub const ACTIVATE_READS: &str = include_str!("../fixtures/activate_reads.wat");
pub const HUGE_ERROR: &str = include_str!("../fixtures/huge_error.wat");

/// A manifest requesting `capabilities`.
pub fn manifest(name: &str, capabilities: &[&str]) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "name": name,
        "version": "1.0.0",
        "api": "^1",
        "capabilities": capabilities,
        "permissions": "none",
    }))
    .unwrap()
}

/// An unsigned `.scx` holding the compiled `wat` component.
pub fn scx(wat: &str, capabilities: &[&str]) -> Vec<u8> {
    scx_signed(wat, capabilities, None)
}

/// An `.scx` with an explicit signature envelope (`Some` bytes, however bogus).
pub fn scx_signed(wat: &str, capabilities: &[&str], signature: Option<Vec<u8>>) -> Vec<u8> {
    Package::new(
        manifest("ext.test.fixture", capabilities),
        wat::parse_str(wat).unwrap(),
        signature,
    )
    .unwrap()
    .to_scx()
    .unwrap()
}

/// A memfd holding every package back to back (the fd 0 stream).
pub fn packages_fd(packages: &[Vec<u8>]) -> OwnedFd {
    let fd = memfd_create("scode-ext-host-packages", MemfdFlags::empty()).expect("memfd");
    let file = std::fs::File::from(fd);
    let mut at = 0;
    for package in packages {
        file.write_all_at(package, at).expect("write package");
        at += package.len() as u64;
    }
    file.into()
}

pub fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_scode-ext-host"))
}

pub fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("scode-ext-host-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("services")).expect("services dir");
    let link = dir.join("services").join(ID);
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(exe(), &link).expect("symlink");
    std::fs::create_dir_all(dir.join("data")).expect("data dir");
    dir
}

pub fn config(dir: &std::path::Path) -> SupervisorConfig {
    SupervisorConfig {
        services_dir: dir.join("services"),
        data_dir: dir.join("data"),
        sandbox: SandboxPolicy {
            font_dirs: Vec::new(),
            ..SandboxPolicy::default()
        },
        request_timeout: Duration::from_secs(10),
        kill_grace: Duration::from_millis(250),
        hidden_shutdown: Duration::from_millis(200),
        memory_limit: None,
    }
}

pub fn service_id() -> ServiceId {
    ServiceId::new(ID).expect("service id")
}

/// Spawns the real binary with the package stream on fd 0, sandboxed (`--sandbox <json>`).
pub fn spawn(
    supervisor: &Supervisor,
    packages: OwnedFd,
    allow_unsigned: bool,
) -> ScodeResult<scode_service::supervisor::ServiceHandle> {
    spawn_with(
        supervisor,
        packages,
        if allow_unsigned {
            &["--allow-unsigned"]
        } else {
            &[]
        },
    )
}

/// [`spawn`] with extra argv (e.g. `--limits <json>`).
pub fn spawn_with(
    supervisor: &Supervisor,
    packages: OwnedFd,
    extra: &[&str],
) -> ScodeResult<scode_service::supervisor::ServiceHandle> {
    let args: Vec<OsString> = extra.iter().map(OsString::from).collect();
    let mut launch = Launch::new(packages, args);
    launch.sandbox = true;
    supervisor.spawn(&service_id(), launch)
}

pub fn req(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    op: Op,
    params: serde_json::Value,
) -> ScodeResult<Delivered> {
    supervisor.request(handle, op, params, Duration::from_secs(10))
}

pub fn custom(name: &str) -> Op {
    Op::Custom(name.into())
}

pub fn install(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    id: &str,
) -> ScodeResult<Delivered> {
    install_with(supervisor, handle, id, &[], "policy")
}

pub fn install_with(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    id: &str,
    grants: &[&str],
    source: &str,
) -> ScodeResult<Delivered> {
    req(
        supervisor,
        handle,
        custom("install"),
        serde_json::json!({ "id": id, "grants": grants, "scope": "global", "source": source }),
    )
}

pub fn activate(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    id: &str,
) -> ScodeResult<Delivered> {
    req(
        supervisor,
        handle,
        custom("activate"),
        serde_json::json!({ "id": id }),
    )
}

pub fn deactivate(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    id: &str,
) -> ScodeResult<Delivered> {
    req(
        supervisor,
        handle,
        custom("deactivate"),
        serde_json::json!({ "id": id }),
    )
}

pub fn call(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    id: &str,
    op: &str,
    params: serde_json::Value,
) -> ScodeResult<Delivered> {
    req(
        supervisor,
        handle,
        custom("call"),
        serde_json::json!({ "id": id, "op": op, "params": params }),
    )
}

#[track_caller]
pub fn ok(delivered: &Delivered) -> serde_json::Value {
    match &delivered.reply {
        Reply::Ok(frame) => frame.result.clone(),
        Reply::Err(frame) => panic!("unexpected error {:?}", frame.error),
    }
}

#[track_caller]
pub fn err(delivered: &Delivered) -> ScodeError {
    match &delivered.reply {
        Reply::Ok(frame) => panic!("unexpected ok {:?}", frame.result),
        Reply::Err(frame) => frame.error.to_scode(),
    }
}

/// Asserts an `E_<code>` reply and returns the error.
#[track_caller]
pub fn expect_err(delivered: &Delivered, code: ErrorCode) -> ScodeError {
    let error = err(delivered);
    assert_eq!(error.code, code, "{error:?}");
    error
}

pub fn proc_exists(pid: i32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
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

/// `Threads:` field of `/proc/<pid>/status`.
pub fn threads_of(pid: i32) -> usize {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap()
        .lines()
        .find(|line| line.starts_with("Threads:"))
        .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

/// `VmRSS:` in KiB of `/proc/<pid>/status`.
pub fn vm_rss_kib(pid: i32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap()
        .lines()
        .find(|line| line.starts_with("VmRSS:"))
        .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

/// PSS in KiB from `/proc/<pid>/smaps_rollup`.
pub fn pss_kib(pid: i32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
        .unwrap()
        .lines()
        .find(|line| line.starts_with("Pss:"))
        .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

/// (utime + stime ticks, voluntary context switches) of a process.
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

/// A raw spawn (no supervisor): the package stream on fd 0, a socketpair on fd 1, the
/// sandbox flag on. Returns the child, the host-side channel and the child's pid.
pub struct Raw {
    /// The process.
    pub child: Child,
    /// The socket.
    pub channel: Channel,
}

pub fn spawn_raw(args: &[&str], packages: OwnedFd) -> Raw {
    let (parent, child_end) = std::os::unix::net::UnixStream::pair().unwrap();
    let child = Command::new(exe())
        .args(args)
        .env_clear()
        .stdin(Stdio::from(packages))
        .stdout(Stdio::from(OwnedFd::from(child_end)))
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn scode-ext-host");
    Raw {
        child,
        channel: Channel::new(parent, Limits::default()),
    }
}

pub fn send(channel: &Channel, request: &Request) {
    channel
        .send_frame(&Frame::json(serde_json::to_value(request).unwrap()))
        .unwrap();
}

pub fn recv(channel: &mut Channel) -> Reply {
    let received = channel.recv_reply().unwrap().expect("reply");
    Reply::from_header(&received.frame.header).unwrap()
}
