//! File operations (090 §8): new file/folder with optimistic rows
//! and rollback, rename validation (no path separators, no OS
//! reserved names, canonicalised target inside the workspace
//! root), and delete-to-trash.
//!
//! "Optimistic" at this layer means: the filesystem change happens
//! immediately and the returned [`OptimisticOp`] token lets the
//! caller roll it back (deleting exactly what was created) if a
//! later step fails — the UI row can be shown optimistically and
//! withdrawn via [`rollback`] on error, mirroring 090 §8.

use crate::fs::FileSystem;
use crate::trust::canonical_ish;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use std::path::{Path, PathBuf};

/// Windows reserved device names (checked against the base name
/// before any `.` extension, case-insensitively).
const RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Characters Windows forbids in file names (applied cross-platform
/// so names stay portable).
const INVALID_NAME_CHARS: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// Validates a single file/folder NAME (not a path): non-empty, not
/// `.`/`..`, no path separators or Windows-invalid characters, no
/// control characters, no trailing dot/space, and not an OS
/// reserved device name (base name, case-insensitive).
pub fn validate_name(name: &str) -> ScodeResult<()> {
    let err =
        |why: &str| ScodeError::new(ErrorCode::Parse, format!("invalid name {name:?}: {why}"));
    if name.is_empty() {
        return Err(err("name is empty"));
    }
    if name == "." || name == ".." {
        return Err(err("name is a dot component"));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(err("name ends with a dot or space (not portable)"));
    }
    for ch in name.chars() {
        if ch.is_control() {
            return Err(err("name contains a control character"));
        }
        if INVALID_NAME_CHARS.contains(&ch) {
            return Err(err("name contains a path separator or invalid character"));
        }
    }
    let base = name.split('.').next().unwrap_or(name);
    if RESERVED_NAMES
        .iter()
        .any(|reserved| base.eq_ignore_ascii_case(reserved))
    {
        return Err(err("name is an OS reserved device name"));
    }
    Ok(())
}

/// Token for an optimistic create, used by [`rollback`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptimisticOp {
    /// Path that was created.
    pub path: PathBuf,
    /// Whether this is a directory create (vs a file create).
    pub is_dir: bool,
    /// Whether the path already existed before the op (rollback is
    /// then a no-op — we never delete what we did not create).
    pub existed_before: bool,
    /// Set once [`rollback`] has run.
    pub rolled_back: bool,
    /// `(st_dev, st_ino)` of the created path captured at create
    /// time (Unix only; `None` elsewhere or when unavailable).
    /// Rollback refuses to delete a path whose identity changed
    /// — it was replaced after creation (W12 LOW-9).
    pub identity: Option<(u64, u64)>,
    /// Byte length at create time for files (created files are
    /// empty; folders record 0 and skip the length check).
    /// Rollback refuses when the length changed (W12 LOW-9).
    pub len: u64,
}

/// Captures `(identity, len)` for a just-created path via
/// `symlink_metadata` (the link itself, never a target).
/// Best-effort: any failure yields `(None, 0)` and rollback
/// falls back to its pre-W12 behaviour for that check.
fn created_identity(path: &Path, is_dir: bool) -> (Option<(u64, u64)>, u64) {
    let Ok(md) = std::fs::symlink_metadata(path) else {
        return (None, 0);
    };
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt as _;
        Some((md.dev(), md.ino()))
    };
    #[cfg(not(unix))]
    let identity = None;
    let len = if is_dir { 0 } else { md.len() };
    (identity, len)
}

/// `Some(conflict)` when the path at `op.path` is no longer the
/// object created by the optimistic op (identity or, for files,
/// length changed). `None` when it still matches, is gone, or
/// cannot be checked (best-effort, mirroring `created_identity`).
/// Uses `std::fs` directly, never the trait `FileSystem`, so a
/// lying/faulty fs implementation cannot talk rollback into
/// deleting a replacement. A check-then-remove race remains
/// between this verification and the removal itself.
fn replaced_error(op: &OptimisticOp) -> Option<ScodeError> {
    let md = std::fs::symlink_metadata(&op.path).ok()?;
    if let Some((dev, ino)) = op.identity {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            if md.dev() != dev || md.ino() != ino {
                return Some(ScodeError::conflict(format!(
                    "rollback {}: path was replaced after creation; keeping it",
                    op.path.display()
                )));
            }
        }
        #[cfg(not(unix))]
        let _ = (dev, ino, &md);
    }
    if !op.is_dir && md.len() != op.len {
        return Some(ScodeError::conflict(format!(
            "rollback {}: file changed after creation; keeping it",
            op.path.display()
        )));
    }
    None
}

