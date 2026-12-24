//! Local file service (090 §2): chunked capped reads, atomic writes
//! (temp file in the same directory, fsync policy, rename), and a
//! fault-injecting wrapper for crash-safety tests.
//!
//! Write policy rationale follows `rust-embedded-storage`: a write is
//! acknowledged only after the durability barrier named in
//! [`WriteOptions`] succeeds — file fsync before the rename is the
//! commit point for the bytes, the directory fsync after the rename
//! is the commit point for the name. The target is never truncated
//! before the new bytes are durable on the temp file.

use crate::storage::StoragePaths;
use parking_lot::Mutex;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

/// Read chunk size: 1 MiB (090 §2 requires chunked 1–4 MB reads).
pub const READ_CHUNK_BYTES: usize = 1024 * 1024;

/// Bytes of a file's head and tail that a bounded move scan compares
/// before it reads the whole file.
pub const IDENTITY_EDGE_BYTES: usize = 64 * 1024;

/// Incremental FNV-1a 64-bit: [`hash_bytes`] fed chunk by chunk, so a
/// reader can stop between chunks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fnv1a64(u64);

impl Fnv1a64 {
    /// The FNV-1a 64 offset basis.
    #[must_use]
    pub const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    /// Folds `bytes` into the hash.
    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    /// The hash of everything written so far.
    #[must_use]
    pub const fn finish(self) -> u64 {
        self.0
    }
}

impl Default for Fnv1a64 {
    fn default() -> Self {
        Self::new()
    }
}

/// FNV-1a 64-bit hash of `bytes` (deterministic, dependency-free).
/// Used for disk-content identity in save/conflict and backup naming.
#[must_use]
pub fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash = Fnv1a64::new();
    hash.write(bytes);
    hash.finish()
}

/// Head and tail identity of `bytes`: [`hash_bytes`] of the first and of
/// the last [`IDENTITY_EDGE_BYTES`] bytes, both of the whole content
/// when it is not longer than that.
#[must_use]
pub fn edge_hashes(bytes: &[u8]) -> (u64, u64) {
    if bytes.len() <= IDENTITY_EDGE_BYTES {
        let whole = hash_bytes(bytes);
        (whole, whole)
    } else {
        (
            hash_bytes(&bytes[..IDENTITY_EDGE_BYTES]),
            hash_bytes(&bytes[bytes.len() - IDENTITY_EDGE_BYTES..]),
        )
    }
}

/// Maps an `io::Error` plus path/op into a stable [`ScodeError`]
/// whose message carries path, OS error text and raw OS code.
pub(crate) fn io_error(path: &Path, op: &str, error: &io::Error) -> ScodeError {
    use io::ErrorKind;
    let (code, retryable) = match error.kind() {
        ErrorKind::NotFound => (ErrorCode::NotFound, false),
        ErrorKind::PermissionDenied => (ErrorCode::Permission, false),
        ErrorKind::AlreadyExists => (ErrorCode::Conflict, false),
        ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted => {
            (ErrorCode::Io, true)
        }
        _ => (ErrorCode::Io, false),
    };
    let raw = match error.raw_os_error() {
        Some(code) => format!(" (os error {code})"),
        None => String::new(),
    };
    ScodeError::new(code, format!("{op} {}: {error}{raw}", path.display()))
        .with_retryable(retryable)
        .with_source(path.display().to_string())
}

/// Bytes read from a file (capped by the caller's `max`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileBytes {
    /// The file content.
    pub bytes: Vec<u8>,
}

impl FileBytes {
    /// Creates from a byte vector.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// Content length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether the content is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Content as a slice.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    /// Consumes into the inner vector.
    #[must_use]
    pub fn into_vec(self) -> Vec<u8> {
        self.bytes
    }
}

impl From<Vec<u8>> for FileBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }
}

/// Durability barrier for [`LocalFs::write_atomic`] (per write, not
/// per database — the storage skill's durability ladder).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FsyncPolicy {
    /// Fsync the temp file before rename, then fsync the directory
    /// after rename. The default: bytes and name both durable.
    #[default]
    FileDir,
    /// Fsync the temp file before rename only. The name survives a
    /// process crash but may not survive power loss on all filesystems.
    FileOnly,
    /// No fsync. Fastest; neither bytes nor name are durable until
    /// the OS flushes — suitable only for throwaway/cache files.
    None,
}

/// Options for an atomic write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteOptions {
    /// Fsync policy for this write.
    pub fsync: FsyncPolicy,
}

impl WriteOptions {
    /// Options with an explicit fsync policy.
    #[must_use]
    pub const fn new(fsync: FsyncPolicy) -> Self {
        Self { fsync }
    }
}

/// Report of a successful atomic write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteReport {
    /// Path written.
    pub path: PathBuf,
    /// Bytes written.
    pub bytes_written: u64,
    /// [`hash_bytes`] of the bytes written.
    pub hash: u64,
    /// Modification time after the write, when available.
    pub modified: Option<SystemTime>,
}

/// File metadata snapshot (our own type, not `std::fs::Metadata`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metadata {
    /// Length in bytes (0 for directories).
    pub len: u64,
    /// Whether this is a directory.
    pub is_dir: bool,
    /// Whether this is a regular file.
    pub is_file: bool,
    /// Whether the path itself is a symbolic link (metadata follows links).
    pub is_symlink: bool,
    /// Last modification time, when the platform provides one.
    pub modified: Option<SystemTime>,
    /// Unix permission bits (`mode & 0o7777`), when available.
    pub mode: Option<u32>,
    /// Device containing the file (unix st_dev); None where the
    /// platform does not expose it.
    pub dev: Option<u64>,
    /// Inode number (unix st_ino); None where unavailable.
    pub ino: Option<u64>,
    /// Birth (creation) time where the filesystem provides it
    /// (statx btime on Linux).
    pub created: Option<SystemTime>,
}

/// One directory entry (our own type, not `std::fs::DirEntry`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    /// Full path (`parent.join(file_name)`).
    pub path: PathBuf,
    /// Bare file name.
    pub file_name: OsString,
    /// Whether the entry is a directory (does not follow links).
    pub is_dir: bool,
    /// Whether the entry is a regular file (does not follow links).
    pub is_file: bool,
    /// Whether the entry is a symbolic link.
    pub is_symlink: bool,
}

/// Result of [`FileSystem::read_dir_bounded`]: at most `max_entries`
/// entries in directory order (unsorted), and whether more were present.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundedDirListing {
    /// The entries read before the bound was reached.
    pub entries: Vec<DirEntry>,
    /// True when the directory holds more entries than were returned.
    pub truncated: bool,
}

