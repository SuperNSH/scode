//! `PlatformSandbox` trait and `SandboxPolicy`.
//!
//! A service applies the policy to itself before reading byte 0 of its document. The
//! platform implementation must fail closed ([`scode_proto::ErrorCode::Permission`]).

use std::path::PathBuf;

use scode_proto::ScodeResult;
use serde::{Deserialize, Serialize};

/// Font directories a font-rendering service (PDF, image) may be granted by its host with
/// [`default_font_dirs`]. Not part of [`SandboxPolicy::default`]: a `~` entry cannot be
/// expanded without `$HOME` (services get no environment), and a parser that renders no text
/// should not read the user's fonts at all.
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
            font_dirs: Vec::new(),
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

    /// Expands `~` entries against `$HOME`; without `$HOME` they are dropped, never left as
    /// relative paths (Landlock would resolve those against the service's working directory).
    #[must_use]
    pub fn expanded_font_dirs(&self) -> Vec<PathBuf> {
        expand_font_dirs(&self.font_dirs, std::env::var_os("HOME").as_deref())
    }
}

/// Default font dirs as paths, for a host to grant explicitly.
#[must_use]
pub fn default_font_dirs() -> Vec<PathBuf> {
    DEFAULT_FONT_DIRS.iter().map(PathBuf::from).collect()
}

fn expand_font_dirs(dirs: &[PathBuf], home: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    dirs.iter()
        .filter_map(|dir| match (home, dir.starts_with("~")) {
            (Some(home), true) => {
                let home = PathBuf::from(home);
                Some(home.join(dir.strip_prefix("~").unwrap_or(dir)))
            }
            (None, true) => None,
            _ => Some(dir.clone()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_entries_expand_with_home_and_are_dropped_without() {
        let dirs = default_font_dirs();
        let home = std::ffi::OsStr::new("/home/scode");
        assert_eq!(
            expand_font_dirs(&dirs, Some(home)),
            [
                PathBuf::from("/usr/share/fonts"),
                PathBuf::from("/usr/local/share/fonts"),
                PathBuf::from("/home/scode/.fonts"),
                PathBuf::from("/home/scode/.local/share/fonts"),
            ]
        );
        assert_eq!(
            expand_font_dirs(&dirs, None),
            [
                PathBuf::from("/usr/share/fonts"),
                PathBuf::from("/usr/local/share/fonts")
            ]
        );
        assert!(SandboxPolicy::default().font_dirs.is_empty());
    }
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
