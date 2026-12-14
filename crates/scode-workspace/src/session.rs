//! Session state (090 §10, ADR-0008, 030 §9/§14): per-window state
//! (geometry, theme, tabs, recents, search history) and
//! per-workspace state, JSON on disk with `schema_version`,
//! atomic writes, migration from the previous version, and
//! corrupt-file recovery (rename to `.bak`, start clean, notice).
//! Caps from ADR-0008 are enforced on save: 20 recents, 100 session
//! files ([`SessionStore::prune`]), 50 search-history entries.

use crate::fs::{FileSystem, WriteOptions, WriteReport};
use crate::storage::StoragePaths;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Current session schema version.
pub const SCHEMA_VERSION: u32 = 2;
/// ADR-0008 cap: recent files kept.
pub const MAX_RECENTS: usize = 20;
/// ADR-0008 cap: search history entries kept.
pub const MAX_SEARCH_HISTORY: usize = 50;
/// ADR-0008 cap: session files kept per store.
pub const MAX_SESSION_FILES: usize = 100;
/// Read cap for session files (generous; sessions are small).
const MAX_SESSION_BYTES: usize = 16 * 1024 * 1024;

/// Window geometry (per-window persisted state, 090 §10).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowGeometry {
    /// Window width in pixels (0 = platform default).
    #[serde(default)]
    pub width: u32,
    /// Window height in pixels (0 = platform default).
    #[serde(default)]
    pub height: u32,
    /// Window x origin (0 = platform default).
    #[serde(default)]
    pub x: i32,
    /// Window y origin (0 = platform default).
    #[serde(default)]
    pub y: i32,
}

/// One open tab (090 §10).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabState {
    /// File path.
    pub path: PathBuf,
    /// Cursor line (0-based).
    #[serde(default)]
    pub cursor_line: u32,
    /// Cursor byte column within the line.
    #[serde(default)]
    pub cursor_col: u32,
    /// First visible (scroll) line (0-based).
    #[serde(default)]
    pub scroll_line: u32,
    /// Language override, if the user forced one.
    #[serde(default)]
    pub language_override: Option<String>,
    /// Whether this is a preview tab.
    #[serde(default)]
    pub preview: bool,
}

impl TabState {
    /// A tab at the origin with no overrides.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            cursor_line: 0,
            cursor_col: 0,
            scroll_line: 0,
            language_override: None,
            preview: false,
        }
    }
}

/// Per-window persisted state (090 §10).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowState {
    /// Window geometry.
    #[serde(default)]
    pub geometry: WindowGeometry,
    /// Theme name/id (`system` by default in settings).
    #[serde(default)]
    pub theme: String,
    /// Sidebar width in pixels.
    #[serde(default)]
    pub sidebar_width: u32,
    /// Active activity-panel id.
    #[serde(default)]
    pub active_panel: String,
    /// Open tabs in display order.
    #[serde(default)]
    pub open_tabs: Vec<TabState>,
    /// Index of the active tab, when any.
    #[serde(default)]
    pub active_tab: Option<usize>,
    /// Recent files, most recently used first (cap 20 on save).
    #[serde(default)]
    pub recent_files: Vec<PathBuf>,
    /// Search history, most recent first (cap 50 on save).
    #[serde(default)]
    pub search_history: Vec<String>,
}

/// Per-workspace persisted state (090 §10). Trust decisions live in
/// `trust.rs` (`trust.json`), not here.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSessionState {
    /// Last active file in this workspace.
    #[serde(default)]
    pub last_active_file: Option<PathBuf>,
    /// Index stats hint (file count when last indexed).
    #[serde(default)]
    pub index_file_count: u64,
    /// Workspace excludes as last saved.
    #[serde(default)]
    pub excludes: Vec<String>,
}

/// Whole session document (one window + its workspace context).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Schema version (current: [`SCHEMA_VERSION`]).
    #[serde(rename = "schema_version", default = "default_schema_version")]
    pub schema_version: u32,
    /// Per-window state.
    #[serde(default)]
    pub window: WindowState,
    /// Per-workspace state.
    #[serde(default)]
    pub workspace: WorkspaceSessionState,
    /// Workspace this session belongs to, when any.
    #[serde(default)]
    pub workspace_path: Option<PathBuf>,
}

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

impl Default for Session {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            window: WindowState::default(),
            workspace: WorkspaceSessionState::default(),
            workspace_path: None,
        }
    }
}

/// Outcome of [`Session::load`]: the session plus recovery notes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedSession {
    /// The loaded (or clean/migrated) session.
    pub session: Session,
    /// Human-readable notice when recovery happened (corrupt file
    /// moved to `.bak`, migration applied); `None` for a clean load.
    pub notice: Option<String>,
    /// Previous schema version when a migration was applied.
    pub migrated_from: Option<u32>,
}