/// File service (090 §2, exact signatures). All fallible operations
/// return [`ScodeResult`] with stable codes; no operation panics on
/// user-supplied paths or sizes.
pub trait FileSystem: Send + Sync {
    /// Reads `path` in 1 MiB chunks; fails with `E_UNSUPPORTED`
    /// ("too large") once the content exceeds `max` bytes.
    fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes>;
    /// Reads at most `len` bytes of `path` starting at `offset` (fewer
    /// when the file ends first, empty past the end). The default reads
    /// `offset + len` bytes through [`Self::read`] and slices (foreign
    /// implementations); [`LocalFs`] seeks and reads only the range.
    fn read_range(&self, path: &Path, offset: u64, len: usize) -> ScodeResult<Vec<u8>> {
        let end = usize::try_from(offset.saturating_add(len as u64)).unwrap_or(usize::MAX);
        let bytes = self.read(path, end)?;
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        Ok(bytes.as_slice()[start..].to_vec())
    }
    /// Atomically replaces `path` with `bytes` (temp file in the same
    /// directory, fsync per `opts`, then rename). Never truncates the
    /// target first; preserves permissions of an existing target.
    fn write_atomic(
        &self,
        path: &Path,
        bytes: &[u8],
        opts: WriteOptions,
    ) -> ScodeResult<WriteReport>;
    /// Atomically creates `path` with `bytes`, failing with
    /// `E_CONFLICT` when anything already exists there — a racing
    /// creator's file is never overwritten (W7 M6). The default
    /// impl is check-then-write (best effort for foreign impls);
    /// [`LocalFs`] overrides it with an exclusive-create path.
    fn create_new(
        &self,
        path: &Path,
        bytes: &[u8],
        opts: WriteOptions,
    ) -> ScodeResult<WriteReport> {
        if self.metadata(path).is_ok() {
            return Err(ScodeError::conflict(format!(
                "create_new {}: already exists",
                path.display()
            )));
        }
        self.write_atomic(path, bytes, opts)
    }
    /// Metadata for `path` (follows symlinks).
    fn metadata(&self, path: &Path) -> ScodeResult<Metadata>;
    /// Directory listing sorted by path; does not follow links.
    fn read_dir(&self, path: &Path) -> ScodeResult<Vec<DirEntry>>;
    /// Visits directory entries in filesystem order without sorting or
    /// materialising the whole listing; does not follow links. The default
    /// delegates to [`Self::read_dir`] for foreign implementations.
    fn visit_dir(
        &self,
        path: &Path,
        visitor: &mut dyn FnMut(DirEntry) -> ScodeResult<()>,
    ) -> ScodeResult<()> {
        for entry in self.read_dir(path)? {
            visitor(entry)?;
        }
        Ok(())
    }
    /// Visits bare names and directory flags in filesystem order without
    /// allocating full paths; the default delegates to [`Self::visit_dir`].
    fn visit_dir_names(
        &self,
        path: &Path,
        visitor: &mut dyn FnMut(std::ffi::OsString, bool) -> ScodeResult<()>,
    ) -> ScodeResult<()> {
        self.visit_dir(path, &mut |entry| {
            let is_dir = entry.is_dir;
            visitor(entry.file_name, is_dir)
        })
    }
    /// Directory listing of at most `max_entries` entries, unsorted,
    /// stopping at the bound instead of materialising the whole
    /// directory; `truncated` reports that more entries were present.
    /// The default materialises via [`Self::read_dir`] (foreign
    /// implementations); [`LocalFs`] stops while iterating.
    fn read_dir_bounded(&self, path: &Path, max_entries: usize) -> ScodeResult<BoundedDirListing> {
        let mut entries = self.read_dir(path)?;
        let truncated = entries.len() > max_entries;
        entries.truncate(max_entries);
        Ok(BoundedDirListing { entries, truncated })
    }
    /// Creates `path` and parents.
    fn create_dir_all(&self, path: &Path) -> ScodeResult<()>;
    /// Removes `path` only when it is an empty directory — never
    /// recursively (W7 M6: a check-then-`remove_dir_all` rollback
    /// could delete files added in between). The default impl is
    /// check-then-remove (best effort); [`LocalFs`] overrides it
    /// with the platform `rmdir`, which fails atomically when the
    /// directory is non-empty.
    fn remove_dir(&self, path: &Path) -> ScodeResult<()> {
        match self.read_dir(path) {
            Ok(entries) if entries.is_empty() => self.remove(path, false),
            Ok(_) => Err(ScodeError::conflict(format!(
                "remove_dir {}: directory not empty",
                path.display()
            ))),
            Err(e) => Err(e),
        }
    }
    /// Renames `from` to `to` (same-filesystem rename).
    fn rename(&self, from: &Path, to: &Path) -> ScodeResult<()>;
    /// Removes `path`; with `trash = true` moves it into the per-user
    /// trash directory under a timestamped name (v1 headless trash,
    /// no OS trash crate), otherwise deletes permanently (files and
    /// symlink targets' links; directories recursively).
    fn remove(&self, path: &Path, trash: bool) -> ScodeResult<()>;
}

/// Step names for fault injection into the atomic-write sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultStep {
    /// Before the temp file is created.
    BeforeWrite,
    /// After bytes are written to the temp file, before fsync.
    AfterTempWrite,
    /// After the file fsync (or its logical point when policy is None).
    AfterFsync,
    /// After permissions are set, before the rename.
    BeforeRename,
    /// After the rename: the write is committed; an error returned
    /// here reports a committed write whose caller must reconcile
    /// via metadata/hash. There is no rollback past this point.
    AfterRename,
}

/// What an armed fault does when its step is reached.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FaultAction {
    /// Return an `E_IO` error (and clean up the temp file, except
    /// past `AfterRename` where nothing remains to clean).
    #[default]
    Fail,
    /// Abort the process like `kill -9` (test support only): no
    /// cleanup runs, so a `.scode-tmp-*` file may be left behind.
    Abort,
}

/// [`LocalFs`] on the local disk. Headless "trash" is a directory
/// (`<storage>/trash/` by default, overridable for tests).
#[derive(Clone, Debug)]
pub struct LocalFs {
    trash_root: PathBuf,
}

impl Default for LocalFs {
    fn default() -> Self {
        Self::new()
    }
}

/// Best-effort removal of a reserved trash placeholder.
fn cleanup_trash_placeholder(candidate: &Path, is_dir: bool) {
    if is_dir {
        let _ = fs::remove_dir_all(candidate);
    } else {
        let _ = fs::remove_file(candidate);
    }
}

/// Reserves a trash candidate name exclusively (W7 M6): creates
/// an empty placeholder file/dir with create-new semantics, so a
/// pre-existing or racing trash entry is never overwritten by
/// the rename that follows. `EEXIST` maps to `E_CONFLICT`.
fn reserve_trash_candidate(candidate: &Path, is_dir: bool) -> ScodeResult<()> {
    let result = if is_dir {
        fs::create_dir(candidate)
    } else {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(candidate)
            .map(|_| ())
    };
    result.map_err(|e| io_error(candidate, "remove (trash)", &e))
}

