//! Rolling per-document backups (090 §6 crash safety).
//!
//! Protocol: before the first write of a dirty document the caller
//! invokes [`BackupManager::backup_before_first_write`] with the
//! on-disk bytes; after a successful save it calls
//! [`BackupManager::mark_saved`]. The backup (one per document,
//! rolling) lives in `<backups>/<doc-hash>-<created-secs>-<name>.bak`
//! with a JSON sidecar (`<same>.bak.meta`) recording the original
//! path, doc hash, creation time and save time. A backup expires
//! 24 h after the save that superseded it
//! ([`BackupManager::cleanup_expired`], injected clock for tests).
//! At startup [`BackupManager::find_newer_backups`] reports backups
//! newer than their documents so the UI can offer a restore.

use crate::fs::{FileSystem, LocalFs, WriteOptions, WriteReport, hash_bytes};
use scode_proto::{ErrorCode, ScodeResult};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Seconds a backup is kept after the superseding save (24 h, 090 §6).
pub const BACKUP_RETENTION_SECS: u64 = 24 * 60 * 60;

/// Sidecar metadata for one backup file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct BackupMeta {
    doc_path: String,
    doc_hash: u64,
    created_secs: u64,
    saved_secs: Option<u64>,
    /// Doc mtime (unix nanos) observed when the backup was taken;
    /// `None` for sidecars written before W8 / missing docs (M1).
    #[serde(default)]
    doc_mtime_nanos: Option<u64>,
    /// Hash of the backed-up content bytes (M1 same-tick rule).
    #[serde(default)]
    content_hash: u64,
}

/// A backup found newer than its document (or whose document is gone).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupInfo {
    /// Original document path (from the sidecar).
    pub doc_path: PathBuf,
    /// Backup file path.
    pub backup_path: PathBuf,
    /// Creation time recorded in the backup name/sidecar (unix secs).
    pub created_secs: u64,
    /// Backup file mtime, when available.
    pub backup_modified: Option<SystemTime>,
    /// Document mtime; `None` when the document no longer exists.
    pub doc_modified: Option<SystemTime>,
}

/// Rolling backup store rooted at a `backups/` directory.
#[derive(Clone, Debug)]
pub struct BackupManager {
    backups_dir: PathBuf,
    fs: LocalFs,
}

impl BackupManager {
    /// Manager over `backups_dir` using a default local fs (trash
    /// root irrelevant here; writes are atomic via the file service).
    #[must_use]
    pub fn new(backups_dir: impl Into<PathBuf>) -> Self {
        Self {
            backups_dir: backups_dir.into(),
            fs: LocalFs::new(),
        }
    }

    /// Manager over `backups_dir` with an explicit local fs.
    #[must_use]
    pub fn with_fs(backups_dir: impl Into<PathBuf>, fs: LocalFs) -> Self {
        Self {
            backups_dir: backups_dir.into(),
            fs,
        }
    }

    /// The backups directory.
    #[must_use]
    pub fn backups_dir(&self) -> &Path {
        &self.backups_dir
    }