impl Session {
    /// A default session at the current schema version.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Bumps `schema_version` to current and enforces caps in place.
    pub fn migrate(&mut self) {
        self.schema_version = SCHEMA_VERSION;
        self.enforce_caps();
    }

    fn enforce_caps(&mut self) {
        self.window.recent_files.truncate(MAX_RECENTS);
        self.window.search_history.truncate(MAX_SEARCH_HISTORY);
        // active_tab must stay in range after any truncation.
        if let Some(active) = self.window.active_tab
            && active >= self.window.open_tabs.len()
        {
            self.window.active_tab = if self.window.open_tabs.is_empty() {
                None
            } else {
                Some(self.window.open_tabs.len() - 1)
            };
        }
    }

    /// Loads a session from `path`. Missing file → clean default.
    /// Corrupt/unreadable-schema file → renamed to `<path>.bak`,
    /// clean default, `notice` set (never blocks startup, 030 §14).
    /// A v1 document is migrated to v2 (`migrated_from = Some(1)`).
    pub fn load(fs: &dyn FileSystem, path: &Path) -> ScodeResult<LoadedSession> {
        let bytes = match fs.read(path, MAX_SESSION_BYTES) {
            Ok(bytes) => bytes,
            Err(e) if e.code == ErrorCode::NotFound => {
                return Ok(LoadedSession {
                    session: Self::default(),
                    notice: None,
                    migrated_from: None,
                });
            }
            Err(e) => return Err(e),
        };
        // L8: invalid UTF-8 is corrupt (recovery below), never a
        // silent lossy parse.
        let parsed = match std::str::from_utf8(bytes.as_slice()) {
            Ok(text) => Self::parse(text),
            Err(e) => Err(format!("not valid UTF-8: {e}")),
        };
        match parsed {
            Ok(loaded) => Ok(loaded),
            Err(detail) => {
                let backup = backup_path(path);
                let renamed = fs.rename(path, &backup).is_ok();
                let notice = if renamed {
                    format!(
                        "session file {} was corrupt ({detail}); moved to {} and started clean",
                        path.display(),
                        backup.display()
                    )
                } else {
                    format!(
                        "session file {} was corrupt ({detail}); started clean (could not move it aside)",
                        path.display()
                    )
                };
                Ok(LoadedSession {
                    session: Self::default(),
                    notice: Some(notice),
                    migrated_from: None,
                })
            }
        }
    }

    fn parse(text: &str) -> Result<LoadedSession, String> {
        let value: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let version = value
            .get("schema_version")
            .or_else(|| value.get("schema"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        match version {
            current if current == u64::from(SCHEMA_VERSION) => {
                let mut session: Session =
                    serde_json::from_value(value).map_err(|e| e.to_string())?;
                session.migrate();
                Ok(LoadedSession {
                    session,
                    notice: None,
                    migrated_from: None,
                })
            }
            1 => {
                let mut session = migrate_v1(&value);
                session.migrate();
                Ok(LoadedSession {
                    session,
                    notice: Some("session migrated from schema v1 to v2".to_string()),
                    migrated_from: Some(1),
                })
            }
            0 => Err("missing schema version".to_string()),
            other => Err(format!("unsupported schema version {other}")),
        }
    }

    /// Serializes and atomically writes the session to `path`,
    /// enforcing ADR-0008 caps first (recents/search lists are
    /// truncated keeping the most-recent-first head).
    pub fn save(&self, fs: &dyn FileSystem, path: &Path) -> ScodeResult<WriteReport> {
        let mut stamped = self.clone();
        stamped.migrate();
        let json = serde_json::to_string_pretty(&stamped)
            .map_err(|e| ScodeError::new(ErrorCode::Io, format!("session serialize: {e}")))?;
        fs.write_atomic(path, json.as_bytes(), WriteOptions::default())
    }
}

/// `<path>` with `.bak` appended to the file name (030 §14).
fn backup_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".bak");
    path.with_file_name(name)
}

