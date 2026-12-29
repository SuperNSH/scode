//! Shared helpers for the integration tests: a supervisor pointed at the mock binary.

#![allow(dead_code)]

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags};
use scode_proto::ScodeResult;
use scode_service::locator::ServiceId;
use scode_service::supervisor::{Launch, Supervisor, SupervisorConfig};

pub const MOCK: &str = "scode-mock-service";

pub fn mock_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_scode-mock-service"))
}

pub fn scratch(tag: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix(&format!("scode-service-{tag}-"))
        .tempdir_in(std::env::temp_dir())
        .expect("scratch dir");
    std::fs::create_dir_all(dir.path().join("services")).expect("services dir");
    std::os::unix::fs::symlink(mock_exe(), dir.path().join("services").join(MOCK))
        .or_else(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                Ok(())
            } else {
                Err(error)
            }
        })
        .expect("symlink mock");
    dir
}

pub fn config(dir: &tempfile::TempDir) -> SupervisorConfig {
    SupervisorConfig {
        services_dir: dir.path().join("services"),
        data_dir: dir.path().join("data"),
        request_timeout: Duration::from_secs(5),
        kill_grace: Duration::from_millis(250),
        hidden_shutdown: Duration::from_millis(200),
        memory_limit: None,
        ..SupervisorConfig::default()
    }
}

pub fn open_doc(path: &std::path::Path) -> OwnedFd {
    rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .expect("open doc")
}

pub fn write_doc(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> (PathBuf, OwnedFd) {
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).expect("write doc");
    let fd = open_doc(&path);
    (path, fd)
}

pub fn service_id() -> ServiceId {
    ServiceId::new(MOCK).expect("service id")
}

pub fn args(mode: &str) -> Vec<OsString> {
    vec![OsString::from(mode)]
}

pub fn with_env(mut launch: Launch, key: &str, value: &str) -> Launch {
    launch
        .env
        .push((OsString::from(key), OsString::from(value)));
    launch
}

pub fn proc_exists(pid: i32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

pub fn pgrep(pattern: &str) -> Vec<String> {
    let output = std::process::Command::new("pgrep")
        .args(["-f", pattern])
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

/// `pgrep` restricted to one process group: a service and the children it
/// spawned share the pgid the supervisor gave them (`process_group(0)` makes
/// pgid == the service's pid), so a match can only be theirs.
pub fn pgrep_in_group(pgid: i32, pattern: &str) -> Vec<String> {
    let output = std::process::Command::new("pgrep")
        .args(["-g", &pgid.to_string(), "-f", pattern])
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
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

pub fn wait_zero_threads(supervisor: &Supervisor) -> bool {
    wait_until(Duration::from_secs(3), || {
        let stats = supervisor.stats();
        stats.threads_alive == 0 && !stats.reaper_alive && stats.active == 0
    })
}

pub fn spawn(
    supervisor: &Supervisor,
    doc: OwnedFd,
    args: Vec<OsString>,
) -> ScodeResult<scode_service::supervisor::ServiceHandle> {
    supervisor.spawn(&service_id(), Launch::new_unsandboxed(doc, args))
}

pub fn param(name: &str, value: u64) -> serde_json::Value {
    serde_json::json!({ name: value })
}
