//! Per-service memory limit through a systemd user scope (Linux, best effort).
//!
//! `why:` `RLIMIT_AS` is forbidden (it breaks `mmap` for PDFs > 4 MiB, §6.3) and a cgroup v2
//! `memory.max` cannot be added to a cgroup that already holds processes — the kernel answers
//! `EBUSY` for `cgroup.subtree_control`, measured on this box — so the limit must exist
//! before the service is moved into its cgroup. `systemd-run --user --scope -p MemoryMax=N --
//! <service>` creates a scope unit whose cgroup already has the memory controller and runs the
//! service inside it, as a child of this process with fds 0/1/2 and the process group intact
//! (verified: exit code propagates, fd 1 passes through, `memory.max` reads back the limit).
//!
//! The user manager is probed once at [`crate::supervisor::Supervisor::new`]. When it is not
//! reachable the supervisor runs `memtag`-only and says so in
//! [`crate::supervisor::SupervisorStats::memory_limit`]; a configured limit never refuses a
//! spawn.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use scode_proto::{ErrorCode, ScodeError, ScodeResult};

/// The wrapper binary, looked up on `PATH`.
pub const SYSTEMD_RUN: &str = "systemd-run";
/// What `systemd-run --user` needs to find the user manager's bus; the only variables the
/// supervisor forwards from its own environment when a scope is in use (the service
/// environment is cleared otherwise).
pub const BUS_ENV: [&str; 2] = ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"];
/// Bound on the one-time probe.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Wraps a service command in a systemd user scope carrying `MemoryMax`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryScope {
    program: PathBuf,
    limit_bytes: u64,
}

impl MemoryScope {
    /// Probes a `systemd-run` binary by running `/bin/true` in a throwaway user scope within
    /// `timeout`; `Err` carries the reason the limit cannot be applied on this box.
    pub fn probe(program: impl AsRef<Path>, timeout: Duration) -> Result<(), String> {
        let program = program.as_ref();
        let mut child = Command::new(program)
            .args([
                "--user",
                "--scope",
                "--quiet",
                "--collect",
                "--",
                "/bin/true",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("{}: {error}", program.display()))?;
        let limit = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return if status.success() {
                        Ok(())
                    } else {
                        Err(format!("{}: {status}", program.display()))
                    };
                }
                Ok(None) if Instant::now() < limit => std::thread::sleep(Duration::from_millis(10)),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "{}: no answer from the user manager within {timeout:?}",
                        program.display()
                    ));
                }
                Err(error) => return Err(format!("{}: {error}", program.display())),
            }
        }
    }

    /// [`Self::probe`] on `systemd-run` from `PATH`, for `limit_bytes`.
    pub fn available(limit_bytes: u64, timeout: Duration) -> Result<Self, String> {
        Self::probe(SYSTEMD_RUN, timeout)?;
        Ok(Self {
            program: PathBuf::from(SYSTEMD_RUN),
            limit_bytes,
        })
    }

    /// Memory limit of the scopes this builds, in bytes.
    #[must_use]
    pub const fn limit_bytes(&self) -> u64 {
        self.limit_bytes
    }

    /// One-line description for [`crate::supervisor::MemoryLimitStatus::Applied`].
    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "{} --user --scope MemoryMax={}",
            self.program.display(),
            self.limit_bytes
        )
    }

    /// The wrapper program to run instead of the service binary.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Values of [`BUS_ENV`] present in the current environment, for the command that runs
    /// the wrapper.
    #[must_use]
    pub fn bus_env() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        BUS_ENV
            .iter()
            .filter_map(|name| {
                std::env::var_os(name).map(|value| (std::ffi::OsString::from(*name), value))
            })
            .collect()
    }

    /// The arguments that precede the service argv; `unit` names the scope unit and must be
    /// unique (`[A-Za-z0-9._-]+`). The service's own argv follows as `-- <service argv>`.
    pub fn prefix(&self, unit: &str) -> ScodeResult<Vec<std::ffi::OsString>> {
        if unit.is_empty()
            || unit.len() > 200
            || !unit
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!("scope unit name {unit:?}"),
            ));
        }
        Ok([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--unit",
            unit,
            "-p",
        ]
        .iter()
        .map(|arg| std::ffi::OsString::from(*arg))
        .chain([
            std::ffi::OsString::from(format!("MemoryMax={}", self.limit_bytes)),
            std::ffi::OsString::from("--"),
        ])
        .collect())
    }
}
