//! `scode-mock-service`: fault-injecting stand-in for a C3 service (fault suite target).
//!
//! `scode-mock-service <mode> [--slow-ms N] [--panic-op OP] [--sandbox [policy.json]]`
//! Modes: `echo`, `hang`, `lie-payload`, `flood-header`, `crash`, `ignore-eof`, `spawn-child`,
//! `slow`, `panic-on-op`, `sandbox-selftest`, `cgroup-selftest`, `shm-pixels`, `fd0`, `wedge`,
//! `big-reply`, `big-pixel-reply`, `big-error`, `big-error-hostile`.
//! A `cancel` request is logged as `cancel <gen>` (then its id).
//! Every request id is appended to `$SCODE_MOCK_LOG` (one per line) when set.
//! The `big-*` modes answer with a `blob` of `params.n` (default 70 000) bytes: in the result
//! (`big-reply`), next to inline pixels (`big-pixel-reply`), in a plain error message and
//! detail (`big-error`) or in an error made of control characters, which JSON escapes 6×
//! (`big-error-hostile`), `fd-list` (answers `/proc/self/fd` as `{ fd: target }`, read before
//! anything else is opened), `cancellable --slow-ms N` (concurrent; every request polls its
//! cancellation for N ms and answers `E_CANCELLED` when it is fired), `pgid` (concurrent;
//! `spawn` starts a `/bin/sleep` in its own process group and hands it to the host with a
//! `pgid` notice, `claim { pgid }` and `clear { pgid }` send notices for any group, `hang`
//! never answers).

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::time::{Duration, Instant};

use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::PlatformSandbox;
use scode_service::child::{self, Answer, CancelHook, Dispatch, Notices};
use scode_service::ipc::{Limits, Op, PixelHeader, PixelSource, Request};
use serde_json::Value;

const DEFAULT_BLOB: usize = 70_000;

fn blob_len(request: &Request) -> usize {
    request
        .params
        .get("n")
        .and_then(Value::as_u64)
        .map_or(DEFAULT_BLOB, |n| n as usize)
}

fn main() -> std::process::ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let mut sandbox_policy: Option<String> = None;
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--sandbox" {
            let next = iter.next();
            sandbox_policy = match next.as_ref().and_then(|value| value.to_str()) {
                Some(json) if json.starts_with('{') => Some(json.to_owned()),
                _ => None,
            };
            if let Some(next) = next.filter(|_| sandbox_policy.is_none()) {
                rest.push(next);
            }
            sandbox_policy = Some(sandbox_policy.unwrap_or_else(|| "default".to_owned()));
            continue;
        }
        rest.push(arg);
    }
    let mode = rest
        .first()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_default();
    let flag = |name: &str| -> Option<String> {
        rest.iter()
            .position(|value| value.as_os_str() == name)
            .and_then(|index| rest.get(index + 1))
            .map(|value| value.to_string_lossy().into_owned())
    };
    let slow = flag("--slow-ms").and_then(|value| value.parse::<u64>().ok());
    let panic_op = flag("--panic-op");
    let policy = sandbox_policy.map(|json| {
        if json == "default" {
            scode_service::SandboxPolicy::default()
        } else {
            serde_json::from_str(&json).unwrap_or_else(|error| panic!("policy json: {error}"))
        }
    });
    run(&mode, policy, slow, panic_op)
}

fn apply(policy: &scode_service::SandboxPolicy) -> Result<(), ScodeError> {
    #[cfg(all(feature = "sandbox", target_os = "linux"))]
    {
        scode_service::LinuxSandbox.apply(policy)
    }
    #[cfg(not(all(feature = "sandbox", target_os = "linux")))]
    {
        let _ = policy;
        Err(ScodeError::new(
            scode_proto::ErrorCode::Unsupported,
            "sandbox feature off",
        ))
    }
}

#[cfg(all(feature = "sandbox", target_os = "linux"))]
type SandboxReport = scode_service::sandbox::linux::SandboxReport;

#[cfg(not(all(feature = "sandbox", target_os = "linux")))]
type SandboxReport = ();