/// Pure v1 → v2 migration. The v1 layout (fixture in tests) was flat:
/// `{"schema_version":1,"recents":[...],"tabs":[{"path","line","col"}],
/// "active_tab":n,"theme":"...","workspace_path":"..."}`.
/// Saturating u64 -> u32 for v1 cursor fields (L8: `as u32` wrapped).
fn clamp_u32(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn migrate_v1(value: &serde_json::Value) -> Session {
    let get_str = |key: &str| {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let tabs: Vec<TabState> = value
        .get("tabs")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let path_text = item.get("path")?.as_str()?;
                    Some(TabState {
                        path: PathBuf::from(path_text),
                        cursor_line: clamp_u32(
                            item.get("line").and_then(|v| v.as_u64()).unwrap_or(0),
                        ),
                        cursor_col: clamp_u32(
                            item.get("col").and_then(|v| v.as_u64()).unwrap_or(0),
                        ),
                        scroll_line: 0,
                        language_override: None,
                        preview: false,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let recents: Vec<PathBuf> = value
        .get("recents")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(PathBuf::from))
                .collect()
        })
        .unwrap_or_default();
    Session {
        schema_version: SCHEMA_VERSION,
        window: WindowState {
            theme: get_str("theme"),
            active_tab: value
                .get("active_tab")
                .and_then(|v| v.as_u64())
                .map(|n| usize::try_from(n).unwrap_or(usize::MAX)),
            open_tabs: tabs,
            recent_files: recents,
            ..WindowState::default()
        },
        workspace: WorkspaceSessionState::default(),
        workspace_path: value
            .get("workspace_path")
            .and_then(|v| v.as_str())
            .map(PathBuf::from),
    }
}

/// Store over a [`StoragePaths`] root: session file locations and
/// the ADR-0008 session-file cap.
#[derive(Clone, Debug)]
pub struct SessionStore {
    paths: StoragePaths,
}

impl SessionStore {
    /// Store at `paths`.
    #[must_use]
    pub fn new(paths: StoragePaths) -> Self {
        Self { paths }
    }

    /// The storage paths.
    #[must_use]
    pub fn paths(&self) -> &StoragePaths {
        &self.paths
    }

    /// Session file for a workspace.
    #[must_use]
    pub fn session_path(&self, workspace: &Path) -> PathBuf {
        self.paths.session_file(workspace)
    }

    /// Deletes oldest session files beyond `max_sessions` (by mtime,
    /// newest kept). Returns how many were removed. Missing dir is 0.
    pub fn prune(&self, fs: &dyn FileSystem, max_sessions: usize) -> ScodeResult<usize> {
        let dir = self.paths.sessions_dir();
        if fs.metadata(&dir).is_err() {
            return Ok(0);
        }
        let mut files: Vec<(PathBuf, Option<std::time::SystemTime>)> = Vec::new();
        for entry in fs.read_dir(&dir)? {
            let name = entry.file_name.to_string_lossy();
            if name.ends_with(".json") {
                let modified = fs.metadata(&entry.path).ok().and_then(|m| m.modified);
                files.push((entry.path, modified));
            }
        }
        files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut removed = 0usize;
        for (path, _) in files.into_iter().skip(max_sessions) {
            fs.remove(&path, false)?;
            removed = removed.saturating_add(1);
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::LocalFs;
    use crate::test_support::TestDir;

    fn fs_in(dir: &TestDir) -> LocalFs {
        LocalFs::with_trash_root(dir.path().join("trash"))
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = TestDir::new("session-round");
        let fs = fs_in(&dir);
        let path = dir.path().join("state.json");
        let mut session = Session::new();
        session.window.theme = "dark".to_string();
        session.window.open_tabs = vec![TabState {
            cursor_line: 3,
            cursor_col: 5,
            ..TabState::new("/ws/a.rs")
        }];
        session.window.active_tab = Some(0);
        session.workspace_path = Some(PathBuf::from("/ws"));
        session.save(&fs, &path).unwrap();
        let loaded = Session::load(&fs, &path).unwrap();
        assert_eq!(loaded.session, session);
        assert!(loaded.notice.is_none());
        assert!(loaded.migrated_from.is_none());
    }

    #[test]
    fn missing_file_is_clean_default() {
        let dir = TestDir::new("session-missing");
        let fs = fs_in(&dir);
        let loaded = Session::load(&fs, &dir.path().join("nope.json")).unwrap();
        assert_eq!(loaded.session, Session::default());
        assert!(loaded.notice.is_none());
    }

    #[test]
    fn corrupt_file_moves_to_bak_and_starts_clean() {
        let dir = TestDir::new("session-corrupt");
        let fs = fs_in(&dir);
        let path = dir.path().join("state.json");
        std::fs::write(&path, b"{not json").unwrap();
        let loaded = Session::load(&fs, &path).unwrap();
        assert_eq!(loaded.session, Session::default());
        let notice = loaded.notice.unwrap();
        assert!(notice.contains(".bak"), "{notice}");
        assert!(dir.path().join("state.json.bak").exists());
        // Unsupported future schema takes the same recovery path.
        std::fs::write(&path, br#"{"schema_version":99}"#).unwrap();
        let loaded = Session::load(&fs, &path).unwrap();
        assert!(loaded.notice.unwrap().contains("unsupported"));
    }

    #[test]
    fn v1_fixture_migrates_to_v2() {
        let dir = TestDir::new("session-migrate");
        let fs = fs_in(&dir);
        let path = dir.path().join("state.json");
        let fixture = r#"{
          "schema_version": 1,
          "theme": "light",
          "active_tab": 1,
          "recents": ["/ws/a.rs", "/ws/b.rs"],
          "tabs": [
            {"path": "/ws/a.rs", "line": 4, "col": 2},
            {"path": "/ws/b.rs", "line": 0, "col": 0}
          ],
          "workspace_path": "/ws"
        }"#;
        std::fs::write(&path, fixture).unwrap();
        let loaded = Session::load(&fs, &path).unwrap();
        assert_eq!(loaded.migrated_from, Some(1));
        assert_eq!(loaded.session.schema_version, SCHEMA_VERSION);
        assert_eq!(loaded.session.window.theme, "light");
        assert_eq!(loaded.session.window.active_tab, Some(1));
        assert_eq!(loaded.session.window.recent_files.len(), 2);
        assert_eq!(loaded.session.window.open_tabs.len(), 2);
        assert_eq!(loaded.session.window.open_tabs[0].cursor_line, 4);
        assert_eq!(loaded.session.window.open_tabs[0].cursor_col, 2);
        assert_eq!(loaded.session.workspace_path, Some(PathBuf::from("/ws")));
    }

    #[test]
    fn caps_enforced_on_save() {
        let dir = TestDir::new("session-caps");
        let fs = fs_in(&dir);
        let path = dir.path().join("state.json");
        let mut session = Session::new();
        session.window.recent_files = (0..25)
            .map(|i| PathBuf::from(format!("/ws/{i}.rs")))
            .collect();
        session.window.search_history = (0..60).map(|i| format!("q{i}")).collect();
        session.save(&fs, &path).unwrap();
        let loaded = Session::load(&fs, &path).unwrap();
        assert_eq!(loaded.session.window.recent_files.len(), MAX_RECENTS);
        assert_eq!(
            loaded.session.window.search_history.len(),
            MAX_SEARCH_HISTORY
        );
        assert_eq!(
            loaded.session.window.recent_files[0],
            PathBuf::from("/ws/0.rs")
        );
    }

    #[test]
    fn store_prune_keeps_newest() {
        let dir = TestDir::new("session-prune");
        let fs = fs_in(&dir);
        let paths = StoragePaths::with_root(dir.path().join("data"));
        let store = SessionStore::new(paths.clone());
        std::fs::create_dir_all(paths.sessions_dir()).unwrap();
        for i in 0..5 {
            let path = paths.session_file(Path::new(&format!("/ws{i}")));
            Session::new().save(&fs, &path).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let removed = store.prune(&fs, 2).unwrap();
        assert_eq!(removed, 3);
        let remaining = fs.read_dir(&paths.sessions_dir()).unwrap();
        assert_eq!(remaining.len(), 2);
    }

    #[test]
    fn load_non_utf8_session_is_corrupt_not_lossy() {
        // L8: invalid UTF-8 takes the corrupt-recovery path with a notice.
        let dir = TestDir::new("session-lossy");
        let fs = fs_in(&dir);
        let path = dir.path().join("state.json");
        std::fs::write(
            &path,
            b"{\"schema_version\":2,\"window\":{\"theme\":\"bad\xff\"}}",
        )
        .unwrap();
        let loaded = Session::load(&fs, &path).unwrap();
        let notice = loaded.notice.as_deref().unwrap_or("");
        assert!(
            notice.contains("UTF-8"),
            "notice={notice:?} session theme={:?}",
            loaded.session.window.theme
        );
    }

    #[test]
    fn v1_cursor_clamps_instead_of_wrapping() {
        // L8: v1 cursor values saturate at u32::MAX instead of wrapping.
        let dir = TestDir::new("session-v1-clamp");
        let fs = fs_in(&dir);
        let path = dir.path().join("state.json");
        std::fs::write(&path, br#"{"schema_version":1,"tabs":[{"path":"/ws/a.rs","line":5000000000,"col":5000000000}]}"#).unwrap();
        let loaded = Session::load(&fs, &path).unwrap();
        let tab = &loaded.session.window.open_tabs[0];
        assert_eq!(tab.cursor_line, u32::MAX, "{tab:?}");
        assert_eq!(tab.cursor_col, u32::MAX, "{tab:?}");
    }
}
