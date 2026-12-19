use scode_app::{
    App, AppConfig, AppEvent, ConflictResolution, DirtyPolicy, ListOpts, ProjectHandle,
    SettingsPatch, TrustDecision,
};
use scode_proto::ErrorCode;
use scode_workspace::{ConflictView, Encoding, Eol};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn tmp_base() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join("cache/tmp"))
                .filter(|p| !p.as_os_str().is_empty())
        })
        .unwrap_or_else(|| PathBuf::from("target/w46-tests"));
    std::fs::create_dir_all(&base).expect("create tmp base");
    base
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    storage: PathBuf,
    base: PathBuf,
}

fn write_file(root: &Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(&path, content).expect("write fixture file");
    path
}

fn write_bytes(root: &Path, rel: &str, content: &[u8]) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(&path, content).expect("write fixture file");
    path
}

fn make_fixture(label: &str) -> Fixture {
    let dir = tempfile::Builder::new()
        .prefix(label)
        .tempdir_in(tmp_base())
        .expect("tempdir under TMPDIR");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("create project root");
    std::fs::create_dir_all(&storage).expect("create storage root");
    Fixture {
        base: dir.path().to_path_buf(),
        _dir: dir,
        root,
        storage,
    }
}

fn plain_app(storage: &Path) -> App {
    App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("App::new")
}

fn open_untrusted(app: &App, root: &Path) -> ProjectHandle {
    app.open_project(root, TrustDecision::Untrusted)
        .expect("open project")
}

fn utf16le_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFFu8, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn settle_until(app: &App, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if done() {
            return;
        }
        let _ = app.poll_events(Duration::from_millis(20));
    }
    panic!("settle deadline exceeded");
}

#[test]
fn attack_ro_reload_outside_doc_stays_readonly() {
    let fx = make_fixture("w46-ro-reload-outside-");
    let outside = fx.base.join("outside");
    std::fs::create_dir_all(&outside).expect("outside dir");
    let path = outside.join("doc.txt");
    std::fs::write(&path, "outside\n").expect("doc file");
    let app = plain_app(&fx.storage);
    let ro = app.open_document_read_only(&path).expect("ro open outside");
    let reloaded = app.reload_document(ro).expect("reload ro outside");
    let info = app.document(reloaded).expect("info after reload");
    assert!(
        info.read_only,
        "attack-ro-reload-outside-doc-stays-readonly: reloaded_read_only={} expected true",
        info.read_only
    );
    app.document_edited(reloaded, "outside\nrewritten-by-reload\n")
        .expect("edit after reload");
    let save_err = app.save_document(reloaded).expect_err("save refused");
    assert_eq!(save_err.code, ErrorCode::Permission);
    assert_eq!(
        std::fs::read(&path).expect("read bytes"),
        b"outside\n",
        "outside-root RO file must never be overwritten by reload+save"
    );
}

#[test]
fn attack_ro_revert_and_resolve_reload_stay_readonly() {
    let fx = make_fixture("w46-ro-revert-");
    let path = write_file(&fx.root, "e.rs", "fn e() {}\n");
    let app = plain_app(&fx.storage);
    let _project = open_untrusted(&app, &fx.root);
    let ro = app.open_document_read_only(&path).expect("ro open inside");
    let reverted = app.revert_document(ro).expect("revert ro");
    let info = app.document(reverted).expect("info after revert");
    assert!(
        info.read_only,
        "ro-revert: reverted_read_only={} expected true",
        info.read_only
    );
    app.document_edited(reverted, "fn e() { let z = 3; }\n")
        .expect("edit after revert");
    assert_eq!(
        app.save_document(reverted).expect_err("save refused").code,
        ErrorCode::Permission
    );
    assert_eq!(std::fs::read(&path).expect("read"), b"fn e() {}\n");
    let fx2 = make_fixture("w46-ro-resolve-");
    let path2 = write_file(&fx2.root, "e.rs", "fn e() {}\n");
    let app2 = plain_app(&fx2.storage);
    let _project2 = open_untrusted(&app2, &fx2.root);
    let ro2 = app2
        .open_document_read_only(&path2)
        .expect("ro open inside 2");
    let reloaded2 = app2
        .resolve_conflict(ro2, ConflictResolution::Reload)
        .expect("resolve reload ro");
    let info2 = app2.document(reloaded2).expect("info after resolve reload");
    assert!(
        info2.read_only,
        "attack-ro-resolve-conflict-reload-stays-readonly: reloaded_read_only={} expected true",
        info2.read_only
    );
    app2.document_edited(reloaded2, "fn e() { let w = 4; }\n")
        .expect("edit after resolve reload");
    assert_eq!(
        app2.save_document(reloaded2)
            .expect_err("save refused")
            .code,
        ErrorCode::Permission
    );
    assert_eq!(std::fs::read(&path2).expect("read"), b"fn e() {}\n");
}