fn run(
    mode: &str,
    policy: Option<scode_service::SandboxPolicy>,
    slow: Option<u64>,
    panic_op: Option<String>,
) -> std::process::ExitCode {
    let probe_dir_fd = std::env::var_os("SCODE_PROBE_DIR")
        .map(std::path::PathBuf::from)
        .and_then(|dir| {
            rustix::fs::open(
                &dir,
                rustix::fs::OFlags::RDONLY
                    | rustix::fs::OFlags::DIRECTORY
                    | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )
            .ok()
        });
    if let Some(policy) = &policy
        && let Err(error) = apply(policy)
    {
        let _ = writeln!(std::io::stderr(), "scode-mock-service: sandbox: {error}");
        return std::process::ExitCode::from(2);
    }
    match mode {
        "" => {
            eprintln!("usage: scode-mock-service <mode> [--slow-ms N] [--panic-op OP] [--sandbox]");
            std::process::ExitCode::from(2)
        }
        "hang" => loop {
            std::thread::park();
        },
        "crash" => {
            let mut channel = child::stdout_channel(Limits::default()).expect("fd 1 socket");
            if let Ok(Some(received)) = channel.recv() {
                log_request(
                    received
                        .frame
                        .header
                        .get("id")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                );
                std::process::exit(7);
            }
            std::process::ExitCode::SUCCESS
        }
        "flood-header" | "lie-payload" => raw_mode(mode),
        "wedge" => wedge(),
        "fd-list" => {
            let report = serde_json::json!({ "fds": fd_table() });
            child::run(move |_request: &Request| Ok(Answer::from(report.clone())))
        }
        "cancellable" => child::run_concurrent(Mock {
            slow,
            panic_op,
            cancellable: true,
            hook: None,
        }),
        "pgid" => child::run_concurrent(Pgid {
            notices: None,
            groups: Vec::new(),
        }),
        "sandbox-selftest" => {
            let report = match &policy {
                None => serde_json::json!({"error": "no --sandbox flag"}),
                Some(policy) => sandbox_selftest(policy, probe_dir_fd.as_ref()),
            };
            child::run(move |request: &Request| {
                Ok(Answer::from(serde_json::json!({
                    "op": request.op,
                    "selftest": report,
                })))
            })
        }
        "cgroup-selftest" => {
            let report = cgroup_selftest();
            child::run(move |request: &Request| {
                Ok(Answer::from(serde_json::json!({
                    "op": request.op,
                    "cgroup": report,
                })))
            })
        }
        "big-reply" => child::run(|request: &Request| {
            Ok(Answer::from(serde_json::json!({
                "blob": "x".repeat(blob_len(request)),
            })))
        }),
        "big-pixel-reply" => child::run(|request: &Request| {
            let mut answer = Answer::inline(2, 2, vec![0u8; 16]);
            answer.result = serde_json::json!({
                "blob": "x".repeat(blob_len(request)),
                "pixels": answer.pixels,
            });
            Ok(answer)
        }),
        "big-error" => child::run(|request: &Request| {
            let n = blob_len(request);
            Err(ScodeError::new(ErrorCode::NotFound, "m".repeat(n)).with_detail("d".repeat(n)))
        }),
        "big-error-hostile" => child::run(|request: &Request| {
            let n = blob_len(request);
            Err(ScodeError::new(ErrorCode::Io, "\u{0001}".repeat(n))
                .with_detail("\u{0001}".repeat(n)))
        }),
        "fd0" => child::run(|_request: &Request| {
            let mut document = child::document()?;
            use std::io::Read;
            let mut bytes = Vec::new();
            document.read_to_end(&mut bytes)?;
            Ok(Answer::from(serde_json::json!({"bytes": bytes.len()})))
        }),
        "shm-pixels" => child::run(|request: &Request| {
            let w = request.params.get("w").and_then(Value::as_u64).unwrap_or(4) as u32;
            let h = request.params.get("h").and_then(Value::as_u64).unwrap_or(4) as u32;
            let bytes = vec![0u8; (w as usize) * (h as usize) * 4];
            child::shm_answer(1, serde_json::json!({"w": w, "h": h}), w, h, bytes)
        }),
        "ignore-eof" | "spawn-child" | "echo" | "slow" | "panic-on-op" => {
            if mode == "spawn-child" {
                let mut sleep = std::process::Command::new("/bin/sleep");
                sleep
                    .arg("60")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                let _ = sleep.spawn();
            }
            let channel = child::stdout_channel(Limits::default()).expect("fd 1 socket");
            let dispatch = Mock {
                slow,
                panic_op,
                cancellable: false,
                hook: None,
            };
            let code = child::run_on(channel, dispatch);
            if mode == "ignore-eof" {
                loop {
                    std::thread::park();
                }
            }
            code
        }
        other => {
            eprintln!("scode-mock-service: unknown mode {other}");
            std::process::ExitCode::from(2)
        }
    }
}