impl LocalFs {
    /// Local fs with trash at the default storage root
    /// (`$XDG_DATA_HOME/scode/trash` or `$HOME/.local/share/scode/trash`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            trash_root: StoragePaths::default_root().join("trash"),
        }
    }

    /// Local fs with an explicit trash directory.
    #[must_use]
    pub fn with_trash_root(trash_root: impl Into<PathBuf>) -> Self {
        Self {
            trash_root: trash_root.into(),
        }
    }

    /// Local fs whose trash is `<root>/trash`.
    #[must_use]
    pub fn with_storage_root(root: impl Into<PathBuf>) -> Self {
        Self {
            trash_root: root.into().join("trash"),
        }
    }

    /// The trash directory.
    #[must_use]
    pub fn trash_root(&self) -> &Path {
        &self.trash_root
    }

    fn move_to_trash(&self, path: &Path) -> ScodeResult<()> {
        // Existence check first so a missing source is E_NOT_FOUND
        // with this path, not a trash-dir error.
        let src_md =
            fs::symlink_metadata(path).map_err(|e| io_error(path, "remove (trash)", &e))?;
        let src_is_dir = src_md.is_dir();
        fs::create_dir_all(&self.trash_root)
            .map_err(|e| io_error(&self.trash_root, "create trash dir", &e))?;
        let base = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "item".to_string());
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        for _ in 0..64 {
            let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = self.trash_root.join(format!("{stamp}-{counter}-{base}"));
            // M6: reserve the name exclusively before renaming, so
            // an existing/racing candidate can never be overwritten.
            match reserve_trash_candidate(&candidate, src_is_dir) {
                Ok(()) => {}
                Err(e) if e.code == ErrorCode::Conflict => continue,
                Err(e) => return Err(e),
            }
            match fs::rename(path, &candidate) {
                Ok(()) => return Ok(()),
                Err(e) if e.raw_os_error() == Some(18) => {
                    return trash_cross_device(path, &candidate, src_is_dir);
                }
                Err(e) => {
                    cleanup_trash_placeholder(&candidate, src_is_dir);
                    return Err(io_error(path, "remove (trash)", &e));
                }
            }
        }
        Err(ScodeError::new(
            ErrorCode::Io,
            format!(
                "remove (trash) {}: could not allocate a trash name in {}",
                path.display(),
                self.trash_root.display()
            ),
        ))
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Cross-device (EXDEV) trash move: copy into the reserved
/// placeholder, then remove the source. A failed copy removes the
/// partial placeholder; once the copy is complete it is kept even
/// when removing the source fails partway.
fn trash_cross_device(path: &Path, candidate: &Path, is_dir: bool) -> ScodeResult<()> {
    let mut copied = false;
    match fallback_move(path, candidate, &mut copied) {
        Ok(()) => Ok(()),
        Err(e) => {
            // why: the finished copy is the only intact copy of data the failed source removal may have partly deleted, so it stays in the trash.
            if !copied {
                cleanup_trash_placeholder(candidate, is_dir);
            }
            Err(e)
        }
    }
}

fn fallback_move(from: &Path, to: &Path, copied: &mut bool) -> ScodeResult<()> {
    let md = fs::symlink_metadata(from).map_err(|e| io_error(from, "move to trash", &e))?;
    if md.file_type().is_symlink() {
        return Err(ScodeError::new(
            ErrorCode::Unsupported,
            format!(
                "move to trash {}: cross-device move of a symlink is unsupported",
                from.display()
            ),
        ));
    }
    if md.is_dir() {
        copy_dir_recursive(from, to)?;
        *copied = true;
        fs::remove_dir_all(from).map_err(|e| io_error(from, "move to trash", &e))?;
    } else {
        fs::copy(from, to).map_err(|e| io_error(from, "move to trash", &e))?;
        *copied = true;
        fs::remove_file(from).map_err(|e| io_error(from, "move to trash", &e))?;
    }
    Ok(())
}

fn copy_dir_recursive(from: &Path, to: &Path) -> ScodeResult<()> {
    fs::create_dir_all(to).map_err(|e| io_error(to, "move to trash", &e))?;
    let entries = fs::read_dir(from).map_err(|e| io_error(from, "move to trash", &e))?;
    for entry in entries {
        let entry = entry.map_err(|e| io_error(from, "move to trash", &e))?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let ft = entry
            .file_type()
            .map_err(|e| io_error(&src, "move to trash", &e))?;
        if ft.is_dir() {
            copy_dir_recursive(&src, &dst)?;
        } else if ft.is_file() {
            fs::copy(&src, &dst).map_err(|e| io_error(&src, "move to trash", &e))?;
        } else {
            return Err(ScodeError::new(
                ErrorCode::Unsupported,
                format!(
                    "move to trash {}: cross-device move of a special file is unsupported",
                    src.display()
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn mode_of(metadata: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    Some(metadata.mode() & 0o7777)
}

#[cfg(not(unix))]
fn mode_of(_metadata: &fs::Metadata) -> Option<u32> {
    None
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> ScodeResult<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|e| io_error(path, "set permissions", &e))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> ScodeResult<()> {
    Ok(())
}

/// Opens the temp file for an atomic write: owner-only (`0o600`) on
/// unix, so its content is never readable by other users while it is
/// being written; the final mode is applied before the rename.
fn open_temp_exclusive(candidate: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(candidate)
}

/// Mode a plain `create_new` would give a new file in `parent`
/// (`0o666 & ~umask`, read from a probe entry removed at once).
#[cfg(unix)]
fn default_file_mode(parent: &Path, path: &Path) -> ScodeResult<u32> {
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let probe = parent.join(format!(".scode-tmp-probe-{}-{counter}", std::process::id()));
    let probed = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .and_then(|handle| handle.metadata())
        .map_err(|e| io_error(path, "write_atomic (mode probe)", &e));
    let _ = fs::remove_file(&probe);
    let md = probed?;
    Ok(mode_of(&md).unwrap_or(0o644))
}

#[cfg(not(unix))]
fn default_file_mode(_parent: &Path, _path: &Path) -> ScodeResult<u32> {
    Ok(0o644)
}

/// The mode the temp file must carry before it replaces `target`:
/// the target's own when it exists, else what a new file gets there.
fn final_temp_mode(target: &Path, parent: &Path, preserved_mode: Option<u32>) -> ScodeResult<u32> {
    match preserved_mode {
        Some(mode) => Ok(mode),
        None => default_file_mode(parent, target),
    }
}

/// Creates a fresh temp file in `parent` (exclusive create).
fn create_temp_file(
    parent: &Path,
    display_name: &str,
    path: &Path,
) -> ScodeResult<(PathBuf, File)> {
    for _ in 0..64 {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".scode-tmp-{}-{counter}-{display_name}",
            std::process::id()
        ));
        match open_temp_exclusive(&candidate) {
            Ok(opened) => return Ok((candidate, opened)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_error(path, "create_new (temp)", &e)),
        }
    }
    Err(ScodeError::new(
        ErrorCode::Io,
        format!(
            "create_new {}: could not allocate a temp file in {}",
            path.display(),
            parent.display()
        ),
    ))
}

/// Canonical parent + file name for an exclusive create (the
/// final component must not exist; races are caught by the
/// hard-link step in `create_new`).
fn resolve_create_target(path: &Path) -> ScodeResult<PathBuf> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let parent_path: &Path = match parent {
        Some(p) => p,
        None => Path::new("."),
    };
    let canonical_parent =
        fs::canonicalize(parent_path).map_err(|e| io_error(path, "create_new", &e))?;
    let name = path.file_name().ok_or_else(|| {
        ScodeError::new(
            ErrorCode::Unsupported,
            format!("create_new {}: path has no file name", path.display()),
        )
    })?;
    Ok(canonical_parent.join(name))
}

/// Resolves the file an atomic write should replace: the canonical
/// target when it exists (so writing through a symlink updates its
/// target and the link survives), else canonical parent + file name.
/// A dangling symlink resolves through its link text (W7 L2):
/// writing creates the target file and the link survives.
fn resolve_write_target(path: &Path) -> ScodeResult<PathBuf> {
    resolve_write_target_at(path, 0)
}

fn resolve_write_target_at(path: &Path, depth: usize) -> ScodeResult<PathBuf> {
    if depth > 40 {
        return Err(ScodeError::new(
            ErrorCode::Io,
            format!("write_atomic {}: too many symlink levels", path.display()),
        ));
    }
    match fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() {
                match fs::canonicalize(path) {
                    Ok(canonical) => Ok(canonical),
                    Err(_) => {
                        let link =
                            fs::read_link(path).map_err(|e| io_error(path, "write_atomic", &e))?;
                        let resolved = if link.is_absolute() {
                            link
                        } else {
                            let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
                            let parent_path: &Path = match parent {
                                Some(p) => p,
                                None => Path::new("."),
                            };
                            parent_path.join(link)
                        };
                        resolve_write_target_at(&resolved, depth + 1)
                    }
                }
            } else {
                fs::canonicalize(path).map_err(|e| io_error(path, "write_atomic", &e))
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
            let parent_path: &Path = match parent {
                Some(p) => p,
                None => Path::new("."),
            };
            let canonical_parent =
                fs::canonicalize(parent_path).map_err(|e| io_error(path, "write_atomic", &e))?;
            let name = path.file_name().ok_or_else(|| {
                ScodeError::new(
                    ErrorCode::Unsupported,
                    format!("write_atomic {}: path has no file name", path.display()),
                )
            })?;
            Ok(canonical_parent.join(name))
        }
        Err(e) => Err(io_error(path, "write_atomic", &e)),
    }
}

fn cleanup_temp(temp: &Path) {
    let _ = fs::remove_file(temp);
}

/// Shared atomic-write sequence used by [`LocalFs`] (no-op hook) and
/// [`FaultInjectingFs`] (fault hook). The hook is called at every
/// [`FaultStep`]; returning `Err` aborts the write and removes the
/// temp file, except at `AfterRename` where the write is committed.
fn write_atomic_impl(
    path: &Path,
    bytes: &[u8],
    opts: WriteOptions,
    hook: &dyn Fn(FaultStep) -> ScodeResult<()>,
) -> ScodeResult<WriteReport> {
    hook(FaultStep::BeforeWrite)?;
    let target = resolve_write_target(path)?;
    let parent = target.parent().ok_or_else(|| {
        ScodeError::new(
            ErrorCode::Unsupported,
            format!(
                "write_atomic {}: path has no parent directory",
                path.display()
            ),
        )
    })?;
    let preserved_mode = fs::metadata(&target).ok().and_then(|md| mode_of(&md));
    let display_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "file".to_string());
    let mut temp: Option<PathBuf> = None;
    let mut file: Option<File> = None;
    for _ in 0..64 {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".scode-tmp-{}-{counter}-{display_name}",
            std::process::id()
        ));
        match open_temp_exclusive(&candidate) {
            Ok(opened) => {
                temp = Some(candidate);
                file = Some(opened);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_error(path, "write_atomic (temp)", &e)),
        }
    }
    let temp_path = match temp {
        Some(p) => p,
        None => {
            return Err(ScodeError::new(
                ErrorCode::Io,
                format!(
                    "write_atomic {}: could not allocate a temp file in {}",
                    path.display(),
                    parent.display()
                ),
            ));
        }
    };
    let result: ScodeResult<()> = (|| {
        let mut handle = match file {
            Some(f) => f,
            None => {
                return Err(ScodeError::internal(
                    "write_atomic: temp file handle missing",
                ));
            }
        };
        handle
            .write_all(bytes)
            .map_err(|e| io_error(path, "write_atomic (temp write)", &e))?;
        hook(FaultStep::AfterTempWrite)?;
        if opts.fsync != FsyncPolicy::None {
            handle
                .flush()
                .map_err(|e| io_error(path, "write_atomic (flush)", &e))?;
            handle
                .sync_all()
                .map_err(|e| io_error(path, "write_atomic (fsync file)", &e))?;
        }
        hook(FaultStep::AfterFsync)?;
        drop(handle);
        set_mode(
            &temp_path,
            final_temp_mode(&target, parent, preserved_mode)?,
        )?;
        hook(FaultStep::BeforeRename)?;
        fs::rename(&temp_path, &target).map_err(|e| io_error(path, "write_atomic (rename)", &e))?;
        hook(FaultStep::AfterRename)?;
        if opts.fsync == FsyncPolicy::FileDir {
            let dir =
                File::open(parent).map_err(|e| io_error(parent, "write_atomic (open dir)", &e))?;
            dir.sync_all()
                .map_err(|e| io_error(parent, "write_atomic (fsync dir)", &e))?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        cleanup_temp(&temp_path);
        return Err(error);
    }
    let modified = fs::metadata(&target).ok().and_then(|md| md.modified().ok());
    Ok(WriteReport {
        path: target,
        bytes_written: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        hash: hash_bytes(bytes),
        modified,
    })
}

fn metadata_of(md: &fs::Metadata) -> Metadata {
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt;
        (Some(md.dev()), Some(md.ino()))
    };
    #[cfg(not(unix))]
    let (dev, ino) = (None, None);
    Metadata {
        len: md.len(),
        is_dir: md.is_dir(),
        is_file: md.is_file(),
        is_symlink: md.file_type().is_symlink(),
        modified: md.modified().ok(),
        mode: mode_of(md),
        dev,
        ino,
        created: md.created().ok(),
    }
}

