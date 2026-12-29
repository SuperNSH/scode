//! Audit v3 red-first regressions for `scode-workspace` (H1, H2, M6, M7).
//! Every test here uses only the pre-fix public API so it compiles —
//! and fails — on the unfixed code.

use scode_proto::ErrorCode;
use scode_workspace::{
    BackupManager, Decoded, DocFileState, Encoding, FileSystem, LocalFs, WriteOptions, decode,
    encode_checked, hash_bytes,
};
use std::path::PathBuf;

fn dir(name: &str) -> (tempfile::TempDir, LocalFs) {
    let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let fs = LocalFs::with_trash_root(dir.path().join("trash"));
    let _ = name;
    (dir, fs)
}

fn seeded(name: &str, content: &[u8]) -> (tempfile::TempDir, LocalFs, PathBuf, DocFileState) {
    let (dir, fs) = dir(name);
    let path = dir.path().join("doc.txt");
    fs.write_atomic(&path, content, WriteOptions::default())
        .unwrap();
    let state = DocFileState::from_disk(&path, hash_bytes(content), None);
    (dir, fs, path, state)
}

#[test]
fn h1_dirty_save_refuses_an_external_write_the_watcher_never_saw() {
    let (_dir, fs, path, mut state) = seeded("h1-dirty", b"v1");
    state.type_edit();
    fs.write_atomic(&path, b"v2-external", WriteOptions::default())
        .unwrap();
    let err = state.save(&fs, b"mine").unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict, "{err}");
    assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"v2-external");
    assert_eq!(
        state.conflict(),
        scode_workspace::ConflictView::ChangedOnDisk
    );
    state.assert_invariants().unwrap();
    state.keep_mine();
    state.save(&fs, b"mine").unwrap();
    assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"mine");
    assert!(state.last_overwrote && state.last_consented);
}

#[test]
fn h1_clean_save_refuses_an_external_write_too() {
    let (_dir, fs, path, mut state) = seeded("h1-clean", b"v1");
    fs.write_atomic(&path, b"v2-external", WriteOptions::default())
        .unwrap();
    let err = state.save(&fs, b"v1").unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict, "{err}");
    assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"v2-external");
}

#[test]
fn h1_save_refuses_a_deletion_the_watcher_never_saw() {
    let (_dir, fs, path, mut state) = seeded("h1-deleted", b"v1");
    state.type_edit();
    fs.remove(&path, false).unwrap();
    let err = state.save(&fs, b"mine").unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict, "{err}");
    assert!(fs.metadata(&path).is_err(), "the save recreated the file");
    assert_eq!(
        state.conflict(),
        scode_workspace::ConflictView::DeletedOnDisk
    );
    state.keep_mine();
    state.save(&fs, b"mine").unwrap();
    assert_eq!(fs.read(&path, 100).unwrap().as_slice(), b"mine");
}

#[test]
fn h2_latin1_save_refuses_characters_the_encoding_cannot_hold() {
    let mut decoded = Decoded::new("caf\u{e9} \u{1F600}");
    decoded.encoding = Encoding::Latin1;
    decoded.lossy = false;
    let err = encode_checked(&decoded, scode_workspace::Eol::Lf, false).unwrap_err();
    assert_eq!(err.code, ErrorCode::Encoding, "{err:?}");
    let consented = encode_checked(&decoded, scode_workspace::Eol::Lf, true).unwrap();
    assert_eq!(consented, b"caf\xe9 ?");
}

#[test]
fn h2_guessed_save_refuses_unmappable_characters_instead_of_references() {
    let bytes: &[u8] = b"caf\xe9\n";
    let decoded = decode(bytes);
    assert_eq!(decoded.encoding, Encoding::Latin1);
    let mut decoded = Decoded::new("caf\u{e9} \u{1F600}\n");
    decoded.encoding = Encoding::Guessed;
    decoded.guessed_label = Some("windows-1252".to_string());
    let err = encode_checked(&decoded, scode_workspace::Eol::Lf, false).unwrap_err();
    assert_eq!(err.code, ErrorCode::Encoding, "{err:?}");
}

#[test]
fn m6_backup_refreshes_once_the_previous_one_was_superseded_by_a_save() {
    let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let backups = BackupManager::new(dir.path().join("backups"));
    let doc = dir.path().join("doc.txt");
    std::fs::write(&doc, b"v0").unwrap();
    let first = backups
        .backup_before_first_write(&doc, b"v0", 1_000)
        .unwrap();
    backups.mark_saved(&doc, 1_000).unwrap();
    std::fs::write(&doc, b"v1").unwrap();
    let second = backups
        .backup_before_first_write(&doc, b"v1", 2_000)
        .unwrap();
    assert_eq!(std::fs::read(&second).unwrap(), b"v1", "backup {second:?}");
    if first != second {
        assert!(!first.exists(), "superseded backup {first:?} lingers");
    }
}