struct Mock {
    slow: Option<u64>,
    panic_op: Option<String>,
    cancellable: bool,
    hook: Option<CancelHook>,
}

impl Dispatch for Mock {
    fn set_cancel_hook(&mut self, hook: CancelHook) {
        self.hook = Some(hook);
    }

    fn call(&mut self, request: &Request) -> ScodeResult<Answer> {
        log_request(request.id);
        if request.op == Op::Cancel
            && let Some(path) = std::env::var_os("SCODE_MOCK_LOG")
            && let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
        {
            let _ = writeln!(
                file,
                "cancel {}",
                request
                    .params
                    .get("gen")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
            );
        }
        if let Some(ms) = self.slow {
            if self.cancellable {
                let hook = self
                    .hook
                    .as_ref()
                    .expect("run_concurrent installs the hook");
                let token = hook
                    .request_token(request.id)
                    .expect("run_concurrent registers every request");
                let started = Instant::now();
                while started.elapsed() < Duration::from_millis(ms) {
                    if token.is_cancelled() {
                        return Err(ScodeError::new(ErrorCode::Cancelled, "cancelled"));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            } else {
                std::thread::sleep(Duration::from_millis(ms));
            }
        }
        if let Some(op) = &self.panic_op
            && format!("{:?}", request.op)
                .to_lowercase()
                .contains(&op.to_lowercase())
        {
            panic!("mock panic on {op}");
        }
        let w = request.params.get("w").and_then(Value::as_u64);
        let h = request.params.get("h").and_then(Value::as_u64);
        let mut answer = Answer::from(serde_json::json!({
            "op": request.op,
            "gen": request.generation,
            "params": request.params,
        }));
        if let (Some(w), Some(h)) = (w, h) {
            let (w, h) = (w as u32, h as u32);
            let mut pixels = Vec::with_capacity(w as usize * h as usize * 4);
            for i in 0..pixels.capacity() {
                pixels.push((i % 251) as u8);
            }
            answer.pixels = Some(PixelSource::Inline(PixelHeader { w, h }));
            answer.payload = pixels;
        }
        Ok(answer)
    }
}

/// Writes half a prefix, then leaves a `/bin/sleep` in its own process group holding fd 1 so
/// the host reader stays blocked mid-frame after this process has exited.
fn wedge() -> std::process::ExitCode {
    let channel = child::stdout_channel(Limits::default()).expect("fd 1 socket");
    let _ = channel.stream().write_all(&1u32.to_le_bytes());
    let _ = channel.stream().flush();
    let mut sleep = std::process::Command::new("/bin/sleep");
    sleep
        .arg("60")
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(std::process::Stdio::null());
    let child = sleep.spawn().expect("spawn sleep");
    if let Some(path) = std::env::var_os("SCODE_MOCK_LOG")
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        let _ = writeln!(file, "grandchild {}", child.id());
    }
    std::mem::forget(child);
    std::process::ExitCode::SUCCESS
}

/// Argument of the `pgid` mode's fixture sleeper: unique on the box, so a test can count it.
const SLEEP: &str = "600.4171";

/// `pgid` mode: hands process groups to the host, its own (`spawn`) or any (`claim`), and
/// retires them (`clear`); `hang` never answers so a host deadline fires.
struct Pgid {
    notices: Option<Notices>,
    groups: Vec<std::process::Child>,
}

impl Dispatch for Pgid {
    fn set_notices(&mut self, notices: Notices) {
        self.notices = Some(notices);
    }