/// Opens `path` for reading without ever blocking and refuses
/// anything but a regular file with `E_UNSUPPORTED`: a FIFO, socket
/// or device would otherwise hang the caller for as long as no
/// writer, reader or driver shows up (`O_NONBLOCK` makes the open
/// return at once, `fstat` tells the kind before any byte is read).
fn open_regular(path: &Path) -> ScodeResult<File> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, fstat, open};
        let fd = open(
            path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(|e| io_error(path, "read", &std::io::Error::from(e)))?;
        let stat = fstat(&fd).map_err(|e| io_error(path, "read", &std::io::Error::from(e)))?;
        if !rustix::fs::FileType::from_raw_mode(stat.st_mode).is_file() {
            return Err(ScodeError::new(
                ErrorCode::Unsupported,
                format!("read {}: not a regular file", path.display()),
            ));
        }
        return Ok(File::from(fd));
    }
    #[cfg(not(unix))]
    {
        let handle = File::open(path).map_err(|e| io_error(path, "read", &e))?;
        let md = handle.metadata().map_err(|e| io_error(path, "read", &e))?;
        if !md.is_file() {
            return Err(ScodeError::new(
                ErrorCode::Unsupported,
                format!("read {}: not a regular file", path.display()),
            ));
        }
        Ok(handle)
    }
}

impl FileSystem for LocalFs {
    fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
        let mut handle = open_regular(path)?;
        // #6 size-aware buffering: reserve for the file length (bounded
        // by max + one chunk) and read straight into the vector's spare
        // capacity in 1 MiB chunks. The old path allocated a zeroed
        // 1 MiB chunk and memcpy'd every byte a second time.
        let file_len = handle.metadata().map(|m| m.len()).ok();
        let chunk_size = match file_len {
            Some(len) if len < READ_CHUNK_BYTES as u64 => usize::try_from(len).unwrap_or(0).max(1),
            _ => READ_CHUNK_BYTES,
        };
        let reserve = match file_len {
            Some(len) => usize::try_from(len)
                .unwrap_or(usize::MAX)
                .saturating_add(chunk_size)
                .min(max.saturating_add(chunk_size)),
            None => 0,
        };
        let mut out: Vec<u8> = Vec::with_capacity(reserve);
        loop {
            let start = out.len();
            out.resize(start.saturating_add(chunk_size), 0);
            match handle.read(&mut out[start..]) {
                Ok(0) => {
                    out.truncate(start);
                    break;
                }
                Ok(n) => {
                    out.truncate(start.saturating_add(n));
                    if out.len() > max {
                        return Err(ScodeError::new(
                            ErrorCode::Unsupported,
                            format!(
                                "read {}: file too large: exceeds max {max} bytes (at least {} bytes)",
                                path.display(),
                                out.len()
                            ),
                        )
                        .with_source(path.display().to_string()));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                    out.truncate(start);
                }
                Err(e) => return Err(io_error(path, "read", &e)),
            }
        }
        Ok(FileBytes::new(out))
    }

