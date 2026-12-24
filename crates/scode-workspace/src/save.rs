//! Save/conflict state machine (090 §6), mirroring
//! `specs/tla/SaveWatch.tla` action for action (TLC green at
//! MaxRev=4): `Type` → [`DocFileState::type_edit`], `Save` →
//! [`DocFileState::save`], `ExternalWriteDirty`/`ExternalWriteClean` →
//! [`DocFileState::external_write`], `KeepMine` →
//! [`DocFileState::keep_mine`], `Reload` → [`DocFileState::reload`],
//! `Deleted` → [`DocFileState::deleted_on_disk`] (W12 LOW-6: the
//! spec gained the `deleted` variable/action and the
//! `conflict \/ deleted` KeepMine/Reload guards).
//!
//! Invariants are checked exactly as written in the spec:
//! `SavedNotAhead` (`saved_rev <= buf_rev`), `ConflictVisible`
//! (`disk_rev != base_rev /\ dirty /\ ~consented => conflict`) and
//! `NoUnconsentedOverwrite` (`last_overwrote => last_consented`).
//! [`DocFileState::assert_invariants`] returns `E_INTERNAL` naming
//! the violated invariant instead of panicking (public inputs must
//! never panic). Two fields extend the TLA state for the real disk
//! (`disk_mtime`, `disk_hash`, plus `disk_rev`/`deleted` bookkeeping
//! the spec keeps implicit): a save rejected while a conflict is
//! visible, and a deletion observed while dirty, both keep the
//! user's bytes safe — the banner model of 090 §6.

use crate::fs::{FileBytes, FileSystem, WriteOptions, WriteReport, hash_bytes};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What the UI should show for this document's disk state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictView {
    /// No visible conflict: a clean external change has already
    /// been reloaded, or the user chose KeepMine (banner clears).
    Clean,
    /// File changed on disk while the buffer is dirty.
    ChangedOnDisk,
    /// File was deleted on disk (Save as…/Close in the UI).
    DeletedOnDisk,
}

/// Per-document save state (090 §6 state plus SaveWatch bookkeeping).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocFileState {
    /// File path (original spelling, for display).
    pub path: PathBuf,
    /// Buffer revision (`bufRev`): advances on every [`Self::type_edit`].
    pub mirror_rev: u64,
    /// Revision last written to disk (`savedRev`).
    pub saved_rev: u64,
    /// Disk revision (`diskRev`): advances on every save and every
    /// observed external write.
    pub disk_rev: u64,
    /// Disk revision the buffer is based on (`baseRev`).
    pub base_rev: u64,
    /// Whether the buffer differs from the saved revision; kept in
    /// sync with `mirror_rev != saved_rev` by every action.
    pub dirty: bool,
    /// Whether a conflict banner is visible.
    pub conflict: bool,
    /// Whether the user consented to overwrite the external change
    /// (KeepMine) and has not saved since.
    pub consented: bool,
    /// Whether the last successful save overwrote an external change.
    pub last_overwrote: bool,
    /// Whether that save was consented.
    pub last_consented: bool,
    /// Whether the file was observed deleted on disk.
    pub deleted: bool,
    /// Mtime of the file when last read/saved/observed.
    pub disk_mtime: Option<SystemTime>,
    /// [`crate::fs::hash_bytes`] of the content when last
    /// read/saved/observed (0 = never observed).
    pub disk_hash: u64,
    /// Length in bytes of the content when last read/saved/observed;
    /// `None` when that observation recorded no length.
    pub disk_len: Option<u64>,
    /// [`crate::fs::edge_hashes`] of the content when last
    /// read/saved/observed: the head and tail identities a bounded move
    /// scan compares before reading a whole file. `(0, 0)` = unknown.
    pub disk_edges: (u64, u64),
    /// The document was opened with no file behind it (a new unsaved
    /// buffer): a missing file is expected, not a deletion, until the
    /// first save. Cleared by every successful save and reload.
    pub never_existed: bool,
}

/// Upper bound read by [`DocFileState::verify_disk`] when no length
/// was ever observed: one byte past the application's largest document.
pub const MAX_VERIFY_BYTES: usize = 512 * 1024 * 1024 + 1;

