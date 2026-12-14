//! Workspace trust (090 §11, 110 §2/§5): decisions are stored per
//! canonical workspace path. A decision applies to the path itself
//! and — for a "Trust parent" grant on a parent directory — to all
//! subfolders; the longest matching prefix wins. Revoking a path
//! records an explicit untrusted decision there, so it takes effect
//! immediately even under a trusted parent. Untrusted workspaces
//! get zero code-execution capabilities (acceptance 7): no LSP
//! spawn, no extensions, no tasks, no auto-save outside the
//! workspace. Settings may still be read (dangerous keys are the
//! settings layer's concern), matching 090 §11.

use crate::fs::{FileSystem, WriteOptions, WriteReport};
use parking_lot::Mutex;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

/// Capabilities derived from a trust decision (090 §11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// May spawn language servers.
    pub lsp: bool,
    /// May activate extensions.
    pub extensions: bool,
    /// May run workspace tasks.
    pub tasks: bool,
    /// May auto-save files outside the workspace root.
    pub autosave_outside_workspace: bool,
}

impl Capabilities {
    /// All capabilities off — the untrusted default.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            lsp: false,
            extensions: false,
            tasks: false,
            autosave_outside_workspace: false,
        }
    }

    /// All capabilities on — a trusted workspace.
    #[must_use]
    pub const fn all() -> Self {
        Self {
            lsp: true,
            extensions: true,
            tasks: true,
            autosave_outside_workspace: true,
        }
    }
}