    fn read_range(&self, path: &Path, offset: u64, len: usize) -> ScodeResult<Vec<u8>> {
        let mut handle = open_regular(path)?;
        handle
            .seek(io::SeekFrom::Start(offset))
            .map_err(|e| io_error(path, "seek", &e))?;
        let mut out: Vec<u8> = Vec::with_capacity(len.min(READ_CHUNK_BYTES));
        while out.len() < len {
            let want = (len - out.len()).min(READ_CHUNK_BYTES);
            let start = out.len();
            out.resize(start + want, 0);
            match handle.read(&mut out[start..]) {
                Ok(0) => {
                    out.truncate(start);
                    break;
                }
                Ok(n) => out.truncate(start + n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => out.truncate(start),
                Err(e) => return Err(io_error(path, "read", &e)),
            }
        }
        Ok(out)
    }

    fn write_atomic(
        &self,
        path: &Path,
        bytes: &[u8],
        opts: WriteOptions,
    ) -> ScodeResult<WriteReport> {
        write_atomic_impl(path, bytes, opts, &|_| Ok(()))
    }

    fn create_new(
        &self,
        path: &Path,
        bytes: &[u8],
        opts: WriteOptions,
    ) -> ScodeResult<WriteReport> {
        // Any existing entry (including a dangling symlink) counts.
        if fs::symlink_metadata(path).is_ok() {
            return Err(ScodeError::conflict(format!(
                "create_new {}: already exists",
                path.display()
            )));
        }
        let target = resolve_create_target(path)?;
        let parent = target.parent().ok_or_else(|| {
            ScodeError::new(
                ErrorCode::Unsupported,
                format!(
                    "create_new {}: path has no parent directory",
                    path.display()
                ),
            )
        })?;
        let display_name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "file".to_string());
        let (temp_path, opened) = create_temp_file(parent, &display_name, path)?;
        let mut file: Option<File> = Some(opened);
        let result: ScodeResult<()> = (|| {
            let mut handle = match file.take() {
                Some(f) => f,
                None => return Err(ScodeError::internal("create_new: temp handle missing")),
            };
            handle
                .write_all(bytes)
                .map_err(|e| io_error(path, "create_new (temp write)", &e))?;
            if opts.fsync != FsyncPolicy::None {
                handle
                    .flush()
                    .map_err(|e| io_error(path, "create_new (flush)", &e))?;
                handle
                    .sync_all()
                    .map_err(|e| io_error(path, "create_new (fsync file)", &e))?;
            }
            drop(handle);
            set_mode(&temp_path, final_temp_mode(&target, parent, None)?)?;
            // Hard-link into place: fails atomically with EEXIST if
            // a racer created the target after the check above.
            match fs::hard_link(&temp_path, &target) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(ScodeError::conflict(
                    format!("create_new {}: already exists", path.display()),
                )),
                Err(e) => Err(io_error(path, "create_new (link)", &e)),
            }
        })();
        cleanup_temp(&temp_path);
        result?;
        if opts.fsync == FsyncPolicy::FileDir {
            let dir =
                File::open(parent).map_err(|e| io_error(parent, "create_new (open dir)", &e))?;
            dir.sync_all()
                .map_err(|e| io_error(parent, "create_new (fsync dir)", &e))?;
        }
        let modified = fs::metadata(&target).ok().and_then(|md| md.modified().ok());
        Ok(WriteReport {
            path: target,
            bytes_written: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            hash: hash_bytes(bytes),
            modified,
        })
    }

    fn metadata(&self, path: &Path) -> ScodeResult<Metadata> {
        // W9 LOW-5: a dangling symlink fails `fs::metadata` with
        // NotFound; fall back to `symlink_metadata` so the link
        // itself is reported (is_symlink below) instead of erroring.
        let md = match fs::metadata(path) {
            Ok(md) => md,
            // W12 LOW-5: a symlink loop fails with ELOOP (raw OS
            // error 40 on Unix; the std ErrorKind::FilesystemLoop
            // variant is still unstable upstream). Fall back to
            // the link itself exactly like the dangling case.
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    || (cfg!(unix) && e.raw_os_error() == Some(40)) =>
            {
                match fs::symlink_metadata(path) {
                    Ok(md) if md.file_type().is_symlink() => md,
                    _ => return Err(io_error(path, "metadata", &e)),
                }
            }
            Err(e) => return Err(io_error(path, "metadata", &e)),
        };
        // L1: the flag describes the link itself (symlink_metadata),
        // while len/is_dir/is_file follow the link (fs::metadata).
        let is_symlink = fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        let mut out = metadata_of(&md);
        out.is_symlink = is_symlink;
        Ok(out)
    }

    fn read_dir(&self, path: &Path) -> ScodeResult<Vec<DirEntry>> {
        let reader = fs::read_dir(path).map_err(|e| io_error(path, "read_dir", &e))?;
        let mut entries = Vec::new();
        for entry in reader {
            let entry = entry.map_err(|e| io_error(path, "read_dir", &e))?;
            let ft = entry
                .file_type()
                .map_err(|e| io_error(&entry.path(), "read_dir", &e))?;
            entries.push(DirEntry {
                path: entry.path(),
                file_name: entry.file_name(),
                is_dir: ft.is_dir(),
                is_file: ft.is_file(),
                is_symlink: ft.is_symlink(),
            });
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }

    fn visit_dir(
        &self,
        path: &Path,
        visitor: &mut dyn FnMut(DirEntry) -> ScodeResult<()>,
    ) -> ScodeResult<()> {
        let reader = fs::read_dir(path).map_err(|e| io_error(path, "read_dir", &e))?;
        for entry in reader {
            let entry = entry.map_err(|e| io_error(path, "read_dir", &e))?;
            let ft = entry
                .file_type()
                .map_err(|e| io_error(&entry.path(), "read_dir", &e))?;
            visitor(DirEntry {
                path: entry.path(),
                file_name: entry.file_name(),
                is_dir: ft.is_dir(),
                is_file: ft.is_file(),
                is_symlink: ft.is_symlink(),
            })?;
        }
        Ok(())
    }

    fn visit_dir_names(
        &self,
        path: &Path,
        visitor: &mut dyn FnMut(std::ffi::OsString, bool) -> ScodeResult<()>,
    ) -> ScodeResult<()> {
        let reader = fs::read_dir(path).map_err(|e| io_error(path, "read_dir", &e))?;
        for entry in reader {
            let entry = entry.map_err(|e| io_error(path, "read_dir", &e))?;
            let ft = entry
                .file_type()
                .map_err(|e| io_error(&entry.path(), "read_dir", &e))?;
            visitor(entry.file_name(), ft.is_dir())?;
        }
        Ok(())
    }

    fn read_dir_bounded(&self, path: &Path, max_entries: usize) -> ScodeResult<BoundedDirListing> {
        let reader = fs::read_dir(path).map_err(|e| io_error(path, "read_dir", &e))?;
        let mut entries = Vec::new();
        for entry in reader {
            if entries.len() == max_entries {
                return Ok(BoundedDirListing {
                    entries,
                    truncated: true,
                });
            }
            let entry = entry.map_err(|e| io_error(path, "read_dir", &e))?;
            let ft = entry
                .file_type()
                .map_err(|e| io_error(&entry.path(), "read_dir", &e))?;
            entries.push(DirEntry {
                path: entry.path(),
                file_name: entry.file_name(),
                is_dir: ft.is_dir(),
                is_file: ft.is_file(),
                is_symlink: ft.is_symlink(),
            });
        }
        Ok(BoundedDirListing {
            entries,
            truncated: false,
        })
    }

    fn create_dir_all(&self, path: &Path) -> ScodeResult<()> {
        fs::create_dir_all(path).map_err(|e| io_error(path, "create_dir_all", &e))
    }

    fn remove_dir(&self, path: &Path) -> ScodeResult<()> {
        // Platform rmdir: fails atomically when non-empty (M6).
        fs::remove_dir(path).map_err(|e| io_error(path, "remove_dir", &e))
    }

    fn rename(&self, from: &Path, to: &Path) -> ScodeResult<()> {
        fs::rename(from, to).map_err(|e| io_error(from, "rename", &e))
    }

    fn remove(&self, path: &Path, trash: bool) -> ScodeResult<()> {
        if trash {
            return self.move_to_trash(path);
        }
        let md = fs::symlink_metadata(path).map_err(|e| io_error(path, "remove", &e))?;
        if md.is_dir() {
            fs::remove_dir_all(path).map_err(|e| io_error(path, "remove", &e))
        } else {
            fs::remove_file(path).map_err(|e| io_error(path, "remove", &e))
        }
    }
}