    fn call(&mut self, request: &Request) -> ScodeResult<Answer> {
        let notices = self
            .notices
            .as_ref()
            .ok_or_else(|| ScodeError::internal("no notices: run under run_concurrent"))?;
        let named = || {
            request
                .params
                .get("pgid")
                .and_then(Value::as_u64)
                .and_then(|pgid| u32::try_from(pgid).ok())
                .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "pgid must be a u32"))
        };
        match &request.op {
            Op::Custom(name) if name == "spawn" => {
                let sleep = std::process::Command::new("/bin/sleep")
                    .arg(SLEEP)
                    .process_group(0)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(ScodeError::from)?;
                let pgid = sleep.id();
                self.groups.push(sleep);
                notices.pgid(pgid);
                Ok(Answer::from(serde_json::json!({ "pgid": pgid })))
            }
            Op::Custom(name) if name == "claim" => {
                let pgid = named()?;
                notices.pgid(pgid);
                Ok(Answer::from(serde_json::json!({ "pgid": pgid })))
            }
            Op::Custom(name) if name == "clear" => {
                let pgid = named()?;
                notices.pgid_clear(pgid);
                Ok(Answer::from(serde_json::json!({ "pgid": pgid })))
            }
            Op::Custom(name) if name == "hang" => loop {
                std::thread::park();
            },
            other => Ok(Answer::from(serde_json::json!({ "op": other }))),
        }
    }
}

/// `/proc/self/fd` as `{ fd: target }`; the listing's own directory handle (a target under
/// `/proc/`) is left out.
#[cfg(target_os = "linux")]
fn fd_table() -> Value {
    let mut fds = serde_json::Map::new();
    if let Ok(entries) = std::fs::read_dir("/proc/self/fd") {
        for entry in entries.flatten() {
            let Ok(target) = std::fs::read_link(entry.path()) else {
                continue;
            };
            let target = target.to_string_lossy().into_owned();
            if target.starts_with("/proc/") {
                continue;
            }
            fds.insert(
                entry.file_name().to_string_lossy().into_owned(),
                Value::String(target),
            );
        }
    }
    Value::Object(fds)
}

#[cfg(not(target_os = "linux"))]
fn fd_table() -> Value {
    Value::Null
}

fn log_request(id: u64) {
    if let Some(path) = std::env::var_os("SCODE_MOCK_LOG")
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        let _ = writeln!(file, "{id}");
    }
}

