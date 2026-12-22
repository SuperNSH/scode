//! `PlatformSandbox` trait and `SandboxPolicy`.
//!
//! A service applies the policy to itself before reading byte 0 of its document. The
//! platform implementation must fail closed ([`scode_proto::ErrorCode::Permission`]).

use std::path::PathBuf;

use scode_proto::ScodeResult;
use serde::{Deserialize, Serialize};

/// Default font directories readable under the sandbox (system + per-user).
pub const DEFAULT_FONT_DIRS: [&str; 4] = [
    "/usr/share/fonts",
    "/usr/local/share/fonts",
    "~/.fonts",
    "~/.local/share/fonts",
];

/// What a sandboxed service may still touch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPolicy {
    /// Read-only directories (font dirs for PDF rendering). Everything else is denied.
    pub font_dirs: Vec<PathBuf>,
    /// Allow `memfd_create` (sealed pixel slots). Never denied in practice; kept explicit.
    pub allow_memfd: bool,
    /// Deny `socket`/`connect`/`accept`/`bind`/`listen`.
    pub deny_network: bool,
    /// Deny `execve`/`execveat`.
    pub deny_exec: bool,
    /// Deny `fork`/`vfork`/`clone` without `CLONE_THREAD` (threads keep working).
    pub deny_fork: bool,
}

impl Default for SandboxPolicy {
    fn default() -> Self {
        Self {
            font_dirs: default_font_dirs(),
            allow_memfd: true,
            deny_network: true,
            deny_exec: true,
            deny_fork: true,
        }
    }
}

impl SandboxPolicy {
    /// Policy with the given font dirs and every denial on.
    #[must_use]
    pub fn with_font_dirs(font_dirs: Vec<PathBuf>) -> Self {
        Self {
            font_dirs,
            ..Self::default()
        }
    }

    /// Expands `~` entries against `$HOME` (no-op when `$HOME` is unset).
    #[must_use]
    pub fn expanded_font_dirs(&self) -> Vec<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        self.font_dirs
            .iter()
            .map(|dir| match (home.as_ref(), dir.starts_with("~")) {
                (Some(home), true) => home.join(dir.strip_prefix("~").unwrap_or(dir)),
                _ => dir.clone(),
            })
            .collect()
    }
}

/// Default font dirs as paths.
#[must_use]
pub fn default_font_dirs() -> Vec<PathBuf> {
    DEFAULT_FONT_DIRS.iter().map(PathBuf::from).collect()
}

/// Platform self-sandbox applied inside the service process.
pub trait PlatformSandbox: Send + Sync {
    /// Applies `policy` to the calling process irreversibly. Fails closed.
    fn apply(&self, policy: &SandboxPolicy) -> ScodeResult<()>;
}

/// Sandbox that applies nothing (tests, non-Linux placeholders).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoSandbox;

impl PlatformSandbox for NoSandbox {
    fn apply(&self, _policy: &SandboxPolicy) -> ScodeResult<()> {
        Ok(())
    }
}

#[cfg(all(target_os = "linux", feature = "sandbox"))]
pub mod linux;