/// Test-support [`FileSystem`] wrapper: delegates everything to an
/// inner [`LocalFs`] except `write_atomic`, which fails (or aborts
/// the process) when the armed [`FaultStep`] is reached.
pub struct FaultInjectingFs {
    inner: LocalFs,
    armed: Mutex<Option<(FaultStep, FaultAction)>>,
}

impl FaultInjectingFs {
    /// Wrapper armed to fail at `step` until disarmed/re-armed.
    #[must_use]
    pub fn failing(inner: LocalFs, step: FaultStep) -> Self {
        Self {
            inner,
            armed: Mutex::new(Some((step, FaultAction::Fail))),
        }
    }

    /// Wrapper armed to abort the process at `step` (kill -9 analogue).
    #[must_use]
    pub fn aborting(inner: LocalFs, step: FaultStep) -> Self {
        Self {
            inner,
            armed: Mutex::new(Some((step, FaultAction::Abort))),
        }
    }

    /// Wrapper with no fault armed.
    #[must_use]
    pub fn disarmed(inner: LocalFs) -> Self {
        Self {
            inner,
            armed: Mutex::new(None),
        }
    }

    /// The wrapped filesystem.
    #[must_use]
    pub fn inner(&self) -> &LocalFs {
        &self.inner
    }

    /// Arms or disarms the fault (`None` disarms).
    pub fn arm(&self, step: Option<FaultStep>, action: FaultAction) {
        *self.armed.lock() = step.map(|s| (s, action));
    }

    /// Arms/disarms a failing fault at `step`.
    pub fn set_step(&self, step: Option<FaultStep>) {
        self.arm(step, FaultAction::Fail);
    }
}