/// Creates an empty file at `path` (fails `E_CONFLICT` if it exists).
///
/// This is the committed form of [`create_file_optimistic`].
pub fn create_file(fs: &dyn FileSystem, path: &Path) -> ScodeResult<()> {
    // M6: exclusive create — a racer creating `path` between a
    // metadata check and a write_atomic would be overwritten by
    // the rename; create_new fails with E_CONFLICT instead.
    fs.create_new(path, b"", crate::fs::WriteOptions::default())?;
    Ok(())
}

/// Creates a folder at `path` with parents (idempotent when the
/// folder already exists, matching `create_dir_all` semantics).
pub fn create_folder(fs: &dyn FileSystem, path: &Path) -> ScodeResult<()> {
    fs.create_dir_all(path)
}

/// Optimistic file create: creates now, returns a rollback token.
pub fn create_file_optimistic(fs: &dyn FileSystem, path: &Path) -> ScodeResult<OptimisticOp> {
    let existed = fs.metadata(path).is_ok();
    create_file(fs, path)?;
    let (identity, len) = created_identity(path, false);
    Ok(OptimisticOp {
        path: path.to_path_buf(),
        is_dir: false,
        existed_before: existed,
        rolled_back: false,
        identity,
        len,
    })
}

/// Optimistic folder create: creates now, returns a rollback token.
pub fn create_folder_optimistic(fs: &dyn FileSystem, path: &Path) -> ScodeResult<OptimisticOp> {
    let existed = fs.metadata(path).is_ok();
    create_folder(fs, path)?;
    let (identity, len) = created_identity(path, true);
    Ok(OptimisticOp {
        path: path.to_path_buf(),
        is_dir: true,
        existed_before: existed,
        rolled_back: false,
        identity,
        len,
    })
}

/// Rolls back an optimistic create: deletes the created file, or the
/// created directory only when it is still empty (never recursive —
/// a folder the user populated meanwhile is kept and reported).
/// No-op for pre-existing paths and repeat rollbacks. W12 LOW-9:
/// the recorded identity/length is re-verified first; a path that
/// was replaced or rewritten after creation is kept and reported
/// (refused rollbacks leave `rolled_back` false, like the
/// non-empty-folder refusal).
pub fn rollback(fs: &dyn FileSystem, op: &mut OptimisticOp) -> ScodeResult<()> {
    if op.rolled_back || op.existed_before {
        op.rolled_back = true;
        return Ok(());
    }
    if let Some(err) = replaced_error(op) {
        return Err(err);
    }
    if op.is_dir {
        // M6: rmdir-only removal — an empty-check followed by a
        // recursive remove could delete files added in between.
        // remove_dir fails atomically on a non-empty directory;
        // classify the failure by listing the folder.
        match fs.remove_dir(&op.path) {
            Ok(()) => {}
            Err(e) if e.code == ErrorCode::NotFound => {}
            Err(remove_err) => match fs.read_dir(&op.path) {
                Ok(entries) if !entries.is_empty() => {
                    // W9 LOW-2: a refused rollback (folder kept) is
                    // not terminal — leave `rolled_back` false so a
                    // retry after the folder is emptied can succeed.
                    return Err(ScodeError::conflict(format!(
                        "rollback {}: folder is no longer empty; keeping it",
                        op.path.display()
                    )));
                }
                Ok(_) => return Err(remove_err),
                Err(e) if e.code == ErrorCode::NotFound => {}
                Err(_) => return Err(remove_err),
            },
        }
    } else {
        // W9 LOW-2: no metadata check-then-remove (TOCTOU); remove
        // directly and treat an already-gone file as rolled back.
        match fs.remove(&op.path, false) {
            Ok(()) => {}
            Err(e) if e.code == ErrorCode::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    op.rolled_back = true;
    Ok(())
}

/// Validates a rename target: `to` must have a valid single file
/// name ([`validate_name`]), its parent must exist and canonicalise
/// (symlinks resolved) to inside `root`, and `from` must also live
/// inside `root`. Returns the canonical target path.
pub fn validate_rename_target(root: &Path, from: &Path, to: &Path) -> ScodeResult<PathBuf> {
    let canonical_root = canonical_ish(root);
    let from_canonical = canonical_ish(from);
    if !from_canonical.starts_with(&canonical_root) {
        return Err(ScodeError::new(
            ErrorCode::Permission,
            format!(
                "rename source {} is outside workspace root {}",
                from.display(),
                root.display()
            ),
        ));
    }
    let Some(file_name) = to.file_name() else {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("rename target {} has no file name", to.display()),
        ));
    };
    validate_name(&file_name.to_string_lossy())?;
    let parent = to.parent().filter(|p| !p.as_os_str().is_empty());
    let parent_path: &Path = match parent {
        Some(p) => p,
        None => Path::new("."),
    };
    let canonical_parent = canonical_ish(parent_path);
    if !canonical_parent.exists() {
        return Err(ScodeError::new(
            ErrorCode::NotFound,
            format!(
                "rename target {}: parent {} does not exist",
                to.display(),
                parent_path.display()
            ),
        ));
    }
    if !canonical_parent.starts_with(&canonical_root) {
        return Err(ScodeError::new(
            ErrorCode::Permission,
            format!(
                "rename target {} escapes workspace root {}",
                to.display(),
                root.display()
            ),
        ));
    }
    Ok(canonical_parent.join(file_name))
}