impl DocFileState {
    /// Fresh state for a newly opened file: all revisions 0, clean.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            mirror_rev: 0,
            saved_rev: 0,
            disk_rev: 0,
            base_rev: 0,
            dirty: false,
            conflict: false,
            consented: false,
            last_overwrote: false,
            last_consented: false,
            deleted: false,
            disk_mtime: None,
            disk_hash: 0,
            disk_len: None,
            disk_edges: (0, 0),
            never_existed: false,
        }
    }

    /// State for a new document that has never been written to `path`.
    #[must_use]
    pub fn never_existed(path: impl Into<PathBuf>) -> Self {
        Self {
            never_existed: true,
            ..Self::new(path)
        }
    }

    /// State for a file just read from disk with `disk_hash`/`mtime`
    /// (head/tail identity unknown).
    #[must_use]
    pub fn from_disk(
        path: impl Into<PathBuf>,
        disk_hash: u64,
        disk_mtime: Option<SystemTime>,
    ) -> Self {
        Self {
            disk_hash,
            disk_mtime,
            ..Self::new(path)
        }
    }

    /// [`Self::from_disk`] with the head/tail identity of the same bytes
    /// ([`crate::fs::edge_hashes`]).
    #[must_use]
    pub fn from_disk_with_edges(
        path: impl Into<PathBuf>,
        disk_hash: u64,
        disk_edges: (u64, u64),
        disk_mtime: Option<SystemTime>,
    ) -> Self {
        Self {
            disk_edges,
            ..Self::from_disk(path, disk_hash, disk_mtime)
        }
    }

    /// Records the head/tail identity of the content `disk_hash` was
    /// computed from (callers that took the hash from somewhere else).
    pub fn set_disk_edges(&mut self, disk_edges: (u64, u64)) {
        self.disk_edges = disk_edges;
    }

    fn sync_dirty(&mut self) {
        self.dirty = self.mirror_rev != self.saved_rev;
    }

    /// Whether the buffer is dirty (`mirror_rev != saved_rev`).
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.mirror_rev != self.saved_rev
    }

    /// TLA `Type`: one buffer edit. Saturates at `u64::MAX` instead
    /// of overflowing (resync long before that bound in practice).
    pub fn type_edit(&mut self) {
        self.mirror_rev = self.mirror_rev.saturating_add(1);
        self.sync_dirty();
    }

    /// Alias for [`Self::type_edit`] named after the TLA action
    /// (`Type` is a Rust keyword, so the action name lives here).
    pub fn type_action(&mut self) {
        self.type_edit();
    }

    /// Reads the current disk bytes (every save, dirty or not) and
    /// compares them with the last observed identity. `Ok(None)` means
    /// nothing is on disk and nothing is expected (a document whose
    /// file never existed). A changed, replaced or deleted file raises
    /// a visible conflict on this state and returns `E_CONFLICT`
    /// without writing: the watcher may have missed the change. A
    /// recorded KeepMine (`consented`) accepts whatever is on disk.
    /// Other read errors are returned unchanged.
    pub fn verify_disk(&mut self, fs: &dyn FileSystem) -> ScodeResult<Option<FileBytes>> {
        let max = match self.disk_len {
            Some(len) => usize::try_from(len.saturating_add(1)).unwrap_or(usize::MAX),
            None => MAX_VERIFY_BYTES,
        };
        let bytes = match fs.read(&self.path, max) {
            Ok(bytes) => Some(bytes),
            Err(e)
                if e.code == ErrorCode::NotFound
                    && (self.never_existed || (self.deleted && self.consented)) =>
            {
                return Ok(None);
            }
            Err(e) if e.code == ErrorCode::NotFound => {
                let was_deleted = self.deleted;
                self.deleted_on_disk();
                if !was_deleted {
                    self.consented = false;
                }
                return Err(ScodeError::conflict(format!(
                    "save {}: file was deleted on disk; choose KeepMine (or Reload) before saving",
                    self.path.display()
                )));
            }
            // Too large to be the bytes this document was synced with
            // (after KeepMine the overwrite is consented regardless).
            Err(e) if e.code == ErrorCode::Unsupported && self.consented => return Ok(None),
            Err(e) if e.code == ErrorCode::Unsupported => {
                self.raise_disk_mismatch(None);
                return Err(ScodeError::conflict(format!(
                    "save {}: file changed on disk; resolve the conflict \
                     (KeepMine or Reload) before saving",
                    self.path.display()
                )));
            }
            Err(e) => return Err(e),
        };
        let bytes = bytes.unwrap_or_default();
        let hash = hash_bytes(bytes.as_slice());
        if hash != self.disk_hash && !self.consented {
            self.raise_disk_mismatch(Some(&bytes));
            return Err(ScodeError::conflict(format!(
                "save {}: file changed on disk; resolve the conflict \
                 (KeepMine or Reload) before saving",
                self.path.display()
            )));
        }
        Ok(Some(bytes))
    }

    fn raise_disk_mismatch(&mut self, bytes: Option<&FileBytes>) {
        self.disk_rev = self.disk_rev.saturating_add(1);
        self.conflict = true;
        self.consented = false;
        self.deleted = false;
        if let Some(bytes) = bytes {
            self.disk_hash = hash_bytes(bytes.as_slice());
            self.disk_len = Some(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
            self.disk_edges = crate::fs::edge_hashes(bytes.as_slice());
        }
    }

    /// TLA `Save`: verify the disk ([`Self::verify_disk`]), then
    /// atomically write `bytes` via `fs`. Refused with
    /// `E_CONFLICT` while a conflict is visible (the TLA guard
    /// `~conflict`); KeepMine first. On success records
    /// `last_overwrote = disk_rev != base_rev` and
    /// `last_consented = consented` exactly as the spec, advances
    /// `disk_rev`/`base_rev`, clears conflict+consent, marks clean.
    /// A failed write changes no revision state.
    pub fn save(&mut self, fs: &dyn FileSystem, bytes: &[u8]) -> ScodeResult<WriteReport> {
        let disk = self.verify_disk(fs)?;
        self.save_verified(fs, bytes, disk.as_ref())
    }

    /// [`Self::save`] for a caller that already ran
    /// [`Self::verify_disk`] on this state with no state change in
    /// between; `disk` is what it read.
    pub fn save_verified(
        &mut self,
        fs: &dyn FileSystem,
        bytes: &[u8],
        disk: Option<&FileBytes>,
    ) -> ScodeResult<WriteReport> {
        let _ = disk;
        if self.conflict {
            return Err(ScodeError::conflict(format!(
                "save {}: file changed on disk; resolve the conflict \
                 (KeepMine or Reload) before saving",
                self.path.display()
            )));
        }
        // M7: a deletion observed on disk must not be undone by a
        // silent save; the user chooses KeepMine (consent) first.
        if self.deleted && !self.consented {
            return Err(ScodeError::conflict(format!(
                "save {}: file was deleted on disk; choose KeepMine (or Reload) before saving",
                self.path.display()
            )));
        }
        let overwrote = self.disk_rev != self.base_rev;
        let report = fs.write_atomic(&self.path, bytes, WriteOptions::default())?;
        self.last_overwrote = overwrote;
        self.last_consented = self.consented;
        self.saved_rev = self.mirror_rev;
        self.disk_rev = self.disk_rev.saturating_add(1);
        self.base_rev = self.disk_rev;
        self.disk_hash = report.hash;
        self.disk_mtime = report.modified;
        self.disk_len = Some(report.bytes_written);
        self.disk_edges = crate::fs::edge_hashes(bytes);
        self.conflict = false;
        self.consented = false;
        self.deleted = false;
        self.never_existed = false;
        self.sync_dirty();
        Ok(report)
    }

    /// TLA `ExternalWriteDirty`/`ExternalWriteClean`, selected by the
    /// actual dirty state (the caller's hint is never trusted):
    /// dirty buffers gain a visible conflict and lose consent; clean
    /// buffers silently reload (`bufRev`/`savedRev`/`baseRev` jump to
    /// the new `diskRev`, consent untouched — exactly as specified).
    pub fn external_write(&mut self) {
        self.disk_rev = self.disk_rev.saturating_add(1);
        if self.is_dirty() {
            self.conflict = true;
            self.consented = false;
        } else {
            self.mirror_rev = self.disk_rev;
            self.saved_rev = self.disk_rev;
            self.base_rev = self.disk_rev;
            self.conflict = false;
            // DeletedOnDisk no longer applies: the file exists again.
            self.deleted = false;
        }
        self.sync_dirty();
    }

    /// External write with the observed disk identity attached
    /// (watcher path): same revision logic as [`Self::external_write`],
    /// then records `disk_hash`/`disk_mtime`. A clean observed write
    /// is the silent-reload case of 090 §6.
    pub fn external_write_observed(&mut self, disk_hash: u64, disk_mtime: Option<SystemTime>) {
        self.external_write_observed_with_len(disk_hash, None, disk_mtime);
    }

    /// [`Self::external_write_observed`] with the observed content
    /// length recorded next to the hash.
    pub fn external_write_observed_with_len(
        &mut self,
        disk_hash: u64,
        disk_len: Option<u64>,
        disk_mtime: Option<SystemTime>,
    ) {
        self.external_write_observed_with_identity(disk_hash, disk_len, (0, 0), disk_mtime);
    }

    /// [`Self::external_write_observed_with_len`] with the observed
    /// head/tail identity recorded next to the hash and length.
    pub fn external_write_observed_with_identity(
        &mut self,
        disk_hash: u64,
        disk_len: Option<u64>,
        disk_edges: (u64, u64),
        disk_mtime: Option<SystemTime>,
    ) {
        self.external_write();
        self.disk_hash = disk_hash;
        self.disk_len = disk_len;
        self.disk_edges = disk_edges;
        self.disk_mtime = disk_mtime;
    }

    /// Observes the file deleted on disk (watcher Remove). Dirty
    /// buffers surface a conflict; either way [`Self::conflict`]
    /// reports `DeletedOnDisk`. (TLA `Deleted`, added W12 LOW-6.)
    /// Idempotent: a document already deleted keeps its conflict and
    /// its consent, so a duplicate removal, a folder rename that
    /// carries it or a rescan never revokes a recorded KeepMine; the
    /// banner is raised once per deletion (TLA `Deleted /\ ~deleted`).
    pub fn deleted_on_disk(&mut self) {
        if self.deleted {
            return;
        }
        self.deleted = true;
        if self.is_dirty() {
            self.conflict = true;
            self.consented = false;
        }
        self.sync_dirty();
    }

    /// TLA `KeepMine`: record consent to overwrite on the next save
    /// and clear the banner. No-op when no conflict is visible.
    /// W9 MEDIUM-2: a clean-buffer deletion sets `deleted` without
    /// the `conflict` flag, but `save` still requires consent when
    /// deleted — so KeepMine must also consent when `deleted`.
    pub fn keep_mine(&mut self) {
        if self.conflict || self.deleted {
            self.consented = true;
            self.conflict = false;
        }
    }

    /// TLA `Reload`: discard buffer edits, rebase every revision on
    /// `disk_rev`, clear conflict and consent. Gated exactly like the
    /// spec action (W7 M7): a no-op unless a conflict banner or a
    /// deleted-on-disk state is visible, so a clean buffer's edits
    /// are never silently discarded. Use [`Self::reload_checked`]
    /// when the caller wants the refusal as an error.
    pub fn reload(&mut self) {
        if !self.conflict && !self.deleted {
            return;
        }
        self.reload_unchecked();
    }

    /// TLA `Reload` with the guard reported: `E_CONFLICT` when the
    /// spec precondition (a visible conflict or deletion) is absent.
    pub fn reload_checked(&mut self) -> ScodeResult<()> {
        if !self.conflict && !self.deleted {
            return Err(ScodeError::conflict(format!(
                "reload {}: no conflict to resolve (buffer kept)",
                self.path.display()
            )));
        }
        self.reload_unchecked();
        Ok(())
    }

    fn reload_unchecked(&mut self) {
        self.mirror_rev = self.disk_rev;
        self.saved_rev = self.disk_rev;
        self.base_rev = self.disk_rev;
        self.conflict = false;
        self.consented = false;
        self.deleted = false;
        self.never_existed = false;
        self.sync_dirty();
    }

    /// Reload with the freshly read disk identity attached; the
    /// identity is only recorded when the gated reload actually ran.
    pub fn reload_with_disk_state(&mut self, disk_hash: u64, disk_mtime: Option<SystemTime>) {
        self.reload_with_disk_identity(disk_hash, None, (0, 0), disk_mtime);
    }

    /// [`Self::reload_with_disk_state`] with the observed length and
    /// head/tail identity recorded next to the hash.
    pub fn reload_with_disk_identity(
        &mut self,
        disk_hash: u64,
        disk_len: Option<u64>,
        disk_edges: (u64, u64),
        disk_mtime: Option<SystemTime>,
    ) {
        if !self.conflict && !self.deleted {
            return;
        }
        self.reload_unchecked();
        self.disk_hash = disk_hash;
        self.disk_len = disk_len;
        self.disk_edges = disk_edges;
        self.disk_mtime = disk_mtime;
    }

    /// The UI-facing conflict view (090 §6 banners).
    #[must_use]
    pub fn conflict(&self) -> ConflictView {
        // W15 L6: once the user consented (KeepMine), the banner
        // clears even when the file is still deleted on disk —
        // the next save recreates it. Pre-fix `deleted` was
        // checked first, so DeletedOnDisk persisted forever
        // after consent and the UI could not tell consent was
        // recorded. (State-machine fields are unchanged; this
        // is the view only.)
        if self.consented && !self.conflict {
            return ConflictView::Clean;
        }
        if self.deleted {
            ConflictView::DeletedOnDisk
        } else if self.conflict {
            ConflictView::ChangedOnDisk
        } else {
            ConflictView::Clean
        }
    }

    /// Checks the three SaveWatch invariants exactly as written,
    /// plus `dirty` field coherence (`dirty == bufRev != savedRev`,
    /// the spec's definition of dirty). Returns `E_INTERNAL` naming
    /// the first violated invariant; never panics.
    pub fn assert_invariants(&self) -> ScodeResult<()> {
        let fail = |name: &str, detail: String| {
            Err(ScodeError::internal(format!(
                "SaveWatch invariant {name} violated for {}: {detail}",
                self.path.display()
            )))
        };
        if self.saved_rev > self.mirror_rev {
            return fail(
                "SavedNotAhead",
                format!(
                    "saved_rev {} > mirror_rev {}",
                    self.saved_rev, self.mirror_rev
                ),
            );
        }
        if self.disk_rev != self.base_rev && self.is_dirty() && !self.consented && !self.conflict {
            return fail(
                "ConflictVisible",
                format!(
                    "disk_rev {} != base_rev {} while dirty and unconsented, \
                     but conflict is not visible",
                    self.disk_rev, self.base_rev
                ),
            );
        }
        if self.last_overwrote && !self.last_consented {
            return fail(
                "NoUnconsentedOverwrite",
                "last_overwrote is true but last_consented is false".to_string(),
            );
        }
        if self.dirty != self.is_dirty() {
            return fail(
                "DirtyCoherent",
                format!(
                    "dirty field {} but mirror_rev {} vs saved_rev {}",
                    self.dirty, self.mirror_rev, self.saved_rev
                ),
            );
        }
        Ok(())
    }
}

