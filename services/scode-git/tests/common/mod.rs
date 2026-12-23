//! Shared helpers for the `scode-git` integration tests: temp repositories made with the
//! `git` CLI and a supervisor pointed at the real binary (document fd 0 = the repository
//! root directory; the path travels in `open { root }`).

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
use tempfile::TempDir;

pub const ID: &str = "scode-git";

/// A scratch directory under `$TMPDIR`.
pub fn scratch(tag: &str) -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix(&format!("scode-git-{tag}-"))
        .tempdir_in(std::env::temp_dir())
        .expect("scratch dir");
    std::fs::create_dir_all(dir.path().join("services")).expect("services dir");
    std::os::unix::fs::symlink(exe(), dir.path().join("services").join(ID)).expect("symlink");
    std::fs::create_dir_all(dir.path().join("home")).expect("home dir");
    dir
}

/// The supervisor configuration: no sandbox flag (the service execs `git`), 30 s deadline so
/// a 25 s `watch` fits.
pub fn config(dir: &TempDir) -> SupervisorConfig {
    SupervisorConfig {
        services_dir: dir.path().join("services"),
        data_dir: dir.path().join("data"),
        request_timeout: Duration::from_secs(30),
        kill_grace: Duration::from_millis(250),
        hidden_shutdown: Duration::from_millis(200),
        memory_limit: None,
        ..SupervisorConfig::default()
    }
}

pub fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_scode-git"))
}

/// The environment every `git` runs with here: no global config, fixed identity, no prompts.
pub fn git_env(home: &Path) -> Vec<(OsString, OsString)> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    vec![
        ("PATH".into(), path),
        ("HOME".into(), home.as_os_str().to_owned()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GIT_AUTHOR_NAME".into(), "Ada".into()),
        ("GIT_AUTHOR_EMAIL".into(), "ada@example.org".into()),
        ("GIT_COMMITTER_NAME".into(), "Ada".into()),
        ("GIT_COMMITTER_EMAIL".into(), "ada@example.org".into()),
        ("GIT_AUTHOR_DATE".into(), "2026-12-20T10:00:00+00:00".into()),
        (
            "GIT_COMMITTER_DATE".into(),
            "2026-12-20T10:00:00+00:00".into(),
        ),
        ("LC_ALL".into(), "C".into()),
    ]
}

/// Runs the `git` CLI in `dir` with the test environment.
pub fn git(dir: impl AsRef<Path>, args: &[&str]) -> std::process::Output {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .envs(git_env(&std::env::temp_dir()))
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

/// `git init -b main` + user config in `dir`.
pub fn init(dir: impl AsRef<Path>, bare: bool) {
    let dir = dir.as_ref();
    let mut args = vec!["init", "-q", "-b", "main"];
    if bare {
        args.push("--bare");
    }
    git(dir, &args);
    if !bare {
        git(dir, &["config", "user.name", "Ada"]);
        git(dir, &["config", "user.email", "ada@example.org"]);
    }
}

/// Commits every file under `dir` as `message`.
pub fn commit_all(dir: impl AsRef<Path>, message: &str) {
    let dir = dir.as_ref();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", message]);
}

/// A scratch dir holding a repository at `repo/` with one commit of `readme.md`; `services/`
/// and `home/` sit beside it so a `git reset --hard` or `clean` never touches them.
pub fn repo(tag: &str) -> TempDir {
    let dir = scratch(tag);
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    init(&root, false);
    std::fs::write(root.join("readme.md"), "# hi\n").unwrap();
    commit_all(&root, "first");
    dir
}

pub fn open_dir(path: &Path) -> OwnedFd {
    rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .expect("open root dir")
}

/// Spawns the real binary for `root` with the given extra environment.
pub fn spawn_with(
    supervisor: &Supervisor,
    root: impl AsRef<Path>,
    home: &Path,
    env: Vec<(OsString, OsString)>,
) -> ScodeResult<scode_service::supervisor::ServiceHandle> {
    let mut launch = Launch::new(open_dir(root.as_ref()), Vec::<OsString>::new());
    launch.env = env;
    launch.sandbox = false;
    let _ = home;
    supervisor.spawn(&service_id(), launch)
}

/// Spawns the real binary for `root` with the test environment.
pub fn spawn(
    supervisor: &Supervisor,
    root: impl AsRef<Path>,
    home: &Path,
) -> ScodeResult<scode_service::supervisor::ServiceHandle> {
    spawn_with(supervisor, root, home, git_env(home))
}

pub fn service_id() -> ServiceId {
    ServiceId::new(ID).expect("service id")
}

pub fn custom(name: &str) -> Op {
    Op::Custom(name.into())
}

pub fn req(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    op: Op,
    params: serde_json::Value,
) -> ScodeResult<scode_service::ipc::Delivered> {
    supervisor.request(handle, op, params, Duration::from_secs(30))
}

/// Opens `root` and returns the `open` result.
pub fn open(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    root: impl AsRef<Path>,
) -> serde_json::Value {
    ok(&req(
        supervisor,
        handle,
        Op::Open,
        serde_json::json!({ "root": root.as_ref().to_string_lossy(), "trusted": true }),
    )
    .expect("open request"))
}

pub fn ok(delivered: &scode_service::ipc::Delivered) -> serde_json::Value {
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

pub fn expect_code(result: ScodeResult<scode_service::ipc::Delivered>) -> ErrorCode {
    match result {
        Ok(delivered) => match &delivered.reply {
            scode_service::ipc::Reply::Ok(frame) => panic!("unexpected ok {:?}", frame.result),
            scode_service::ipc::Reply::Err(frame) => frame.error.code,
        },
        Err(error) => error.code,
    }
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

/// `pgrep -f <pattern>` output lines (pids), empty when none.
pub fn pgrep(pattern: &str) -> Vec<String> {
    let out = Command::new("pgrep")
        .args(["-f", pattern])
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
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

/// Child processes of `pid` (`/proc/<pid>/task/<tid>/children`).
pub fn children_of(pid: i32) -> Vec<i32> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(format!("/proc/{pid}/task"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let text = std::fs::read_to_string(entry.path().join("children")).unwrap_or_default();
        out.extend(
            text.split_whitespace()
                .filter_map(|p| p.parse::<i32>().ok()),
        );
    }
    out
}