    /// Deterministic backup path for (`doc_path`, `created_secs`).
    #[must_use]
    pub fn backup_path_for(&self, doc_path: &Path, created_secs: u64) -> PathBuf {
        let name = doc_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "document".to_string());
        self.backups_dir.join(format!(
            "{:016x}-{created_secs}-{name}.bak",
            hash_bytes(doc_path.to_string_lossy().as_bytes())
        ))
    }

    fn meta_path_for(backup: &Path) -> PathBuf {
        let mut text = backup.as_os_str().to_os_string();
        text.push(".meta");
        PathBuf::from(text)
    }

    fn read_meta(backup: &Path) -> Option<BackupMeta> {
        let sidecar = Self::meta_path_for(backup);
        let raw = std::fs::read_to_string(sidecar).ok()?;
        serde_json::from_str(&raw).ok()
    }

    fn write_meta(&self, backup: &Path, meta: &BackupMeta) -> ScodeResult<()> {
        let sidecar = Self::meta_path_for(backup);
        let json = serde_json::to_string_pretty(meta).map_err(|e| {
            scode_proto::ScodeError::new(ErrorCode::Io, format!("backup meta: {e}"))
        })?;
        self.fs
            .write_atomic(&sidecar, json.as_bytes(), WriteOptions::default())?;
        Ok(())
    }

    fn existing_backup(&self, doc_path: &Path) -> ScodeResult<Option<PathBuf>> {
        let prefix = format!(
            "{:016x}-",
            hash_bytes(doc_path.to_string_lossy().as_bytes())
        );
        if self.fs.metadata(&self.backups_dir).is_err() {
            return Ok(None);
        }
        for entry in self.fs.read_dir(&self.backups_dir)? {
            let name = entry.file_name.to_string_lossy();
            if name.starts_with(&prefix) && name.ends_with(".bak") {
                return Ok(Some(entry.path));
            }
        }
        Ok(None)
    }

    /// Writes the rolling backup for `doc_path` from its current
    /// on-disk `original_bytes`. An existing backup that a later save
    /// superseded (its sidecar records `saved_secs`) is replaced, so
    /// each save cycle keeps the bytes that were on disk right before
    /// it; a backup not yet superseded is kept as is. Returns the
    /// backup path. Call BEFORE the write of a dirty document (090 §6).
    pub fn backup_before_first_write(
        &self,
        doc_path: &Path,
        original_bytes: &[u8],
        now_secs: u64,
    ) -> ScodeResult<PathBuf> {
        if let Some(existing) = self.existing_backup(doc_path)? {
            let superseded =
                Self::read_meta(&existing).is_some_and(|meta| meta.saved_secs.is_some());
            if !superseded {
                return Ok(existing);
            }
            let stale_meta = Self::meta_path_for(&existing);
            let _ = self.fs.remove(&existing, false);
            let _ = self.fs.remove(&stale_meta, false);
        }
        self.fs.create_dir_all(&self.backups_dir)?;
        let backup = self.backup_path_for(doc_path, now_secs);
        self.fs
            .write_atomic(&backup, original_bytes, WriteOptions::default())?;
        let doc_mtime_nanos = self
            .fs
            .metadata(doc_path)
            .ok()
            .and_then(|m| m.modified)
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
        let meta = BackupMeta {
            doc_path: doc_path.to_string_lossy().into_owned(),
            doc_hash: hash_bytes(doc_path.to_string_lossy().as_bytes()),
            created_secs: now_secs,
            saved_secs: None,
            doc_mtime_nanos,
            content_hash: hash_bytes(original_bytes),
        };
        self.write_meta(&backup, &meta)?;
        Ok(backup)
    }

    /// Records a successful save for `doc_path` at `now_secs`;
    /// expiry (removal) happens 24 h later via
    /// [`Self::cleanup_expired`]. No-op when no backup exists.
    pub fn mark_saved(&self, doc_path: &Path, now_secs: u64) -> ScodeResult<()> {
        let Some(backup) = self.existing_backup(doc_path)? else {
            return Ok(());
        };
        let mut meta = Self::read_meta(&backup).unwrap_or(BackupMeta {
            doc_path: doc_path.to_string_lossy().into_owned(),
            doc_hash: hash_bytes(doc_path.to_string_lossy().as_bytes()),
            created_secs: 0,
            saved_secs: None,
            doc_mtime_nanos: None,
            content_hash: 0,
        });
        meta.saved_secs = Some(now_secs);
        self.write_meta(&backup, &meta)
    }

    /// Removes backups whose superseding save is at least 24 h old
    /// at `now_secs` (injected clock). Returns removed backup paths.
    pub fn cleanup_expired(&self, now_secs: u64) -> ScodeResult<Vec<PathBuf>> {
        let mut removed = Vec::new();
        if self.fs.metadata(&self.backups_dir).is_err() {
            return Ok(removed);
        }
        for entry in self.fs.read_dir(&self.backups_dir)? {
            let name = entry.file_name.to_string_lossy().into_owned();
            if !name.ends_with(".bak") {
                continue;
            }
            let Some(meta) = Self::read_meta(&entry.path) else {
                continue;
            };
            let Some(saved) = meta.saved_secs else {
                continue;
            };
            let expiry = saved.saturating_add(BACKUP_RETENTION_SECS);
            if now_secs >= expiry {
                self.fs.remove(&entry.path, false)?;
                let _ = self.fs.remove(&Self::meta_path_for(&entry.path), false);
                removed.push(entry.path);
            }
        }
        removed.sort();
        Ok(removed)
    }

    /// Removes the rolling backup for `doc_path` immediately.
    pub fn remove_backup(&self, doc_path: &Path) -> ScodeResult<()> {
        if let Some(backup) = self.existing_backup(doc_path)? {
            self.fs.remove(&backup, false)?;
            let _ = self.fs.remove(&Self::meta_path_for(&backup), false);
        }
        Ok(())
    }

    /// Backups newer than their documents (missing document counts
    /// as newer — the backup is the only copy left). Sorted by path.
    pub fn find_newer_backups(&self) -> ScodeResult<Vec<BackupInfo>> {
        let mut found = Vec::new();
        if self.fs.metadata(&self.backups_dir).is_err() {
            return Ok(found);
        }
        for entry in self.fs.read_dir(&self.backups_dir)? {
            let name = entry.file_name.to_string_lossy().into_owned();
            if !name.ends_with(".bak") {
                continue;
            }
            let Some(meta) = Self::read_meta(&entry.path) else {
                continue;
            };
            let doc_path = PathBuf::from(&meta.doc_path);
            let backup_modified = self.fs.metadata(&entry.path).ok().and_then(|m| m.modified);
            let doc_modified = self.fs.metadata(&doc_path).ok().and_then(|m| m.modified);
            // M1: strict mtime `>` misses backups taken in the same
            // timestamp tick as the doc. A backup is also newer when
            // the doc is unchanged since the backup was taken
            // (sidecar-recorded mtime) or shares the backup tick,
            // provided the bytes differ; a backup superseded by a
            // recorded save is never offered while the doc exists.
            let superseded = meta.saved_secs.is_some();
            let recorded_hit = match (meta.doc_mtime_nanos, doc_modified) {
                (Some(recorded), Some(doc_time)) => {
                    doc_time
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
                        .ok()
                        == Some(recorded)
                }
                _ => false,
            };
            let content_differs = |doc_path: &Path| -> bool {
                match self.fs.read(doc_path, 100 * 1024 * 1024) {
                    Ok(bytes) => hash_bytes(bytes.as_slice()) != meta.content_hash,
                    Err(_) => true,
                }
            };
            let newer = match (backup_modified, doc_modified) {
                (Some(backup_time), Some(doc_time)) => {
                    if superseded {
                        false
                    } else if recorded_hit {
                        content_differs(&doc_path)
                    } else if backup_time > doc_time {
                        true
                    } else if backup_time == doc_time {
                        content_differs(&doc_path)
                    } else {
                        false
                    }
                }
                (Some(_), None) => true,
                _ => false,
            };
            if newer {
                found.push(BackupInfo {
                    doc_path,
                    backup_path: entry.path,
                    created_secs: meta.created_secs,
                    backup_modified,
                    doc_modified,
                });
            }
        }
        found.sort_by(|a, b| a.backup_path.cmp(&b.backup_path));
        Ok(found)
    }

    /// Restores a backup over its document (read capped at 100 MiB,
    /// then atomic write). Returns the write report.
    pub fn restore_backup(&self, info: &BackupInfo) -> ScodeResult<WriteReport> {
        let bytes = self.fs.read(&info.backup_path, 100 * 1024 * 1024)?;
        self.fs
            .write_atomic(&info.doc_path, bytes.as_slice(), WriteOptions::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::FileSystem;
    use crate::test_support::TestDir;
    use std::time::Duration;

    fn manager(dir: &TestDir) -> (BackupManager, LocalFs) {
        let fs = LocalFs::with_trash_root(dir.path().join("trash"));
        let backups = BackupManager::with_fs(dir.path().join("backups"), fs.clone());
        (backups, fs)
    }

    #[test]
    fn backup_before_first_write_keeps_original_snapshot() {
        let dir = TestDir::new("backup-write");
        let (backups, _fs) = manager(&dir);
        let doc = dir.path().join("doc.txt");
        let first = backups
            .backup_before_first_write(&doc, b"original", 1_000)
            .unwrap();
        assert!(
            first
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains("-1000-")
        );
        // Rolling: a second call before save does not replace it.
        let second = backups
            .backup_before_first_write(&doc, b"changed", 2_000)
            .unwrap();
        assert_eq!(first, second);
        let bytes = std::fs::read(&first).unwrap();
        assert_eq!(bytes, b"original");
    }

    #[test]
    fn removed_24h_after_save_with_injected_time() {
        let dir = TestDir::new("backup-expire");
        let (backups, _fs) = manager(&dir);
        let doc = dir.path().join("doc.txt");
        backups.backup_before_first_write(&doc, b"v1", 0).unwrap();
        backups.mark_saved(&doc, 10_000).unwrap();
        assert!(backups.cleanup_expired(10_000 + 86_399).unwrap().is_empty());
        let removed = backups.cleanup_expired(10_000 + 86_400).unwrap();
        assert_eq!(removed.len(), 1);
        assert!(backups.find_newer_backups().unwrap().is_empty());
    }

    #[test]
    fn newer_backup_detected_and_missing_doc_counts() {
        let dir = TestDir::new("backup-newer");
        let (backups, fs) = manager(&dir);
        let doc = dir.path().join("doc.txt");
        fs.write_atomic(&doc, b"v1", WriteOptions::default())
            .unwrap();
        let backup = backups
            .backup_before_first_write(&doc, b"v1-backup", 5_000)
            .unwrap();
        // Backup mtime is after the doc's mtime (written later).
        std::thread::sleep(Duration::from_millis(5));
        let found = backups.find_newer_backups().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].doc_path, doc);
        assert_eq!(found[0].backup_path, backup);
        // Restore writes the backup bytes back.
        backups.restore_backup(&found[0]).unwrap();
        assert_eq!(fs.read(&doc, 100).unwrap().as_slice(), b"v1-backup");
        // Missing document: backup is the only copy.
        fs.remove(&doc, false).unwrap();
        let found = backups.find_newer_backups().unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].doc_modified.is_none());
    }

    #[test]
    fn older_backup_not_reported() {
        let dir = TestDir::new("backup-older");
        let (backups, fs) = manager(&dir);
        let doc = dir.path().join("doc.txt");
        fs.write_atomic(&doc, b"v1", WriteOptions::default())
            .unwrap();
        // Backup created, then the doc is written after it.
        backups.backup_before_first_write(&doc, b"v1", 1).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        fs.write_atomic(&doc, b"v2-newer", WriteOptions::default())
            .unwrap();
        // Equal timestamps are not newer; ensure strictly older by
        // bumping the doc mtime forward with another write.
        std::thread::sleep(Duration::from_millis(5));
        fs.write_atomic(&doc, b"v3-newest", WriteOptions::default())
            .unwrap();
        assert!(backups.find_newer_backups().unwrap().is_empty());
    }

    #[test]
    fn same_tick_backup_still_detected_newer_on_content() {
        // M1: doc and backup sharing one mtime tick must still be
        // offered when their bytes differ (injected mtimes, no sleep).
        let dir = TestDir::new("backup-same-tick");
        let (backups, fs) = manager(&dir);
        let doc = dir.path().join("doc.txt");
        fs.write_atomic(&doc, b"v1", WriteOptions::default())
            .unwrap();
        let backup = backups
            .backup_before_first_write(&doc, b"v1-edited", 5_000)
            .unwrap();
        let tick = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for p in [&doc, &backup] {
            let f = std::fs::OpenOptions::new().write(true).open(p).unwrap();
            f.set_times(std::fs::FileTimes::new().set_modified(tick))
                .unwrap();
        }
        let found = backups.find_newer_backups().unwrap();
        assert_eq!(found.len(), 1, "same-tick backup missed: {found:?}");
        assert_eq!(found[0].backup_path, backup);
    }
}
