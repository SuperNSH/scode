//! Best-effort cgroup v2 `memory.max` helper (Linux).
//!
//! `why:` `RLIMIT_AS` is forbidden (it breaks `mmap` for PDFs > 4 MiB, §6.3), so the only
//! kernel-side memory-bomb limit is a cgroup. Every step may fail on a box where the user
//! owns no delegate (`cgroup.subtree_control` not writable, systemd `Delegate=no`); any
//! failure is `E_UNSUPPORTED` with the exact syscall outcome in `detail`, and the supervisor
//! then runs `memtag`-only and records that in [`crate::supervisor::SupervisorStats`].

use std::path::{Path, PathBuf};

use scode_proto::{ErrorCode, ScodeError, ScodeResult};

/// Root of the unified hierarchy.
pub const CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// A child cgroup with `memory.max` set.
#[derive(Debug)]
pub struct CgroupV2 {
    dir: PathBuf,
    limit: u64,
}

fn unsupported(step: &str, error: std::io::Error) -> ScodeError {
    ScodeError::new(
        ErrorCode::Unsupported,
        format!("cgroup v2 memory.max unavailable: {step}: {error}"),
    )
    .with_detail(format!(
        "{step}: {error} (raw os error {})",
        error.raw_os_error().unwrap_or(0)
    ))
}

impl CgroupV2 {
    /// Creates `scode-<name>-<pid>` under the calling process's cgroup and sets `memory.max`.
    pub fn try_new(name: &str, limit_bytes: u64) -> ScodeResult<Self> {
        let clean: String = name
            .chars()
            .filter(|character| character.is_ascii_alphanumeric() || *character == '-')
            .take(32)
            .collect();
        let line = std::fs::read_to_string("/proc/self/cgroup")
            .map_err(|error| unsupported("read /proc/self/cgroup", error))?;
        let relative = line
            .lines()
            .find_map(|line| line.strip_prefix("0::"))
            .ok_or_else(|| {
                ScodeError::new(
                    ErrorCode::Unsupported,
                    "cgroup v2 memory.max unavailable: no unified hierarchy entry",
                )
            })?;
        let parent = Path::new(CGROUP_ROOT).join(relative.trim_start_matches('/'));
        std::fs::write(parent.join("cgroup.subtree_control"), b"+memory")
            .map_err(|error| unsupported("write +memory to cgroup.subtree_control", error))?;
        let dir = parent.join(format!("scode-{clean}-{}", std::process::id()));
        std::fs::create_dir(&dir).map_err(|error| unsupported("mkdir child cgroup", error))?;
        std::fs::write(dir.join("cgroup.subtree_control"), b"+memory")
            .map_err(|error| unsupported("write +memory to child cgroup.subtree_control", error))?;
        std::fs::write(dir.join("memory.max"), limit_bytes.to_string())
            .map_err(|error| unsupported("write memory.max", error))?;
        Ok(Self {
            dir,
            limit: limit_bytes,
        })
    }

    /// Directory of the cgroup.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Configured `memory.max` in bytes.
    #[must_use]
    pub const fn limit(&self) -> u64 {
        self.limit
    }

    /// Moves `pid` into the cgroup.
    pub fn apply(&self, pid: u32) -> ScodeResult<()> {
        std::fs::write(self.dir.join("cgroup.procs"), pid.to_string())
            .map_err(|error| unsupported("write cgroup.procs", error))
    }

    /// Removes the cgroup (processes inside are moved up by the kernel when it empties).
    pub fn remove(&self) {
        let _ = std::fs::remove_dir(&self.dir);
    }
}