impl From<&Path> for DocFileState {
    fn from(path: &Path) -> Self {
        Self::new(path.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{
        DirEntry, FileBytes, FileSystem, LocalFs, Metadata, WriteOptions, WriteReport, hash_bytes,
    };
    use crate::test_support::TestDir;
    use parking_lot::Mutex;
    use proptest::prelude::*;
    use scode_proto::ErrorCode;
    use std::collections::HashMap;

    /// In-memory FileSystem for the model test (no disk).
    struct MemFs {
        files: Mutex<HashMap<PathBuf, Vec<u8>>>,
    }

    impl MemFs {
        fn new() -> Self {
            Self {
                files: Mutex::new(HashMap::new()),
            }
        }
        fn seed(&self, path: &Path, bytes: &[u8]) {
            self.files.lock().insert(path.to_path_buf(), bytes.to_vec());
        }
        fn get(&self, path: &Path) -> Option<Vec<u8>> {
            self.files.lock().get(path).cloned()
        }
    }

    impl FileSystem for MemFs {
        fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
            match self.files.lock().get(path) {
                Some(bytes) if bytes.len() <= max => Ok(FileBytes::new(bytes.clone())),
                Some(_) => Err(ScodeError::new(ErrorCode::Unsupported, "too large")),
                None => Err(ScodeError::new(ErrorCode::NotFound, "missing")),
            }
        }
        fn write_atomic(
            &self,
            path: &Path,
            bytes: &[u8],
            _opts: WriteOptions,
        ) -> ScodeResult<WriteReport> {
            self.files.lock().insert(path.to_path_buf(), bytes.to_vec());
            Ok(WriteReport {
                path: path.to_path_buf(),
                bytes_written: bytes.len() as u64,
                hash: hash_bytes(bytes),
                modified: None,
            })
        }
        fn metadata(&self, path: &Path) -> ScodeResult<Metadata> {
            match self.files.lock().get(path) {
                Some(bytes) => Ok(Metadata {
                    len: bytes.len() as u64,
                    is_dir: false,
                    is_file: true,
                    is_symlink: false,
                    modified: None,
                    mode: None,
                    dev: None,
                    ino: None,
                    created: None,
                }),
                None => Err(ScodeError::new(ErrorCode::NotFound, "missing")),
            }
        }
        fn read_dir(&self, _path: &Path) -> ScodeResult<Vec<DirEntry>> {
            Ok(Vec::new())
        }
        fn create_dir_all(&self, _path: &Path) -> ScodeResult<()> {
            Ok(())
        }
        fn rename(&self, from: &Path, to: &Path) -> ScodeResult<()> {
            let mut files = self.files.lock();
            match files.remove(from) {
                Some(bytes) => {
                    files.insert(to.to_path_buf(), bytes);
                    Ok(())
                }
                None => Err(ScodeError::new(ErrorCode::NotFound, "missing")),
            }
        }
        fn remove(&self, path: &Path, _trash: bool) -> ScodeResult<()> {
            match self.files.lock().remove(path) {
                Some(_) => Ok(()),
                None => Err(ScodeError::new(ErrorCode::NotFound, "missing")),
            }
        }
    }

    /// Naive reference model: the TLA actions transcribed literally.
    /// Bounded like TLC's MaxRev so comparisons stay meaningful.
    #[derive(Clone, Copy, Debug)]
    struct Model {
        buf: u64,
        saved: u64,
        disk: u64,
        base: u64,
        conflict: bool,
        consented: bool,
        last_overwrote: bool,
        last_consented: bool,
        deleted: bool,
    }

    impl Model {
        fn new() -> Self {
            Self {
                buf: 0,
                saved: 0,
                disk: 0,
                base: 0,
                conflict: false,
                consented: false,
                last_overwrote: false,
                last_consented: false,
                deleted: false,
            }
        }
        fn dirty(&self) -> bool {
            self.buf != self.saved
        }
        fn type_edit(&mut self) {
            self.buf += 1;
        }
        fn save(&mut self) -> bool {
            if self.conflict || (self.deleted && !self.consented) {
                return false;
            }
            self.last_overwrote = self.disk != self.base;
            self.last_consented = self.consented;
            self.saved = self.buf;
            self.disk += 1;
            self.base = self.disk;
            self.conflict = false;
            self.consented = false;
            self.deleted = false;
            true
        }
        fn external_write(&mut self) {
            self.disk += 1;
            if self.dirty() {
                self.conflict = true;
                self.consented = false;
            } else {
                self.buf = self.disk;
                self.saved = self.disk;
                self.base = self.disk;
                self.conflict = false;
                self.deleted = false;
            }
        }
        fn deleted_on_disk(&mut self) {
            if self.deleted {
                return;
            }
            self.deleted = true;
            if self.dirty() {
                self.conflict = true;
                self.consented = false;
            }
        }
        fn keep_mine(&mut self) {
            if self.conflict || self.deleted {
                self.consented = true;
                self.conflict = false;
            }
        }
        fn reload(&mut self) {
            // TLA Reload precondition: conflict or deleted (M7 gate).
            if !self.conflict && !self.deleted {
                return;
            }
            self.buf = self.disk;
            self.saved = self.disk;
            self.base = self.disk;
            self.conflict = false;
            self.consented = false;
            self.deleted = false;
        }
        fn invariants_hold(&self) -> bool {
            self.saved <= self.buf
                && !(self.disk != self.base && self.dirty() && !self.consented && !self.conflict)
                && !(self.last_overwrote && !self.last_consented)
        }
    }

    fn assert_matches_model(state: &DocFileState, model: &Model) {
        assert_eq!(state.mirror_rev, model.buf);
        assert_eq!(state.saved_rev, model.saved);
        assert_eq!(state.disk_rev, model.disk);
        assert_eq!(state.base_rev, model.base);
        assert_eq!(state.conflict, model.conflict);
        assert_eq!(state.consented, model.consented);
        assert_eq!(state.last_overwrote, model.last_overwrote);
        assert_eq!(state.last_consented, model.last_consented);
        assert_eq!(state.deleted, model.deleted);
        assert_eq!(state.dirty, model.dirty());
        state.assert_invariants().unwrap();
        assert!(model.invariants_hold());
    }

    #[derive(Clone, Copy, Debug)]
    enum Action {
        Type,
        Save,
        ExternalWrite,
        KeepMine,
        Reload,
        Deleted,
    }

    fn action_strategy() -> impl Strategy<Value = Action> {
        prop_oneof![
            Just(Action::Type),
            Just(Action::Save),
            Just(Action::ExternalWrite),
            Just(Action::KeepMine),
            Just(Action::Reload),
            Just(Action::Deleted),
        ]
    }

    proptest! {
        #[test]
        fn conflict_props(actions in prop::collection::vec(action_strategy(), 0..40)) {
            let fs = MemFs::new();
            let path = PathBuf::from("/doc.txt");
            fs.seed(&path, b"v0");
            let mut state = DocFileState::from_disk(&path, hash_bytes(b"v0"), None);
            let mut model = Model::new();
            for action in actions {
                match action {
                    Action::Type => {
                        state.type_edit();
                        model.type_edit();
                    }
                    Action::Save => {
                        let expected_ok = model.save();
                        let result = state.save(&fs, b"buffer-bytes");
                        assert_eq!(result.is_ok(), expected_ok);
                        if expected_ok {
                            assert_eq!(fs.get(&path), Some(b"buffer-bytes".to_vec()));
                        }
                    }
                    Action::ExternalWrite => {
                        state.external_write();
                        model.external_write();
                    }
                    Action::KeepMine => {
                        state.keep_mine();
                        model.keep_mine();
                    }
                    Action::Reload => {
                        state.reload();
                        model.reload();
                    }
                    Action::Deleted => {
                        state.deleted_on_disk();
                        model.deleted_on_disk();
                    }
                }
                assert_matches_model(&state, &model);
            }
        }
    }

    #[test]
    fn explicit_conflict_scenario() {
        let dir = TestDir::new("save-scenario");
        let fs = LocalFs::with_trash_root(dir.path().join("trash"));
        let path = dir.path().join("doc.txt");
        fs.write_atomic(&path, b"v1", WriteOptions::default())
            .unwrap();
        let mut state = DocFileState::from_disk(&path, hash_bytes(b"v1"), None);
        state.type_edit();
        assert!(state.is_dirty());
        // External write while dirty -> conflict visible, save refused.
        fs.write_atomic(&path, b"v2-external", WriteOptions::default())
            .unwrap();
        state.external_write_observed(hash_bytes(b"v2-external"), None);
        assert_eq!(state.conflict(), ConflictView::ChangedOnDisk);
        let refused = state.save(&fs, b"mine").unwrap_err();
        assert_eq!(refused.code, ErrorCode::Conflict);
        assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"v2-external");
        state.assert_invariants().unwrap();
        // KeepMine then Save overwrites with consent recorded.
        state.keep_mine();
        assert_eq!(state.conflict(), ConflictView::Clean);
        state.save(&fs, b"mine").unwrap();
        assert!(state.last_overwrote);
        assert!(state.last_consented);
        assert!(!state.is_dirty());
        assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"mine");
        state.assert_invariants().unwrap();
        // External write while clean reloads silently...
        state.type_edit();
        state.external_write();
        assert_eq!(state.conflict(), ConflictView::ChangedOnDisk);
        // ...and Reload resets to the disk revision.
        state.reload();
        assert!(!state.is_dirty());
        assert_eq!(state.conflict(), ConflictView::Clean);
        assert_eq!(state.mirror_rev, state.disk_rev);
        state.assert_invariants().unwrap();
    }

    #[test]
    fn clean_external_write_reloads_and_deleted_states() {
        let mut state = DocFileState::new("/x.txt");
        state.external_write();
        assert_eq!(state.mirror_rev, 1);
        assert_eq!(state.saved_rev, 1);
        assert_eq!(state.conflict(), ConflictView::Clean);
        state.type_edit();
        state.deleted_on_disk();
        assert_eq!(state.conflict(), ConflictView::DeletedOnDisk);
        state.assert_invariants().unwrap();
        state.reload();
        assert_eq!(state.conflict(), ConflictView::Clean);
    }

    #[test]
    fn reload_when_clean_must_not_discard_edits() {
        // M7: TLA Reload is guarded by conflict; a clean reload must
        // not silently discard dirty edits.
        let mut state = DocFileState::new("/x.txt");
        state.type_edit();
        state.type_edit();
        state.reload();
        assert_eq!(state.mirror_rev, 2, "clean reload discarded dirty edits");
        assert!(state.is_dirty());
        // The checked variant reports the TLA guard as an error.
        let err = state.reload_checked().unwrap_err();
        assert_eq!(err.code, scode_proto::ErrorCode::Conflict);
        assert_eq!(state.mirror_rev, 2);
    }

    #[test]
    fn save_while_deleted_blocked_until_keep_mine() {
        // M7: a clean deleted-on-disk doc must not silently recreate
        // the file on save; after KeepMine it may.
        let dir = TestDir::new("save-deleted");
        let fs = LocalFs::with_trash_root(dir.path().join("trash"));
        let path = dir.path().join("doc.txt");
        fs.write_atomic(&path, b"v1", WriteOptions::default())
            .unwrap();
        let mut state = DocFileState::from_disk(&path, hash_bytes(b"v1"), None);
        state.deleted_on_disk();
        assert_eq!(state.conflict(), ConflictView::DeletedOnDisk);
        let blocked = state.save(&fs, b"mine");
        assert!(blocked.is_err(), "save silently recreated deleted file");
        assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"v1");
        // Dirty + deleted surfaces conflict; KeepMine consents.
        state.type_edit();
        state.deleted_on_disk();
        state.keep_mine();
        state.save(&fs, b"mine").unwrap();
        assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"mine");
        assert_eq!(state.conflict(), ConflictView::Clean);
    }

    #[test]
    fn clean_deleted_then_type_keep_mine_allows_save_w9m2() {
        // W9 MEDIUM-2: clean delete sets no conflict flag, so a
        // later edit + KeepMine must still consent to recreating.
        let dir = TestDir::new("save-clean-deleted-keepmine");
        let fs = LocalFs::with_trash_root(dir.path().join("trash"));
        let path = dir.path().join("doc.txt");
        fs.write_atomic(&path, b"v1", WriteOptions::default())
            .unwrap();
        let mut state = DocFileState::from_disk(&path, hash_bytes(b"v1"), None);
        state.deleted_on_disk();
        assert_eq!(state.conflict(), ConflictView::DeletedOnDisk);
        assert!(!state.conflict, "clean delete must not set conflict flag");
        state.type_edit();
        state.keep_mine();
        assert!(state.consented, "keep_mine after clean delete must consent");
        state.save(&fs, b"mine").unwrap();
        assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"mine");
        state.assert_invariants().unwrap();
    }

    /// W15 L6 regression (red on pre-fix code): after KeepMine
    /// consent on a deleted-on-disk file, the UI view must be
    /// Clean (banner clears) while `deleted`/`consented` state
    /// fields still record the consent for the next save.
    #[test]
    fn w15_l6_keep_mine_on_deleted_clears_view() {
        let mut state = DocFileState::new("/x.txt");
        state.type_edit();
        state.deleted_on_disk();
        assert_eq!(state.conflict(), ConflictView::DeletedOnDisk);
        state.keep_mine();
        assert!(state.consented);
        assert!(
            state.deleted,
            "deleted bookkeeping must remain for save guard"
        );
        assert_eq!(
            state.conflict(),
            ConflictView::Clean,
            "W15 L6 regression: view stays DeletedOnDisk after KeepMine consent"
        );
        state.assert_invariants().unwrap();
    }

    #[test]
    fn audit_v3_never_existed_document_saves_without_conflict_then_behaves_like_any_file() {
        let dir = TestDir::new("save-never-existed");
        let fs = LocalFs::with_trash_root(dir.path().join("trash"));
        let path = dir.path().join("new.txt");
        let mut state = DocFileState::never_existed(&path);
        state.type_edit();
        assert!(state.never_existed);
        state.save(&fs, b"first").unwrap();
        assert!(!state.never_existed);
        assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"first");
        // A file created by someone else before our first save is a conflict.
        let other = dir.path().join("other.txt");
        let mut raced = DocFileState::never_existed(&other);
        fs.write_atomic(&other, b"theirs", WriteOptions::default())
            .unwrap();
        let err = raced.save(&fs, b"ours").unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict, "{err}");
        assert_eq!(fs.read(&other, 100).unwrap().as_slice(), b"theirs");
        // After the first save a deletion is a conflict until KeepMine.
        state.type_edit();
        fs.remove(&path, false).unwrap();
        let err = state.save(&fs, b"second").unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict, "{err}");
        state.keep_mine();
        state.save(&fs, b"second").unwrap();
        assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"second");
    }

    #[test]
    fn invariants_detect_corruption() {
        let mut state = DocFileState::new("/x.txt");
        state.saved_rev = 9;
        let err = state.assert_invariants().unwrap_err();
        assert_eq!(err.code, ErrorCode::Internal);
        assert!(err.message.contains("SavedNotAhead"), "{err}");
        let mut state = DocFileState::new("/x.txt");
        state.type_edit();
        state.disk_rev = 3; // disk moved, no conflict raised
        let err = state.assert_invariants().unwrap_err();
        assert!(err.message.contains("ConflictVisible"), "{err}");
    }
}