fn raw_mode(mode: &str) -> std::process::ExitCode {
    let mut channel = child::stdout_channel(Limits::default()).expect("fd 1 socket");
    let mut first = true;
    while let Ok(Some(received)) = channel.recv() {
        let id = received
            .frame
            .header
            .get("id")
            .cloned()
            .unwrap_or(Value::from(1));
        let mut bytes = Vec::new();
        match (mode, first) {
            ("flood-header", _) => {
                let value = std::env::var("SCODE_MOCK_FLOOD")
                    .ok()
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(u32::MAX);
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            _ => {
                let header = serde_json::to_string(&serde_json::json!({
                    "id": id, "gen": 0, "ok": true, "result": {},
                    "pixels": {"inline": {"w": 4, "h": 4}}
                }))
                .unwrap();
                bytes.extend_from_slice(&(header.len() as u32).to_le_bytes());
                bytes.extend_from_slice(&15u32.to_le_bytes());
                bytes.extend_from_slice(header.as_bytes());
                bytes.extend_from_slice(&[0u8; 15]);
            }
        }
        if mode == "flood-header" {
            bytes.extend_from_slice(&0u32.to_le_bytes());
        }
        first = false;
        let _ = channel.stream().write_all(&bytes);
        let _ = channel.stream().flush();
    }
    std::process::ExitCode::SUCCESS
}

fn describe<T: std::fmt::Debug>(result: Result<T, impl std::fmt::Debug>) -> Value {
    match result {
        Ok(value) => serde_json::json!({"ok": format!("{value:?}")}),
        Err(error) => serde_json::json!({"err": format!("{error:?}")}),
    }
}

#[cfg(all(feature = "sandbox", target_os = "linux"))]
fn sandbox_selftest(
    policy: &scode_service::SandboxPolicy,
    probe_dir_fd: Option<&std::os::fd::OwnedFd>,
) -> Value {
    use std::net::{TcpStream, UdpSocket};
    let hostname = std::fs::read_to_string("/etc/hostname").map(|text| text.trim().to_owned());
    let udp = UdpSocket::bind("127.0.0.1:0").map(|socket| {
        socket
            .local_addr()
            .map(|address| address.port())
            .unwrap_or(0)
    });
    let tcp = TcpStream::connect(("127.0.0.1", 9)).map(|_| ());
    let exec = std::process::Command::new("/bin/true")
        .status()
        .map(|status| status.success());
    let thread_ran = std::thread::spawn(|| 21u8.saturating_mul(2))
        .join()
        .is_ok_and(|value| value == 42);
    let document = child::document().and_then(|file| {
        use std::io::Read;
        let mut bytes = Vec::new();
        let mut file = file;
        file.read_to_end(&mut bytes)
            .map(|_| bytes.len())
            .map_err(ScodeError::from)
    });
    let memfd = child::sealed_memfd("selftest", &[1, 2, 3]).map(|fd| {
        use std::os::fd::AsFd;
        rustix::fs::fstat(fd.as_fd())
            .map(|stat| stat.st_size)
            .unwrap_or(-1)
    });
    let document_fd = child::document().ok();
    let report: Result<SandboxReport, ScodeError> =
        scode_service::LinuxSandbox.apply_reported(policy);
    serde_json::json!({
        "applied": report.is_ok(),
        "report": report.as_ref().ok(),
        "error": report.as_ref().err().map(ToString::to_string),
        "write_probes": write_probes(probe_dir_fd),
        "read_etc_hostname": describe(hostname),
        "udp_bind": describe(udp),
        "tcp_connect": describe(tcp),
        "exec_true": describe(exec),
        "thread_ran": thread_ran,
        "fd0_bytes": describe(document),
        "memfd_size": describe(memfd),
        "process_probes": process_probes(),
        "fd0_probes": fd0_probes(document_fd.as_ref()),
    })
}

/// `setpgid`, a signal to the service itself and `prlimit64` on the service itself after the
/// sandbox was applied: the group change must be denied, the two self-directed calls keep working.
#[cfg(all(feature = "sandbox", target_os = "linux"))]
fn process_probes() -> Value {
    use rustix::process::test_kill_process;
    let self_pid = rustix::process::getpid();
    let nofile = rustix::process::getrlimit(rustix::process::Resource::Nofile);
    serde_json::json!({
        "setpgid": describe(rustix::process::setpgid(None, None)),
        "kill_self": describe(test_kill_process(self_pid)),
        "prlimit_self": describe(rustix::process::prlimit(None, rustix::process::Resource::Nofile, nofile)),
    })
}

#[cfg(not(all(feature = "sandbox", target_os = "linux")))]
fn process_probes() -> Value {
    serde_json::json!({ "error": "sandbox feature off" })
}

/// Metadata changes to the document on fd 0 after the sandbox was applied: `fchmod` back to
/// the mode it already has and `futimensat` with both timestamps omitted change nothing when
/// they succeed, so a denial is the only observable outcome.
#[cfg(all(feature = "sandbox", target_os = "linux"))]
fn fd0_probes(document: Option<&std::fs::File>) -> Value {
    use rustix::fs::{AtFlags, Mode, Timestamps, UTIME_OMIT};
    use std::os::fd::AsFd;
    let Some(document) = document else {
        return serde_json::json!({ "error": "no fd 0" });
    };
    let mode = rustix::fs::fstat(document.as_fd())
        .map(|stat| Mode::from_raw_mode(stat.st_mode))
        .unwrap_or(Mode::empty());
    let omitted = Timestamps {
        last_access: rustix::fs::Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_OMIT,
        },
        last_modification: rustix::fs::Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_OMIT,
        },
    };
    serde_json::json!({
        "fchmod": describe(rustix::fs::fchmod(document.as_fd(), mode)),
        "fchown": describe(rustix::fs::fchown(document.as_fd(), None, None)),
        "futimensat": describe(rustix::fs::utimensat(document.as_fd(), "", &omitted, AtFlags::EMPTY_PATH)),
    })
}

