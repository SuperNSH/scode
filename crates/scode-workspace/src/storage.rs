//! Storage layout (030 §9): everything under one data root —
//! `$XDG_DATA_HOME/scode`, else `$HOME/.local/share/scode` —
//! overridable via [`StoragePaths::with_root`] for tests.

use crate::fs::hash_bytes;
use std::path::{Path, PathBuf};

/// Paths under the scode data root (030 §9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoragePaths {
    root: PathBuf,
}

impl StoragePaths {
    /// Paths rooted at `root` (tests, portable installs).
    #[must_use]
    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Paths at the platform default root.
    #[must_use]
    pub fn from_env() -> Self {
        Self::with_root(Self::default_root())
    }

    /// Default root: `$XDG_DATA_HOME/scode`, else
    /// `$HOME/.local/share/scode`, else `.local/share/scode`
    /// relative to the current directory when `HOME` is unset.
    #[must_use]
    pub fn default_root() -> PathBuf {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
            && !xdg.is_empty()
        {
            return PathBuf::from(xdg).join("scode");
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home).join(".local/share/scode");
        }
        PathBuf::from(".local/share/scode")
    }

    /// The data root itself.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<root>/state.json` (window/session default file).
    #[must_use]
    pub fn state_file(&self) -> PathBuf {
        self.root.join("state.json")
    }

    /// `<root>/sessions/` directory.
    #[must_use]
    pub fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }

    /// `<root>/sessions/<workspace-hash>.json`.
    #[must_use]
    pub fn session_file(&self, workspace: &Path) -> PathBuf {
        self.sessions_dir()
            .join(format!("{}.json", workspace_hash(workspace)))
    }

    /// `<root>/workspaces/` directory.
    #[must_use]
    pub fn workspaces_dir(&self) -> PathBuf {
        self.root.join("workspaces")
    }

    /// `<root>/backups/` directory (rolling per-doc backups).
    #[must_use]
    pub fn backups_dir(&self) -> PathBuf {
        self.root.join("backups")
    }

    /// `<root>/trash/` directory (v1 headless trash).
    #[must_use]
    pub fn trash_dir(&self) -> PathBuf {
        self.root.join("trash")
    }

    /// `<root>/trust.json` (workspace trust decisions).
    #[must_use]
    pub fn trust_file(&self) -> PathBuf {
        self.root.join("trust.json")
    }

    /// `<root>/logs/` directory.
    #[must_use]
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// `<config>` root: the data root also stores user settings and
    /// user LSP recipes in v1 (W68 OD-2 resolution).
    #[must_use]
    pub fn config_dir(&self) -> PathBuf {
        self.root.clone()
    }

    /// `<config>/lsp/` directory for user recipe JSON files.
    #[must_use]
    pub fn lsp_dir(&self) -> PathBuf {
        self.root.join("lsp")
    }
}

impl Default for StoragePaths {
    fn default() -> Self {
        Self::from_env()
    }
}

/// Stable 16-hex-digit hash of a workspace path string, used for
/// per-workspace file names (`sessions/<hash>.json`, 030 §9).
/// Callers pass canonical paths (see `trust::canonical_ish`); the
/// hash itself is over the lossy UTF-8 spelling.
#[must_use]
pub fn workspace_hash(path: &Path) -> String {
    format!("{:016x}", hash_bytes(path.to_string_lossy().as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_and_hash() {
        let paths = StoragePaths::with_root("/tmp/x/scode-data");
        assert_eq!(
            paths.state_file(),
            Path::new("/tmp/x/scode-data/state.json")
        );
        assert_eq!(
            paths.session_file(Path::new("/home/u/proj")),
            paths.sessions_dir().join(format!(
                "{}.json",
                workspace_hash(Path::new("/home/u/proj"))
            ))
        );
        assert_eq!(
            workspace_hash(Path::new("/a/b")),
            workspace_hash(Path::new("/a/b"))
        );
        assert_ne!(
            workspace_hash(Path::new("/a/b")),
            workspace_hash(Path::new("/a/c"))
        );
        assert_eq!(workspace_hash(Path::new("/a/b")).len(), 16);
    }
}