/// Canonicalises `path` best-effort: when `path` (or its deepest
/// existing ancestor) exists, the OS canonicalisation resolves
/// symlinks for that prefix and the not-yet-existing lexical
/// remainder is appended (`.`/`..` in the remainder resolve
/// lexically against it). Relative paths are made absolute
/// against the current directory first. This is the form trust
/// decisions are stored and queried by, so a decision recorded
/// through a symlink spelling before the target subtree exists
/// matches the same path queried after creation (W7 H1).
#[must_use]
pub fn canonical_ish(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => path.to_path_buf(),
        }
    };
    for ancestor in absolute.ancestors() {
        let Ok(canonical) = std::fs::canonicalize(ancestor) else {
            continue;
        };
        let Ok(remainder) = absolute.strip_prefix(ancestor) else {
            continue;
        };
        let mut out = canonical;
        let mut pushed = 0usize;
        for component in remainder.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    out.pop();
                    pushed = pushed.saturating_sub(1);
                }
                other => {
                    out.push(other.as_os_str());
                    pushed += 1;
                }
            }
        }
        if out.as_os_str().is_empty() {
            out.push(".");
        }
        return out;
    }
    absolute
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct TrustFile {
    decisions: Vec<TrustEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct TrustEntry {
    path: String,
    trusted: bool,
}

/// Trust decisions keyed by canonical path, interior-locked so the
/// store can be shared across threads (`&TrustStore` queries).
#[derive(Debug, Default)]
pub struct TrustStore {
    decisions: Mutex<BTreeMap<PathBuf, bool>>,
}

impl TrustStore {
    /// An empty store (everything untrusted until granted).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads decisions from `path`; a missing file is an empty
    /// store. Corrupt files are an `E_IO` error here (the caller
    /// decides whether to start over — trust must fail closed, so
    /// we never silently trust from a bad file).
    pub fn load(fs: &dyn FileSystem, path: &Path) -> ScodeResult<Self> {
        let bytes = match fs.read(path, 4 * 1024 * 1024) {
            Ok(bytes) => bytes,
            Err(e) if e.code == ErrorCode::NotFound => return Ok(Self::new()),
            Err(e) => return Err(e),
        };
        let text = String::from_utf8_lossy(bytes.as_slice());
        let file: TrustFile = serde_json::from_str(&text).map_err(|e| {
            ScodeError::new(
                ErrorCode::Io,
                format!("trust file {}: corrupt: {e}", path.display()),
            )
        })?;
        let mut decisions = BTreeMap::new();
        for entry in file.decisions {
            // W9 LOW-6: re-canonicalise loaded keys so symlink
            // spellings / moved workspaces match query-time keys.
            decisions.insert(canonical_ish(Path::new(&entry.path)), entry.trusted);
        }
        Ok(Self {
            decisions: Mutex::new(decisions),
        })
    }

    /// Atomically persists decisions to `path`.
    pub fn save(&self, fs: &dyn FileSystem, path: &Path) -> ScodeResult<WriteReport> {
        let file = TrustFile {
            decisions: self
                .decisions
                .lock()
                .iter()
                .map(|(path, trusted)| TrustEntry {
                    path: path.to_string_lossy().into_owned(),
                    trusted: *trusted,
                })
                .collect(),
        };
        let json = serde_json::to_string_pretty(&file)
            .map_err(|e| ScodeError::new(ErrorCode::Io, format!("trust serialize: {e}")))?;
        fs.write_atomic(path, json.as_bytes(), WriteOptions::default())
    }

    /// Grants trust at `path` (canonicalised). Subfolders inherit
    /// it unless a longer-prefix decision overrides them.
    pub fn trust(&self, path: &Path) {
        let key = canonical_ish(path);
        let mut decisions = self.decisions.lock();
        decisions.retain(|k, _| canonical_ish(k) != key);
        decisions.insert(key, true);
    }

    /// "Trust parent": grants trust at the parent directory of
    /// `path`, covering subfolders. Returns the granted parent,
    /// or `None` when `path` has no parent.
    pub fn trust_parent_of(&self, path: &Path) -> Option<PathBuf> {
        let parent = path.parent()?.to_path_buf();
        self.trust(&parent);
        Some(canonical_ish(&parent))
    }

    /// Revokes trust at `path` immediately by recording an explicit
    /// untrusted decision (beats any trusted parent prefix for this
    /// subtree until re-granted).
    pub fn revoke(&self, path: &Path) {
        let key = canonical_ish(path);
        let mut decisions = self.decisions.lock();
        decisions.retain(|k, _| canonical_ish(k) != key);
        decisions.insert(key, false);
    }

    /// Removes any decision at exactly `path` (falls back to the
    /// nearest parent decision, else untrusted).
    pub fn remove_decision(&self, path: &Path) {
        let key = canonical_ish(path);
        self.decisions.lock().retain(|k, _| canonical_ish(k) != key);
    }

    /// Whether `path` is trusted: the longest canonical prefix
    /// decision at or above `path` wins; no decision means
    /// untrusted (prompt state).
    #[must_use]
    pub fn is_trusted(&self, path: &Path) -> bool {
        let target = canonical_ish(path);
        let decisions = self.decisions.lock();
        // W9 MEDIUM-3: re-canonicalise stored keys at query time.
        // A decision recorded through a symlink spelling before
        // that link existed (stored lexically) must still apply
        // once the link is created; decisions are few, so the
        // per-query cost is trivial. Residual race: a link
        // retargeted between grant and query redirects the
        // decision to the new target (documented, fail-closed
        // for grants via the old target's spelling).
        let mut best: Option<(PathBuf, bool)> = None;
        for (candidate, trusted) in decisions.iter() {
            let recanonicalised = canonical_ish(candidate);
            if target.starts_with(&recanonicalised) {
                let longer = match &best {
                    None => true,
                    Some((current, _)) => {
                        recanonicalised.components().count() > current.components().count()
                    }
                };
                if longer {
                    best = Some((recanonicalised, *trusted));
                }
            }
        }
        best.map(|(_, trusted)| trusted).unwrap_or(false)
    }

    /// Capabilities for `path`: all true iff trusted (090 §11).
    #[must_use]
    pub fn capabilities(&self, path: &Path) -> Capabilities {
        if self.is_trusted(path) {
            Capabilities::all()
        } else {
            Capabilities::none()
        }
    }

    /// Number of stored decisions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.decisions.lock().len()
    }

    /// Whether no decisions are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.decisions.lock().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::LocalFs;
    use crate::test_support::TestDir;

    #[test]
    fn untrusted_by_default_all_capabilities_false() {
        let store = TrustStore::new();
        assert!(!store.is_trusted(Path::new("/home/u/proj")));
        assert_eq!(
            store.capabilities(Path::new("/home/u/proj")),
            Capabilities::none()
        );
        let caps = store.capabilities(Path::new("/anywhere"));
        assert!(!caps.lsp && !caps.extensions && !caps.tasks && !caps.autosave_outside_workspace);
    }

    #[test]
    fn trust_exact_and_parent_prefix_longest_wins() {
        let store = TrustStore::new();
        store.trust(Path::new("/home/u/proj"));
        assert!(store.is_trusted(Path::new("/home/u/proj")));
        assert!(store.is_trusted(Path::new("/home/u/proj/src/deep")));
        assert!(!store.is_trusted(Path::new("/home/u/other")));
        // Revoking a subfolder beats the trusted parent for it.
        store.revoke(Path::new("/home/u/proj/restricted"));
        assert!(!store.is_trusted(Path::new("/home/u/proj/restricted/x")));
        assert!(store.is_trusted(Path::new("/home/u/proj/src")));
        // Re-granting the subfolder wins again (longer prefix).
        store.trust(Path::new("/home/u/proj/restricted"));
        assert!(store.is_trusted(Path::new("/home/u/proj/restricted/x")));
        // Revoke at the parent itself is immediate for the subtree.
        store.revoke(Path::new("/home/u/proj"));
        assert!(!store.is_trusted(Path::new("/home/u/proj/src")));
        // ...but the longer trusted subfolder decision still wins there.
        assert!(store.is_trusted(Path::new("/home/u/proj/restricted/x")));
    }

    #[test]
    fn trust_parent_grants_subfolders() {
        let store = TrustStore::new();
        let parent = store.trust_parent_of(Path::new("/home/u/proj/sub/file.rs"));
        assert_eq!(parent, Some(PathBuf::from("/home/u/proj/sub")));
        assert!(store.is_trusted(Path::new("/home/u/proj/sub/other.rs")));
        assert!(!store.is_trusted(Path::new("/home/u/proj/top.rs")));
    }

    #[test]
    fn prefix_is_componentwise_not_stringwise() {
        let store = TrustStore::new();
        store.trust(Path::new("/home/u/proj"));
        assert!(!store.is_trusted(Path::new("/home/u/project2/file.rs")));
    }

    #[test]
    fn save_load_roundtrip_fails_closed_on_corrupt() {
        let dir = TestDir::new("trust-io");
        let fs = LocalFs::with_trash_root(dir.path().join("trash"));
        let path = dir.path().join("trust.json");
        let store = TrustStore::new();
        // Use an existing dir so canonicalisation is stable.
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        store.trust(&ws);
        store.save(&fs, &path).unwrap();
        let loaded = TrustStore::load(&fs, &path).unwrap();
        assert!(loaded.is_trusted(&ws));
        assert_eq!(loaded.capabilities(&ws), Capabilities::all());
        // Missing file: empty (untrusted) store, no error.
        let missing = TrustStore::load(&fs, &dir.path().join("absent.json")).unwrap();
        assert!(missing.is_empty());
        // Corrupt: error, never a silent trust.
        std::fs::write(&path, b"not json").unwrap();
        assert!(TrustStore::load(&fs, &path).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn revoke_through_symlink_before_target_exists_sticks() {
        // H1: trust via a symlink, revoke a not-yet-created subdir
        // through the symlink spelling, then create it. The revoke
        // must win (canonical deepest-ancestor keys must agree).
        let dir = TestDir::new("trust-symlink-revoke");
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let store = TrustStore::new();
        store.trust(&link);
        store.revoke(&link.join("newsub"));
        std::fs::create_dir_all(real.join("newsub")).unwrap();
        assert!(
            !store.is_trusted(&link.join("newsub")),
            "revoke via symlink lost"
        );
        assert!(
            !store.is_trusted(&real.join("newsub")),
            "revoke via real path lost"
        );
        assert!(store.is_trusted(&link.join("other")));
    }

    #[cfg(unix)]
    #[test]
    fn grant_through_future_symlink_applies_after_creation_w9m3() {
        // W9 MEDIUM-3: grant via a link that does not exist yet must
        // apply once the link is created.
        let dir = TestDir::new("trust-future-link-grant");
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join("inner")).unwrap();
        let future = dir.path().join("futurelink");
        let store = TrustStore::new();
        store.trust(&future.join("inner"));
        std::os::unix::fs::symlink(&real, &future).unwrap();
        assert!(
            store.is_trusted(&future.join("inner")),
            "grant via future symlink lost"
        );
        assert!(
            store.is_trusted(&real.join("inner")),
            "grant via future symlink lost (real spelling)"
        );
    }

    #[cfg(unix)]
    #[test]
    fn revoke_through_future_symlink_sticks_after_creation_w9m3() {
        // W9 MEDIUM-3 (fail-open): revoke via a not-yet-created link
        // must beat a trusted parent once the link exists.
        let dir = TestDir::new("trust-future-link-revoke");
        let real = dir.path().join("real4");
        std::fs::create_dir_all(real.join("inner")).unwrap();
        let store = TrustStore::new();
        store.trust(dir.path());
        let future = dir.path().join("futurelink2");
        store.revoke(&future.join("inner"));
        std::os::unix::fs::symlink(&real, &future).unwrap();
        assert!(
            !store.is_trusted(&real.join("inner")),
            "revoke via future symlink lost (fail-open)"
        );
        assert!(!store.is_trusted(&future.join("inner")));
        assert!(store.is_trusted(&real.join("other")));
    }

    #[cfg(unix)]
    #[test]
    fn load_recanonicalises_stored_keys_w9l6() {
        // W9 LOW-6: stored path strings are re-canonicalised on load
        // so a symlink spelling matches the real path at query time.
        let dir = TestDir::new("trust-load-recanon");
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let fs = LocalFs::with_trash_root(dir.path().join("trash"));
        let path = dir.path().join("trust.json");
        let json = format!(
            "{{\"decisions\":[{{\"path\":{:?},\"trusted\":true}}]}}",
            link.to_string_lossy()
        );
        std::fs::write(&path, json).unwrap();
        let loaded = TrustStore::load(&fs, &path).unwrap();
        assert!(
            loaded.is_trusted(&real),
            "loaded symlink key not canonicalised"
        );
        assert!(loaded.is_trusted(&link));
    }
}