#[test]
fn attack_ro_rename_then_close_clears_old_path_flag() {
    let fx = make_fixture("w46-ro-rename-");
    let a = write_file(&fx.root, "a.txt", "a\n");
    let b = fx.root.join("b.txt");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let ro = app.open_document_read_only(&a).expect("ro open a");
    app.rename_file(project, &a, &b).expect("rename ro doc");
    let info = app.document(ro).expect("info after rename");
    assert!(
        info.read_only,
        "renamed doc must stay read-only: read_only={}",
        info.read_only
    );
    assert_eq!(info.path, b);
    app.document_edited(ro, "a\nrewritten-at-b\n")
        .expect("edit renamed");
    assert_eq!(
        app.save_document(ro)
            .expect_err("save refused at new path")
            .code,
        ErrorCode::Permission
    );
    assert_eq!(std::fs::read(&b).expect("read b"), b"a\n");
    app.close_document(project, ro, DirtyPolicy::Discard)
        .expect("close renamed ro");
    write_file(&fx.root, "a.txt", "fresh a\n");
    let reopened = app.open_document(project, &a).expect("open recreated a");
    let after = app.document(reopened).expect("info recreated a").read_only;
    assert!(
        !after,
        "attack-ro-rename-then-close-clears-old-path-flag: recreated_a_read_only={after} expected false"
    );
}

#[test]
fn attack_eol_reopen_guessed_utf16le_keeps_crlf_bytes() {
    let fx = make_fixture("w46-guessed-u16-");
    let original = utf16le_bom("a\r\nb\r\n");
    let path = write_bytes(&fx.root, "x.txt", &original);
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let doc = app.open_document(project, &path).expect("open u16 case");
    let reopened = app
        .reopen_with_encoding(project, doc, Encoding::Guessed)
        .expect("reopen guessed");
    assert_eq!(reopened, doc);
    let info = app.document(doc).expect("info after reopen guessed");
    assert_eq!(info.eol, Eol::Crlf, "eol after guessed reopen");
    app.save_document(doc).expect("save after guessed reopen");
    let saved = std::fs::read(&path).expect("read saved bytes");
    assert_eq!(
        saved, original,
        "attack-eol-reopen-guessed-utf16le-keeps-crlf-bytes: saved_bytes={saved:?} original={original:?}"
    );
}

#[test]
fn attack_list_dir_nested_gitignore_in_subdir_applies() {
    let fx = make_fixture("w46-listdir-nested-");
    write_file(&fx.root, "keep.log", "keep\n");
    write_file(&fx.root, "other.log", "other\n");
    write_file(&fx.root, "build.txt", "b\n");
    write_file(&fx.root, "skip.tmp", "t\n");
    write_file(&fx.root, "build/inner.txt", "inner\n");
    write_file(&fx.root, "sub/keep.txt", "keep\n");
    write_file(&fx.root, "sub/ignored.txt", "ignored\n");
    write_file(&fx.root, "sub/nested.tmp", "nested\n");
    write_file(&fx.root, ".gitignore", "*.log\n!keep.log\nbuild/\n");
    write_file(&fx.root, "sub/.gitignore", "ignored.txt\n");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    app.update_settings(SettingsPatch {
        files_exclude: Some(vec!["*.tmp".to_string()]),
        ..SettingsPatch::default()
    })
    .expect("files exclude");
    let root_entries = app
        .list_dir(
            project,
            &fx.root,
            &ListOpts {
                show_hidden: false,
                use_ignore_rules: true,
            },
        )
        .expect("list root");
    let root_names: Vec<String> = root_entries.iter().map(|e| e.name.clone()).collect();
    assert!(
        root_names.contains(&"keep.log".to_string()),
        "root negation keeps keep.log: {root_names:?}"
    );
    assert!(
        !root_names.contains(&"other.log".to_string()),
        "root gitignore filters other.log: {root_names:?}"
    );
    assert!(
        !root_names.contains(&"build".to_string()),
        "root dir pattern filters build/: {root_names:?}"
    );
    let sub_path = fx.root.join("sub");
    let sub_entries = app
        .list_dir(
            project,
            &sub_path,
            &ListOpts {
                show_hidden: false,
                use_ignore_rules: true,
            },
        )
        .expect("list sub");
    let sub_names: Vec<String> = sub_entries.iter().map(|e| e.name.clone()).collect();
    assert!(
        sub_names.contains(&"keep.txt".to_string()),
        "keep.txt listed in sub: {sub_names:?}"
    );
    assert!(
        !sub_names.contains(&"ignored.txt".to_string()),
        "attack-list-dir-nested-gitignore-in-subdir-applies: sub_names={sub_names:?} must not contain ignored.txt"
    );
    assert!(
        !sub_names.contains(&"nested.tmp".to_string()),
        "files.exclude filters nested.tmp in sub: {sub_names:?}"
    );
}