/// Validates then renames `from` to `to` inside `root`; returns the
/// canonical target path actually used.
pub fn rename_checked(
    fs: &dyn FileSystem,
    root: &Path,
    from: &Path,
    to: &Path,
) -> ScodeResult<PathBuf> {
    let target = validate_rename_target(root, from, to)?;
    fs.rename(from, &target)?;
    Ok(target)
}

/// Deletes `path` to the headless trash (090 §8 default).
pub fn delete_file(fs: &dyn FileSystem, path: &Path) -> ScodeResult<()> {
    fs.remove(path, true)
}

/// Recursively moves the folder `path` (inside `project_root`) to
/// the headless trash (W13-app allowed edit: `LocalFs::remove`
/// already moves directories, but the project-root guard lives
/// here). Refuses to trash the project root itself unless
/// `confirm` is set, and refuses paths outside the root.
pub fn delete_folder(
    fs: &dyn FileSystem,
    project_root: &Path,
    path: &Path,
    confirm: bool,
) -> ScodeResult<()> {
    let root = canonical_ish(project_root);
    let target = canonical_ish(path);
    if !target.starts_with(&root) {
        return Err(ScodeError::new(
            ErrorCode::Permission,
            format!(
                "delete_folder {} is outside workspace root {}",
                path.display(),
                project_root.display()
            ),
        ));
    }
    if target == root && !confirm {
        return Err(ScodeError::new(
            ErrorCode::Permission,
            format!(
                "refusing to delete project root {} without confirm",
                path.display()
            ),
        ));
    }
    let md = fs.metadata(path)?;
    if !md.is_dir {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("delete_folder {} is not a folder", path.display()),
        ));
    }
    fs.remove(path, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{FileSystem, LocalFs, WriteOptions};
    use crate::test_support::TestDir;

    fn setup(label: &str) -> (TestDir, LocalFs, PathBuf) {
        let dir = TestDir::new(label);
        let fs = LocalFs::with_trash_root(dir.path().join("trash"));
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).unwrap();
        (dir, fs, root)
    }

    #[test]
    fn validate_name_accepts_and_rejects() {
        for ok in ["main.rs", "hello world.txt", "a-b_c", ".gitignore", "123"] {
            assert!(validate_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "", ".", "..", "a/b", "a\\b", "CON", "con", "CON.txt", "lpt1.md", "name.", "name ",
            "a:b", "a*b", "a?b", "a|b", "a\"b", "a<b",
        ] {
            let err = validate_name(bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::Parse, "{bad}");
        }
        // Control character.
        assert!(validate_name("a\u{0007}b").is_err());
        // Reserved check is on the base name only.
        assert!(validate_name("console.log").is_ok());
        assert!(validate_name("auxiliary.rs").is_ok());
    }

    #[test]
    fn create_file_conflict_and_optimistic_rollback() {
        let (dir, fs, root) = setup("ops-create");
        let path = root.join("new.txt");
        let mut op = create_file_optimistic(&fs, &path).unwrap();
        assert!(path.exists());
        rollback(&fs, &mut op).unwrap();
        assert!(!path.exists());
        // Second rollback is a harmless no-op.
        rollback(&fs, &mut op).unwrap();
        // create_file refuses to overwrite.
        fs.write_atomic(&path, b"x", WriteOptions::default())
            .unwrap();
        let err = create_file(&fs, &path).unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict);
        assert_eq!(fs.read(&path, 10).unwrap().as_slice(), b"x");
        let _ = dir;
    }

    #[test]
    fn folder_rollback_keeps_nonempty() {
        let (_dir, fs, root) = setup("ops-folder");
        let folder = root.join("sub");
        let mut op = create_folder_optimistic(&fs, &folder).unwrap();
        assert!(folder.is_dir());
        // Populate, then rollback must refuse and keep it.
        std::fs::write(folder.join("keep.txt"), b"data").unwrap();
        let err = rollback(&fs, &mut op).unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict);
        assert!(folder.join("keep.txt").exists());
        // Empty folder rolls back cleanly.
        let empty = root.join("empty");
        let mut op2 = create_folder_optimistic(&fs, &empty).unwrap();
        rollback(&fs, &mut op2).unwrap();
        assert!(!empty.exists());
    }

    #[test]
    fn rename_checked_inside_root_and_escape_rejected() {
        let (_dir, fs, root) = setup("ops-rename");
        let from = root.join("old.txt");
        fs.write_atomic(&from, b"data", WriteOptions::default())
            .unwrap();
        let to = rename_checked(&fs, &root, &from, &root.join("new.txt")).unwrap();
        assert!(to.ends_with("new.txt"));
        assert!(!from.exists());
        assert_eq!(fs.read(&to, 10).unwrap().as_slice(), b"data");

        // Escape via .. in the target's parent.
        let outside = _dir.path().join("outside.txt");
        let err = rename_checked(&fs, &root, &to, &outside).unwrap_err();
        assert_eq!(err.code, ErrorCode::Permission);
        assert!(to.exists());
        // Reserved target name rejected.
        let err = rename_checked(&fs, &root, &to, &root.join("CON")).unwrap_err();
        assert_eq!(err.code, ErrorCode::Parse);
        // Source outside root rejected.
        let outsider = _dir.path().join("outsider.txt");
        fs.write_atomic(&outsider, b"o", WriteOptions::default())
            .unwrap();
        let err = rename_checked(&fs, &root, &outsider, &root.join("moved.txt")).unwrap_err();
        assert_eq!(err.code, ErrorCode::Permission);
        // Renaming into an existing subdirectory inside the root works.
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let deep = rename_checked(&fs, &root, &to, &sub.join("deep.txt")).unwrap();
        assert!(deep.ends_with("sub/deep.txt"), "{deep:?}");
        assert!(deep.exists());
    }

    #[test]
    fn delete_goes_to_trash() {
        let (_dir, fs, root) = setup("ops-delete");
        let path = root.join("gone.txt");
        fs.write_atomic(&path, b"bye", WriteOptions::default())
            .unwrap();
        delete_file(&fs, &path).unwrap();
        assert!(!path.exists());
        let trashed = fs.read_dir(&_dir.path().join("trash")).unwrap();
        assert_eq!(trashed.len(), 1);
    }

    // --- M6 race simulations -------------------------------------------
    use crate::fs::{DirEntry, FileBytes, Metadata, WriteReport};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Simulates a racer creating the target between create_file's
    /// existence check and its write.
    struct RacingCreateFs {
        inner: LocalFs,
        raced: AtomicBool,
    }
    impl RacingCreateFs {
        fn race_once(&self, path: &Path) {
            if !self.raced.swap(true, Ordering::SeqCst) {
                let _ = self
                    .inner
                    .write_atomic(path, b"racer", WriteOptions::default());
            }
        }
    }
    impl FileSystem for RacingCreateFs {
        fn read(&self, path: &Path, max: usize) -> super::ScodeResult<FileBytes> {
            self.inner.read(path, max)
        }
        fn write_atomic(
            &self,
            path: &Path,
            bytes: &[u8],
            opts: WriteOptions,
        ) -> super::ScodeResult<WriteReport> {
            self.race_once(path);
            self.inner.write_atomic(path, bytes, opts)
        }
        fn create_new(
            &self,
            path: &Path,
            bytes: &[u8],
            opts: WriteOptions,
        ) -> super::ScodeResult<WriteReport> {
            self.race_once(path);
            self.inner.create_new(path, bytes, opts)
        }
        fn metadata(&self, path: &Path) -> super::ScodeResult<Metadata> {
            self.inner.metadata(path)
        }
        fn read_dir(&self, path: &Path) -> super::ScodeResult<Vec<DirEntry>> {
            self.inner.read_dir(path)
        }
        fn create_dir_all(&self, path: &Path) -> super::ScodeResult<()> {
            self.inner.create_dir_all(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> super::ScodeResult<()> {
            self.inner.rename(from, to)
        }
        fn remove(&self, path: &Path, trash: bool) -> super::ScodeResult<()> {
            self.inner.remove(path, trash)
        }
    }

    #[test]
    fn create_file_race_does_not_overwrite_racer() {
        // M6: a file created between the check and the write must
        // survive; create_file must report Conflict instead.
        let (_dir, inner, root) = setup("ops-race-create");
        let fs = RacingCreateFs {
            inner,
            raced: AtomicBool::new(false),
        };
        let path = root.join("new.txt");
        let result = create_file(&fs, &path);
        assert!(
            result.is_err(),
            "create_file reported Ok despite racing creator"
        );
        assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"racer");
    }

    /// Lies that the folder is empty on read_dir, simulating the
    /// emptiness check racing a file added immediately afterwards.
    struct LyingReadDirFs {
        inner: LocalFs,
        folder: PathBuf,
    }
    impl FileSystem for LyingReadDirFs {
        fn remove_dir(&self, path: &Path) -> super::ScodeResult<()> {
            self.inner.remove_dir(path)
        }
        fn read(&self, path: &Path, max: usize) -> super::ScodeResult<FileBytes> {
            self.inner.read(path, max)
        }
        fn write_atomic(
            &self,
            path: &Path,
            bytes: &[u8],
            opts: WriteOptions,
        ) -> super::ScodeResult<WriteReport> {
            self.inner.write_atomic(path, bytes, opts)
        }
        fn metadata(&self, path: &Path) -> super::ScodeResult<Metadata> {
            self.inner.metadata(path)
        }
        fn read_dir(&self, path: &Path) -> super::ScodeResult<Vec<DirEntry>> {
            if path == self.folder {
                Ok(Vec::new())
            } else {
                self.inner.read_dir(path)
            }
        }
        fn create_dir_all(&self, path: &Path) -> super::ScodeResult<()> {
            self.inner.create_dir_all(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> super::ScodeResult<()> {
            self.inner.rename(from, to)
        }
        fn remove(&self, path: &Path, trash: bool) -> super::ScodeResult<()> {
            self.inner.remove(path, trash)
        }
    }

    #[test]
    fn rollback_race_does_not_delete_racer_file() {
        // M6: rollback must never recursively delete a folder that
        // gained a file after the optimistic create.
        let (_dir, inner, root) = setup("ops-race-rollback");
        let folder = root.join("sub");
        let fs = LyingReadDirFs {
            inner,
            folder: folder.clone(),
        };
        let mut op = create_folder_optimistic(&fs, &folder).unwrap();
        std::fs::write(folder.join("keep.txt"), b"data").unwrap();
        let result = rollback(&fs, &mut op);
        assert!(result.is_err(), "rollback reported Ok");
        assert!(
            folder.join("keep.txt").exists(),
            "rollback deleted the racer file"
        );
    }

    #[test]
    fn rollback_nonempty_folder_retry_after_emptying_succeeds_w9l2() {
        // W9 LOW-2: a refused rollback (folder kept) must not mark
        // the token rolled back; a retry after emptying must work.
        let (_dir, fs, root) = setup("ops-rollback-retry");
        let folder = root.join("sub");
        let mut op = create_folder_optimistic(&fs, &folder).unwrap();
        std::fs::write(folder.join("keep.txt"), b"data").unwrap();
        let err = rollback(&fs, &mut op).unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict);
        assert!(!op.rolled_back, "refused rollback marked rolled_back");
        std::fs::remove_file(folder.join("keep.txt")).unwrap();
        rollback(&fs, &mut op).unwrap();
        assert!(
            !folder.exists(),
            "retry rollback did not remove emptied folder"
        );
    }

    /// Lies in `metadata` once armed (simulates TOCTOU between a
    /// metadata check and the remove in file rollback).
    struct LyingMetadataFs {
        inner: LocalFs,
        armed: AtomicBool,
    }
    impl FileSystem for LyingMetadataFs {
        fn read(&self, path: &Path, max: usize) -> super::ScodeResult<FileBytes> {
            self.inner.read(path, max)
        }
        fn write_atomic(
            &self,
            path: &Path,
            bytes: &[u8],
            opts: WriteOptions,
        ) -> super::ScodeResult<WriteReport> {
            self.inner.write_atomic(path, bytes, opts)
        }
        fn metadata(&self, path: &Path) -> super::ScodeResult<Metadata> {
            if self.armed.load(Ordering::SeqCst) {
                Ok(Metadata {
                    len: 1,
                    is_dir: false,
                    is_file: true,
                    is_symlink: false,
                    modified: None,
                    mode: None,
                    dev: None,
                    ino: None,
                    created: None,
                })
            } else {
                self.inner.metadata(path)
            }
        }
        fn read_dir(&self, path: &Path) -> super::ScodeResult<Vec<DirEntry>> {
            self.inner.read_dir(path)
        }
        fn create_dir_all(&self, path: &Path) -> super::ScodeResult<()> {
            self.inner.create_dir_all(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> super::ScodeResult<()> {
            self.inner.rename(from, to)
        }
        fn remove(&self, path: &Path, trash: bool) -> super::ScodeResult<()> {
            self.inner.remove(path, trash)
        }
    }

    #[test]
    fn rollback_file_already_gone_is_ok_w9l2() {
        // W9 LOW-2: file rollback must not metadata-check then
        // remove; a file deleted meanwhile rolls back cleanly.
        let (_dir, inner, root) = setup("ops-rollback-gone");
        let fs = LyingMetadataFs {
            inner,
            armed: AtomicBool::new(false),
        };
        let path = root.join("new.txt");
        let mut op = create_file_optimistic(&fs, &path).unwrap();
        std::fs::remove_file(&path).unwrap();
        fs.armed.store(true, Ordering::SeqCst);
        rollback(&fs, &mut op).unwrap();
        assert!(op.rolled_back);
    }

    #[test]
    fn rollback_file_replaced_after_create_keeps_replacement_w12l9() {
        // W11 LOW-9: contents written externally after the
        // optimistic create must not be deleted by rollback.
        let (_dir, fs, root) = setup("ops-rollback-replaced-file");
        let path = root.join("new.txt");
        let mut op = create_file_optimistic(&fs, &path).unwrap();
        std::fs::write(&path, b"precious").unwrap();
        let err = rollback(&fs, &mut op).unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict, "{err:?}");
        assert!(!op.rolled_back, "refused rollback marked rolled_back");
        assert_eq!(std::fs::read(&path).unwrap(), b"precious");
    }

    #[cfg(unix)]
    #[test]
    fn rollback_dir_replaced_after_create_keeps_replacement_w12l9() {
        // W11 LOW-9: a directory removed and recreated (new inode)
        // after the optimistic create is not ours to delete.
        let (_dir, fs, root) = setup("ops-rollback-replaced-dir");
        let folder = root.join("sub");
        let mut op = create_folder_optimistic(&fs, &folder).unwrap();
        // Replace the directory with one created while the
        // original still existed (guaranteed distinct inode;
        // a bare remove+recreate may reuse the freed inode).
        let sibling = root.join("sub.new");
        std::fs::create_dir(&sibling).unwrap();
        std::fs::remove_dir(&folder).unwrap();
        std::fs::rename(&sibling, &folder).unwrap();
        let err = rollback(&fs, &mut op).unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict, "{err:?}");
        assert!(folder.exists(), "rollback deleted the replacement dir");
    }

    #[test]
    fn delete_folder_refuses_project_root_without_confirm_w13() {
        let (_dir, fs, root) = setup("ops-delete-folder");
        let folder = root.join("sub");
        std::fs::create_dir_all(folder.join("inner")).unwrap();
        std::fs::write(folder.join("inner").join("keep.txt"), b"x").unwrap();
        let err = delete_folder(&fs, &root, &root, false).unwrap_err();
        assert_eq!(err.code, ErrorCode::Permission);
        // Recursive trash of a subfolder inside the root.
        delete_folder(&fs, &root, &folder, false).unwrap();
        assert!(!folder.exists());
        // Project root with explicit confirm moves to trash.
        delete_folder(&fs, &root, &root, true).unwrap();
        assert!(!root.exists());
    }
}
