#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Workspace I/O: local file service with atomic writes, debounced
//! watcher, encoding and EOL detection, the save/conflict state
//! machine (SaveWatch), backups, JSONC settings, session state and
//! workspace trust.
//!
//! Implements `docs/prd/090-workspace-io.md` §2 (file service), §3
//! (watcher), §6 (save/conflicts, modelled by `specs/tla/SaveWatch.tla`),
//! §7 (encoding/EOL), §8 (file ops), §9 (settings), §10 (session)
//! and §11 (trust). This crate is the only core that performs user
//! file I/O (`docs/project-structure.md` §3 rule 7); it never touches
//! the network and never depends on `nsh`, `tokio` or `ropey`.
//!
//! Storage root follows `docs/prd/030-architecture.md` §9:
//! `$XDG_DATA_HOME/scode` or `$HOME/.local/share/scode`, overridable
//! with [`storage::StoragePaths::with_root`] (tests).

#[cfg(test)]
pub(crate) mod test_support;

/// Rolling per-document backups written before the first dirty save.
pub mod backup;
/// Encoding detection, decoding and EOL handling (090 §7).
pub mod encoding;
/// Local file service: atomic writes, fault injection (090 §2).
pub mod fs;
/// File operations: create, rename validation, delete (090 §8).
pub mod ops;
/// Save/conflict state machine mirroring `specs/tla/SaveWatch.tla`.
pub mod save;
/// Per-window and per-workspace session state (090 §10).
pub mod session;
/// Layered JSONC settings (090 §9, 030 §8).
pub mod settings;
/// Storage layout under the data root (030 §9).
pub mod storage;
/// Workspace trust store and derived capabilities (090 §11).
pub mod trust;
/// Debounced filesystem watcher (090 §3).
pub mod watch;

pub use backup::{BackupInfo, BackupManager};
pub use encoding::{
    Decoded, Encoded, Encoding, Eol, as_utf8, decode, detect, detect_eol, dominant_eol, encode,
    encode_checked, encode_report, encoding_name, unmappable,
};
pub use fs::{
    BoundedDirListing, DirEntry, FaultAction, FaultInjectingFs, FaultStep, FileBytes, FileSystem,
    Fnv1a64, FsyncPolicy, IDENTITY_EDGE_BYTES, LocalFs, Metadata, READ_CHUNK_BYTES, WriteOptions,
    WriteReport, edge_hashes, hash_bytes,
};
pub use ops::{
    OptimisticOp, create_file, create_folder, delete_file, delete_folder, rename_checked, rollback,
    validate_name, validate_rename_target,
};
pub use save::{ConflictView, DocFileState, MAX_VERIFY_BYTES};
pub use session::{LoadedSession, Session, SessionStore, TabState, WindowGeometry, WindowState};
pub use settings::{
    EffectiveSettings, SettingOrigin, SettingsLayers, SettingsReport, SettingsSources,
    SettingsStore, layer_file_set, strip_jsonc,
};
pub use storage::StoragePaths;
pub use trust::{Capabilities, TrustStore};
pub use watch::{
    CoalesceOutcome, FsEvent, FsEventKind, IgnoreSet, WatchEvent, Watcher, coalesce,
    coalesce_with_limit,
};