#[cfg(test)]
mod w77_tests {
    use super::*;

    #[test]
    fn w77_deleted_on_disk_is_idempotent_and_keeps_a_recorded_keep_mine() {
        let mut state = DocFileState::new("/x.txt");
        state.type_edit();
        state.deleted_on_disk();
        assert_eq!(state.conflict(), ConflictView::DeletedOnDisk);
        assert!(state.conflict && !state.consented && state.deleted);
        state.keep_mine();
        assert!(state.consented && !state.conflict && state.deleted);
        state.deleted_on_disk();
        assert!(
            state.consented && !state.conflict && state.deleted,
            "a re-observed removal revoked the KeepMine: {state:?}"
        );
        assert_eq!(state.conflict(), ConflictView::Clean);
        state.assert_invariants().unwrap();
        state.reload();
        assert!(!state.deleted && !state.consented);
        state.deleted_on_disk();
        assert!(
            state.deleted && !state.consented,
            "a new removal after a reload needs a new consent: {state:?}"
        );
    }

    #[test]
    fn w77_a_clean_deletion_repeated_leaves_the_conflict_and_consent_untouched() {
        let mut state = DocFileState::new("/x.txt");
        state.deleted_on_disk();
        state.keep_mine();
        assert!(state.consented && !state.conflict && state.deleted);
        state.deleted_on_disk();
        assert!(state.consented && !state.conflict && state.deleted);
        assert_eq!(state.conflict(), ConflictView::Clean);
    }
}