impl FileSystem for FaultInjectingFs {
    fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
        self.inner.read(path, max)
    }

    fn write_atomic(
        &self,
        path: &Path,
        bytes: &[u8],
        opts: WriteOptions,
    ) -> ScodeResult<WriteReport> {
        let display = path.display().to_string();
        write_atomic_impl(path, bytes, opts, &|step| {
            let armed = *self.armed.lock();
            match armed {
                Some((armed_step, action)) if armed_step == step => match action {
                    FaultAction::Fail => Err(ScodeError::new(
                        ErrorCode::Io,
                        format!("injected fault at {step:?} writing {display}"),
                    )
                    .with_source(display.clone())),
                    FaultAction::Abort => {
                        std::process::abort();
                    }
                },
                _ => Ok(()),
            }
        })
    }

    fn metadata(&self, path: &Path) -> ScodeResult<Metadata> {
        self.inner.metadata(path)
    }

    fn read_dir(&self, path: &Path) -> ScodeResult<Vec<DirEntry>> {
        self.inner.read_dir(path)
    }

    fn visit_dir(
        &self,
        path: &Path,
        visitor: &mut dyn FnMut(DirEntry) -> ScodeResult<()>,
    ) -> ScodeResult<()> {
        self.inner.visit_dir(path, visitor)
    }

    fn visit_dir_names(
        &self,
        path: &Path,
        visitor: &mut dyn FnMut(std::ffi::OsString, bool) -> ScodeResult<()>,
    ) -> ScodeResult<()> {
        self.inner.visit_dir_names(path, visitor)
    }

    fn read_dir_bounded(&self, path: &Path, max_entries: usize) -> ScodeResult<BoundedDirListing> {
        self.inner.read_dir_bounded(path, max_entries)
    }

    fn create_dir_all(&self, path: &Path) -> ScodeResult<()> {
        self.inner.create_dir_all(path)
    }

    fn create_new(
        &self,
        path: &Path,
        bytes: &[u8],
        opts: WriteOptions,
    ) -> ScodeResult<WriteReport> {
        self.inner.create_new(path, bytes, opts)
    }

    fn remove_dir(&self, path: &Path) -> ScodeResult<()> {
        self.inner.remove_dir(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> ScodeResult<()> {
        self.inner.rename(from, to)
    }

    fn remove(&self, path: &Path, trash: bool) -> ScodeResult<()> {
        self.inner.remove(path, trash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDir;
    use std::process::Command;

    fn local(dir: &TestDir) -> LocalFs {
        LocalFs::with_trash_root(dir.path().join("trash"))
    }

    #[test]
    fn write_read_roundtrip_and_replace() {
        let dir = TestDir::new("fs-write");
        let fs = local(&dir);
        let path = dir.path().join("a.txt");
        let report = fs
            .write_atomic(&path, b"hello", WriteOptions::default())
            .unwrap();
        assert_eq!(report.bytes_written, 5);
        assert_eq!(report.hash, hash_bytes(b"hello"));
        assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"hello");
        fs.write_atomic(&path, b"bye!", WriteOptions::default())
            .unwrap();
        assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"bye!");
        let md = fs.metadata(&path).unwrap();
        assert!(md.is_file);
        assert_eq!(md.len, 4);
        // No stray temp files after success.
        let names: Vec<String> = fs
            .read_dir(dir.path())
            .unwrap()
            .into_iter()
            .map(|e| e.file_name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.txt".to_string()]);
    }

    #[test]
    fn read_dir_bounded_stops_at_the_bound_without_materialising_the_rest() {
        let dir = TestDir::new("fs-bounded");
        let fs = local(&dir);
        for i in 0..5 {
            fs.write_atomic(
                &dir.path().join(format!("f{i}.txt")),
                b"x",
                WriteOptions::default(),
            )
            .unwrap();
        }
        let full = fs.read_dir_bounded(dir.path(), 5).unwrap();
        assert_eq!((full.entries.len(), full.truncated), (5, false));
        let cut = fs.read_dir_bounded(dir.path(), 3).unwrap();
        assert_eq!((cut.entries.len(), cut.truncated), (3, true));
        let mut names: Vec<String> = cut
            .entries
            .iter()
            .map(|e| e.file_name.to_string_lossy().into_owned())
            .collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 3, "three distinct entries: {names:?}");
        assert!(
            names
                .iter()
                .all(|n| (0..5).any(|i| n == &format!("f{i}.txt"))),
            "{names:?}"
        );
        let none = fs.read_dir_bounded(dir.path(), 0).unwrap();
        assert_eq!((none.entries.len(), none.truncated), (0, true));
        let missing = fs
            .read_dir_bounded(&dir.path().join("nope"), 3)
            .unwrap_err();
        assert_eq!(missing.code, ErrorCode::NotFound);
    }

    #[test]
    fn read_too_large_is_unsupported_and_exact_max_ok() {
        let dir = TestDir::new("fs-read");
        let fs = local(&dir);
        let path = dir.path().join("big.bin");
        fs.write_atomic(&path, b"0123456789", WriteOptions::default())
            .unwrap();
        let err = fs.read(&path, 4).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert!(err.message.contains("too large"), "{err}");
        assert!(err.message.contains("max 4"), "{err}");
        assert_eq!(fs.read(&path, 10).unwrap().len(), 10);
        let missing = fs.read(&dir.path().join("nope"), 10).unwrap_err();
        assert_eq!(missing.code, ErrorCode::NotFound);
        assert!(missing.message.contains("nope"), "{missing}");
    }

    #[test]
    fn dirs_rename_and_remove() {
        let dir = TestDir::new("fs-dirs");
        let fs = local(&dir);
        let sub = dir.path().join("sub/deep");
        fs.create_dir_all(&sub).unwrap();
        let file = sub.join("f.txt");
        fs.write_atomic(&file, b"x", WriteOptions::default())
            .unwrap();
        let moved = sub.join("g.txt");
        fs.rename(&file, &moved).unwrap();
        assert_eq!(fs.read(&moved, 10).unwrap().as_slice(), b"x");
        fs.remove(&moved, false).unwrap();
        assert_eq!(fs.metadata(&moved).unwrap_err().code, ErrorCode::NotFound);
        let entries = fs.read_dir(&sub).unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn remove_trash_moves_with_timestamped_name() {
        let dir = TestDir::new("fs-trash");
        let fs = local(&dir);
        let path = dir.path().join("gone.txt");
        fs.write_atomic(&path, b"data", WriteOptions::default())
            .unwrap();
        fs.remove(&path, true).unwrap();
        assert!(fs.metadata(&path).is_err());
        let trashed = fs.read_dir(&dir.path().join("trash")).unwrap();
        assert_eq!(trashed.len(), 1);
        let name = trashed[0].file_name.to_string_lossy().into_owned();
        assert!(name.ends_with("-gone.txt"), "{name}");
        assert_eq!(fs.read(&trashed[0].path, 100).unwrap().as_slice(), b"data");
    }

    #[cfg(unix)]
    #[test]
    fn write_preserves_permissions() {
        let dir = TestDir::new("fs-mode");
        let fs = local(&dir);
        let path = dir.path().join("mode.txt");
        fs.write_atomic(&path, b"a", WriteOptions::default())
            .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        }
        fs.write_atomic(&path, b"b", WriteOptions::default())
            .unwrap();
        assert_eq!(fs.metadata(&path).unwrap().mode, Some(0o640));
    }

    #[test]
    fn fault_steps_preserve_original_and_clean_temp() {
        for step in [
            FaultStep::BeforeWrite,
            FaultStep::AfterTempWrite,
            FaultStep::AfterFsync,
            FaultStep::BeforeRename,
        ] {
            let dir = TestDir::new("fs-fault");
            let path = dir.path().join("doc.txt");
            let good = local(&dir);
            good.write_atomic(&path, b"old-bytes", WriteOptions::default())
                .unwrap();
            let faulty = FaultInjectingFs::failing(local(&dir), step);
            let err = faulty
                .write_atomic(&path, b"new-bytes", WriteOptions::default())
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::Io, "{step:?}");
            assert_eq!(
                good.read(&path, 100).unwrap().as_slice(),
                b"old-bytes",
                "{step:?}"
            );
            for entry in good.read_dir(dir.path()).unwrap() {
                let name = entry.file_name.to_string_lossy();
                assert!(!name.starts_with(".scode-tmp-"), "{step:?} stray {name}");
            }
        }
    }

    #[test]
    fn fault_after_rename_is_committed() {
        // Point of no return: the rename already replaced the target,
        // so the error reports a committed write (documented).
        let dir = TestDir::new("fs-fault-after");
        let path = dir.path().join("doc.txt");
        let good = local(&dir);
        good.write_atomic(&path, b"old", WriteOptions::default())
            .unwrap();
        let faulty = FaultInjectingFs::failing(local(&dir), FaultStep::AfterRename);
        let err = faulty
            .write_atomic(&path, b"new", WriteOptions::default())
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Io);
        assert_eq!(good.read(&path, 100).unwrap().as_slice(), b"new");
        for entry in good.read_dir(dir.path()).unwrap() {
            assert!(!entry.file_name.to_string_lossy().starts_with(".scode-tmp-"));
        }
    }

    #[test]
    fn fault_disarm_then_write_succeeds() {
        let dir = TestDir::new("fs-fault-disarm");
        let path = dir.path().join("doc.txt");
        let faulty = FaultInjectingFs::failing(local(&dir), FaultStep::BeforeWrite);
        faulty.set_step(None);
        faulty
            .write_atomic(&path, b"ok", WriteOptions::default())
            .unwrap();
        assert_eq!(local(&dir).read(&path, 10).unwrap().as_slice(), b"ok");
    }

    #[cfg(unix)]
    #[test]
    fn write_through_symlink_updates_target_keeps_link() {
        let dir = TestDir::new("fs-symlink");
        let fs = local(&dir);
        let target = dir.path().join("real.txt");
        fs.write_atomic(&target, b"old", WriteOptions::default())
            .unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        fs.write_atomic(&link, b"new", WriteOptions::default())
            .unwrap();
        assert_eq!(fs.read(&target, 10).unwrap().as_slice(), b"new");
        let md = std::fs::symlink_metadata(&link).unwrap();
        assert!(md.file_type().is_symlink());
        assert_eq!(std::fs::read_link(&link).unwrap(), target);
    }

    #[test]
    fn fault_child_aborts_after_temp_write() {
        // Child mode: env points at the fixture dir; abort mid-write.
        if let Some(dir_text) = std::env::var_os("SCODE_WS_FAULT_CHILD_DIR") {
            let dir = PathBuf::from(dir_text);
            let fs = FaultInjectingFs::aborting(
                LocalFs::with_trash_root(dir.join("trash")),
                FaultStep::AfterTempWrite,
            );
            let _ = fs.write_atomic(
                &dir.join("doc.txt"),
                b"new-bytes-that-never-commit",
                WriteOptions::default(),
            );
            std::process::exit(2);
        }
        // Parent mode: spawn this test binary as the child.
        let dir = TestDir::new("fs-abort-child");
        let path = dir.path().join("doc.txt");
        let fs = local(&dir);
        fs.write_atomic(&path, b"old-bytes", WriteOptions::default())
            .unwrap();
        let exe = std::env::current_exe().unwrap();
        let output = Command::new(exe)
            .args([
                "fault_child_aborts_after_temp_write",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("SCODE_WS_FAULT_CHILD_DIR", dir.path())
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "child should abort; stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        // kill -9 analogue: original intact, only a .scode-tmp-* stray.
        assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"old-bytes");
        let strays: Vec<String> = fs
            .read_dir(dir.path())
            .unwrap()
            .into_iter()
            .map(|e| e.file_name.to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".scode-tmp-"))
            .collect();
        assert_eq!(strays.len(), 1, "expected one documented stray temp");
    }

    #[cfg(unix)]
    #[test]
    fn metadata_reports_symlink_flag() {
        // L1: Metadata.is_symlink describes the link itself.
        let dir = TestDir::new("fs-meta-symlink");
        let fs = local(&dir);
        let target = dir.path().join("real.txt");
        fs.write_atomic(&target, b"x", WriteOptions::default())
            .unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let md = fs.metadata(&link).unwrap();
        assert!(md.is_symlink, "{md:?}");
        assert!(md.is_file, "{md:?}");
    }

    #[cfg(unix)]
    #[test]
    fn metadata_dangling_symlink_reports_is_symlink_w9l5() {
        // W9 LOW-5: metadata on a dangling symlink reports the
        // link itself instead of failing NotFound.
        let dir = TestDir::new("fs-meta-dangling");
        let fs = local(&dir);
        let link = dir.path().join("dangling.txt");
        std::os::unix::fs::symlink(dir.path().join("missing.txt"), &link).unwrap();
        let md = fs.metadata(&link).unwrap();
        assert!(md.is_symlink, "{md:?}");
        assert!(!md.is_file, "{md:?}");
    }

    #[cfg(unix)]
    #[test]
    fn metadata_symlink_loop_reports_is_symlink_w12l5() {
        // W11 LOW-5: a symlink loop fails fs::metadata with ELOOP;
        // the link itself must still be reported.
        let dir = TestDir::new("fs-meta-loop");
        let fs = local(&dir);
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        std::os::unix::fs::symlink(&b, &a).unwrap();
        std::os::unix::fs::symlink(&a, &b).unwrap();
        let md = fs.metadata(&a).unwrap();
        assert!(md.is_symlink, "{md:?}");
        assert!(!md.is_file, "{md:?}");
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_through_dangling_symlink_creates_target() {
        // L2: writing through a dangling symlink creates its target.
        let dir = TestDir::new("fs-dangling");
        let fs = local(&dir);
        let target = dir.path().join("created.txt");
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        fs.write_atomic(&link, b"data", WriteOptions::default())
            .unwrap();
        assert_eq!(fs.read(&target, 100).unwrap().as_slice(), b"data");
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[cfg(unix)]
    #[test]
    fn metadata_identity_preserved_by_rename_differs_after_recreate_w20l4() {
        // W20-L4: (dev, ino, created) is the identity scode-app
        // snapshots for unpaired-rename pairing. A rename
        // preserves it; a delete+create does not (inode reuse
        // on this fs still gets a new birth time).
        let dir = TestDir::new("fs-meta-identity-w20l4");
        let fs = local(&dir);
        let a = dir.path().join("a.txt");
        fs.write_atomic(&a, b"same", WriteOptions::default())
            .unwrap();
        let before = fs.metadata(&a).unwrap();
        assert!(before.dev.is_some() && before.ino.is_some(), "{before:?}");
        let b = dir.path().join("b.txt");
        fs.rename(&a, &b).unwrap();
        let renamed = fs.metadata(&b).unwrap();
        assert_eq!(
            (renamed.dev, renamed.ino, renamed.created),
            (before.dev, before.ino, before.created),
            "rename must preserve file identity"
        );
        let c = dir.path().join("c.txt");
        // Birth-time granularity on this fs is one tick
        // (~4ms observed): a recreate inside the same tick as
        // the original creation can report an identical
        // (dev, ino, created) when the inode is reused. Wait
        // out one tick so the recreate-differs assert below
        // measures a genuinely later file. (The app-level
        // L4 snapshot is taken at open, well before any
        // delete+create it must vet; see W21-fix-app notes
        // for the residual same-tick trade-off.)
        std::thread::sleep(std::time::Duration::from_millis(25));
        fs.remove(&b, false).unwrap();
        fs.write_atomic(&c, b"same", WriteOptions::default())
            .unwrap();
        let recreated = fs.metadata(&c).unwrap();
        assert_ne!(
            (recreated.dev, recreated.ino, recreated.created),
            (before.dev, before.ino, before.created),
            "delete+create with identical bytes must not reuse the full identity"
        );
        if before.created.is_some() {
            assert_ne!(
                recreated.created, before.created,
                "birth time must differ after recreate"
            );
        }
    }
    #[cfg(unix)]
    #[test]
    fn m1_read_of_a_fifo_does_not_hang_and_is_unsupported() {
        let dir = TestDir::new("fs-fifo");
        let fs = local(&dir);
        let fifo = dir.path().join("pipe");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            0,
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader_fs = fs.clone();
        let reader_fifo = fifo.clone();
        std::thread::spawn(move || {
            tx.send(reader_fs.read(&reader_fifo, 16).map(|b| b.len()))
                .unwrap();
        });
        let result = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("read of a FIFO hung");
        let err = result.unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported, "{err}");
        assert!(fs.metadata(&fifo).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn low_temp_file_is_owner_only_while_written_and_final_mode_matches_a_plain_create() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TestDir::new("fs-temp-mode");
        let fs = local(&dir);
        let parent = dir.path();
        let expected = {
            let probe = parent.join("probe.txt");
            std::fs::write(&probe, b"x").unwrap();
            let mode = std::fs::metadata(&probe).unwrap().permissions().mode() & 0o7777;
            std::fs::remove_file(&probe).unwrap();
            mode
        };
        let temp = parent.join(".scode-tmp-unit");
        let _handle = open_temp_exclusive(&temp).unwrap();
        let temp_mode = std::fs::metadata(&temp).unwrap().permissions().mode() & 0o7777;
        std::fs::remove_file(&temp).unwrap();
        assert_eq!(
            temp_mode, 0o600,
            "temp file readable by others while written"
        );
        let fresh = parent.join("new.txt");
        fs.write_atomic(&fresh, b"x", WriteOptions::default())
            .unwrap();
        assert_eq!(
            std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o7777,
            expected,
            "a new file must keep the mode a plain create gives it"
        );
        std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o640)).unwrap();
        fs.write_atomic(&fresh, b"y", WriteOptions::default())
            .unwrap();
        assert_eq!(
            std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o7777,
            0o640
        );
        let created = parent.join("created.txt");
        fs.create_new(&created, b"z", WriteOptions::default())
            .unwrap();
        assert_eq!(
            std::fs::metadata(&created).unwrap().permissions().mode() & 0o7777,
            expected
        );
    }

    #[cfg(unix)]
    #[test]
    fn m7_cross_device_trash_keeps_the_finished_copy_when_source_removal_fails() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TestDir::new("fs-trash-xdev-partial");
        let fs = local(&dir);
        let src = dir.path().join("folder");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("sub/data.txt"), b"precious").unwrap();
        std::fs::create_dir_all(dir.path().join("trash")).unwrap();
        let candidate = dir.path().join("trash").join("copy");
        reserve_trash_candidate(&candidate, true).unwrap();
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = trash_cross_device(&src, &candidate, true);
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(result.is_err(), "{result:?}");
        assert_eq!(
            std::fs::read(candidate.join("sub/data.txt")).unwrap(),
            b"precious",
            "the finished trash copy was deleted"
        );
    }

    #[test]
    fn trash_name_reservation_never_overwrites_existing() {
        // M6: reserving an existing trash name fails and leaves the
        // pre-existing entry untouched; a free name reserves empty.
        let dir = TestDir::new("fs-trash-reserve");
        let candidate = dir.path().join("item");
        std::fs::write(&candidate, b"precious").unwrap();
        let err = reserve_trash_candidate(&candidate, false).unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict);
        assert_eq!(std::fs::read(&candidate).unwrap(), b"precious");
        std::fs::remove_file(&candidate).unwrap();
        reserve_trash_candidate(&candidate, false).unwrap();
        assert_eq!(std::fs::read(&candidate).unwrap(), b"");
    }

    #[test]
    fn remove_trash_moves_directory() {
        let dir = TestDir::new("fs-trash-dir");
        let fs = local(&dir);
        let folder = dir.path().join("folder");
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("sub/f.txt"), b"data").unwrap();
        fs.remove(&folder, true).unwrap();
        assert!(!folder.exists());
        let trashed = fs.read_dir(&dir.path().join("trash")).unwrap();
        assert_eq!(trashed.len(), 1);
        assert!(trashed[0].path.join("sub/f.txt").exists());
    }
}