#[test]
fn attack_ext_delete_clean_doc_in_renamed_folder_marks_deleted_on_disk() {
    let fx = make_fixture("w46-ext-delete-");
    write_file(&fx.root, "a.txt", "alpha\n");
    let c_path = write_file(&fx.root, "sub/c.txt", "charlie\n");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let _clean_keep = app
        .open_document(project, &fx.root.join("a.txt"))
        .expect("open a");
    let doc = app.open_document(project, &c_path).expect("open c");
    for _ in 0..25 {
        let _ = app.poll_events(Duration::from_millis(20));
    }
    let capi = fx.root.join("sub/capi1.txt");
    app.rename_file(project, &c_path, &capi)
        .expect("api rename c");
    std::fs::rename(&capi, fx.root.join("sub/capi13.txt")).expect("ext rename c");
    let doc_path = fx.root.join("sub/capi13.txt");
    {
        let deadline = Instant::now() + Duration::from_secs(30);
        while app.document(doc).is_ok_and(|i| i.path != doc_path) {
            for ev in app.poll_events(Duration::from_millis(20)) {
                if let AppEvent::MoveCandidates { doc: d, candidates } = &ev
                    && *d == doc
                    && candidates.iter().any(|c| c.path == doc_path)
                {
                    app.follow_move(doc, &doc_path)
                        .expect("W71: follow the offered chain-collapsed move");
                }
            }
            assert!(
                Instant::now() < deadline,
                "W71: api+external rename chain neither arrived as an explicit rename nor was offered"
            );
        }
    }
    std::fs::rename(fx.root.join("sub"), fx.root.join("folder6")).expect("folder rename 1");
    let folder6_path = fx.root.join("folder6/capi13.txt");
    settle_until(&app, || {
        app.document(doc)
            .map(|i| i.path == folder6_path)
            .unwrap_or(false)
    });
    std::fs::rename(fx.root.join("folder6"), fx.root.join("folder7")).expect("folder rename 2");
    let folder7_path = fx.root.join("folder7/capi13.txt");
    settle_until(&app, || {
        app.document(doc)
            .map(|i| i.path == folder7_path)
            .unwrap_or(false)
    });
    let info_before = app.document(doc).expect("info before delete");
    assert_eq!(info_before.path, folder7_path);
    assert!(!info_before.dirty, "doc must be clean before ext delete");
    std::fs::remove_file(&folder7_path).expect("ext delete episode 1");
    settle_until(&app, || {
        app.document(doc)
            .map(|i| i.conflict == ConflictView::DeletedOnDisk)
            .unwrap_or(false)
    });
    app.resolve_conflict(doc, ConflictResolution::KeepMine)
        .expect("keep mine episode 1");
    assert_eq!(
        app.document(doc).expect("info after keep mine").conflict,
        ConflictView::Clean,
        "consented deletion view clears after KeepMine"
    );
    std::fs::write(&folder7_path, "recreated\n").expect("ext recreate episode 1");
    settle_until(&app, || {
        app.document_text(doc)
            .map(|t| t == "recreated\n")
            .unwrap_or(false)
            && app
                .document(doc)
                .map(|i| i.conflict == ConflictView::Clean)
                .unwrap_or(false)
    });
    let renamed_path = fx.root.join("folder7/capi1312.txt");
    std::fs::rename(&folder7_path, &renamed_path).expect("ext rename recreated");
    settle_until(&app, || {
        app.document(doc)
            .map(|i| i.path == renamed_path)
            .unwrap_or(false)
    });
    std::fs::remove_file(&renamed_path).expect("ext delete episode 2");
    for _ in 0..250 {
        let _ = app.poll_events(Duration::from_millis(20));
        if app
            .document(doc)
            .map(|i| i.conflict == ConflictView::DeletedOnDisk)
            .unwrap_or(false)
        {
            break;
        }
    }
    let info = app.document(doc).expect("info after delete episode 2");
    assert_eq!(
        info.conflict,
        ConflictView::DeletedOnDisk,
        "trial-19 seq31 shape: clean doc deleted again after KeepMine+recreate must be DeletedOnDisk, got {:?} path={:?}",
        info.conflict,
        info.path
    );
}