#[cfg(not(all(feature = "sandbox", target_os = "linux")))]
fn fd0_probes(_document: Option<&std::fs::File>) -> Value {
    serde_json::json!({ "error": "sandbox feature off" })
}

/// Create, truncate, unlink, rename, mkdir, symlink, chmod, chown and utimensat attempts
/// inside `SCODE_PROBE_DIR`, i.e. after the sandbox was applied (every one must be denied;
/// none may change the directory). `dir_fd` was opened before the sandbox went up, as a
/// service could have opened a directory it was handed.
#[cfg(all(feature = "sandbox", target_os = "linux"))]
fn write_probes(dir_fd: Option<&std::os::fd::OwnedFd>) -> Value {
    use std::os::unix::fs::symlink;
    let Some(dir) = std::env::var_os("SCODE_PROBE_DIR").map(std::path::PathBuf::from) else {
        return serde_json::json!({ "error": "no SCODE_PROBE_DIR" });
    };
    let file = dir.join("victim.txt");
    let other = dir.join("other.txt");
    let metadata = match dir_fd {
        Some(fd) => {
            use rustix::fs::{AtFlags, Timestamps, UTIME_OMIT};
            let uid = rustix::process::getuid();
            let gid = rustix::process::getgid();
            let omitted = Timestamps {
                last_access: rustix::fs::Timespec {
                    tv_sec: 0,
                    tv_nsec: UTIME_OMIT,
                },
                last_modification: rustix::fs::Timespec {
                    tv_sec: 0,
                    tv_nsec: UTIME_OMIT,
                },
            };
            serde_json::json!({
                "chownat": describe(rustix::fs::chownat(fd, "victim.txt", Some(uid), Some(gid), AtFlags::empty())),
                "utimensat": describe(rustix::fs::utimensat(fd, "victim.txt", &omitted, AtFlags::empty())),
            })
        }
        None => serde_json::json!("no dir fd"),
    };
    serde_json::json!({
        "create": describe(std::fs::OpenOptions::new().write(true).create_new(true).open(dir.join("created.txt")).map(|_| ())),
        "truncate": describe(std::fs::OpenOptions::new().write(true).truncate(true).open(&file).map(|_| ())),
        "unlink": describe(std::fs::remove_file(&file).map(|_| ())),
        "rename": describe(std::fs::rename(&file, &other).map(|_| ())),
        "mkdir": describe(std::fs::create_dir(dir.join("made-dir")).map(|_| ())),
        "symlink": describe(symlink("/etc/hostname", dir.join("made-link")).map(|_| ())),
        "chmod": describe(std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600)).map(|_| ())),
        "metadata": metadata,
    })
}

#[cfg(not(all(feature = "sandbox", target_os = "linux")))]
fn sandbox_selftest(
    _policy: &scode_service::SandboxPolicy,
    _probe_dir_fd: Option<&std::os::fd::OwnedFd>,
) -> Value {
    serde_json::json!({"error": "sandbox feature off"})
}

/// The service's own cgroup and its `memory.max`: the proof that a `MemoryMax` scope is in
/// force when the supervisor was configured with a memory limit.
fn cgroup_selftest() -> Value {
    let own = std::fs::read_to_string("/proc/self/cgroup")
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("0::").map(str::to_owned))
        })
        .map(|relative| relative.trim_start_matches('/').to_owned());
    let max = own.as_deref().and_then(|relative| {
        std::fs::read_to_string(
            std::path::Path::new("/sys/fs/cgroup")
                .join(relative)
                .join("memory.max"),
        )
        .ok()
        .map(|text| text.trim().to_owned())
    });
    serde_json::json!({
        "cgroup": own,
        "memory.max": max,
    })
}
