//! Audit v3 red-first regressions for `scode-app` (H1, H2, M2-M5,
//! M48 and the app LOWs), written against the public API only so they
//! compile — and fail — on the unfixed code.

use scode_app::{
    App, AppConfig, AppEvent, ConflictResolution, DocHandle, OpenOpts, ProjectHandle, SharedSink,
    TrustDecision, classify::ResourceKind, classify_bytes,
};
use scode_proto::{DocId, DocumentSource};
use scode_workspace::{BackupManager, FaultInjectingFs, FaultStep, LocalFs, StoragePaths};
use scode_workspace::{ConflictView, Encoding};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn tmp_base() -> PathBuf {
    std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"))
}

fn scratch(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = tmp_base().join(format!("audit-v3-{label}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn settle(app: &App, _project: ProjectHandle) {
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        let _ = app.poll_events(Duration::from_millis(20));
    }
}

fn build(dir: &Path) -> App {
    App::new(AppConfig::with_storage_root(dir.join("storage"))).expect("app")
}

fn open_fixture(app: &App, root: &Path) -> (PathBuf, ProjectHandle) {
    let project = app
        .open_project(root, TrustDecision::Untrusted)
        .expect("open project");
    settle(app, project);
    (root.to_path_buf(), project)
}

fn fixture(label: &str) -> (App, PathBuf, ProjectHandle) {
    let dir = scratch(label);
    let root = dir.join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let app = build(&dir);
    let (root, project) = open_fixture(&app, &root);
    (app, root, project)
}

fn open_shared(
    app: &App,
    project: ProjectHandle,
    path: &Path,
    doc_id: u32,
    text: &str,
) -> (DocHandle, scode_app::testing::ShadowFakeDocument) {
    let fake = scode_app::testing::ShadowFakeDocument::new(DocId::new(doc_id), text);
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let sink: SharedSink = Arc::new(Mutex::new(fake.clone()));
    let doc = app
        .open_document_shared(project, path, &OpenOpts::default(), source, sink)
        .expect("open shared");
    (doc, fake)
}

fn conflicts(events: &[AppEvent], doc: DocHandle) -> Vec<ConflictView> {
    events
        .iter()
        .filter_map(|event| match event {
            AppEvent::Conflict { doc: d, view } if *d == doc => Some(*view),
            _ => None,
        })
        .collect()
}

fn poll_until(
    app: &App,
    mut done: impl FnMut(&[AppEvent]) -> bool,
    max: Duration,
) -> Vec<AppEvent> {
    let deadline = Instant::now() + max;
    let mut all = Vec::new();
    while Instant::now() < deadline {
        let events = app.poll_events(Duration::from_millis(20));
        let hit = done(&events);
        all.extend(events);
        if hit {
            return all;
        }
    }
    all
}

#[test]
fn h1_app_save_refuses_an_external_write_no_watcher_event_covered() {
    let (app, root, project) = fixture("h1-app");
    let dirty = root.join("dirty.txt");
    std::fs::write(&dirty, "v1").unwrap();
    let doc = app.open_document(project, &dirty).unwrap();
    app.document_edited(doc, "mine").unwrap();
    let clean = root.join("clean.txt");
    std::fs::write(&clean, "v1").unwrap();
    let clean_doc = app.open_document(project, &clean).unwrap();
    std::fs::write(&dirty, "v2-external").unwrap();
    std::fs::write(&clean, "v2-external").unwrap();
    let err = app.save_document(doc).unwrap_err();
    assert_eq!(err.code, scode_proto::ErrorCode::Conflict, "{err}");
    assert_eq!(std::fs::read_to_string(&dirty).unwrap(), "v2-external");
    let err = app.save_document(clean_doc).unwrap_err();
    assert_eq!(err.code, scode_proto::ErrorCode::Conflict, "{err}");
    assert_eq!(std::fs::read_to_string(&clean).unwrap(), "v2-external");
    app.resolve_conflict(doc, ConflictResolution::KeepMine)
        .unwrap();
    app.save_document(doc).unwrap();
    assert_eq!(std::fs::read_to_string(&dirty).unwrap(), "mine");
}

#[test]
fn h2_app_latin1_save_with_unmappable_character_is_refused() {
    let (app, root, project) = fixture("h2-app");
    let path = root.join("latin1.txt");
    std::fs::write(&path, b"caf\xe9\n").unwrap();
    let doc = app.open_document(project, &path).unwrap();
    app.document_edited(doc, "caf\u{e9} \u{1F600}\n").unwrap();
    let err = app.save_document(doc).unwrap_err();
    assert_eq!(err.code, scode_proto::ErrorCode::Encoding, "{err}");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"caf\xe9\n",
        "the file was rewritten with a substitute"
    );
}

#[test]
fn m5_new_unsaved_shared_document_is_not_reported_deleted_and_saves() {
    let (app, root, project) = fixture("m5");
    let path = root.join("notes.txt");
    let (doc, _fake) = open_shared(&app, project, &path, 7, "hello");
    // Any watcher batch runs the sweep over every open document.
    std::fs::write(root.join("unrelated.txt"), "x").unwrap();
    let events = poll_until(
        &app,
        |events| {
            events
                .iter()
                .any(|e| matches!(e, AppEvent::FileChanged { .. }))
        },
        Duration::from_secs(5),
    );
    let _ = app.poll_events(Duration::from_millis(300));
    assert!(
        conflicts(&events, doc).is_empty(),
        "a brand-new unsaved document was reported removed: {events:?}"
    );
    assert_eq!(app.document(doc).unwrap().conflict, ConflictView::Clean);
    app.save_document(doc)
        .expect("first save of a new document");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
}

#[test]
fn m3_reload_refusal_keeps_the_document_and_its_text() {
    let (app, root, project) = fixture("m3");
    let path = root.join("c.txt");
    std::fs::write(&path, "text").unwrap();
    let doc = app.open_document(project, &path).unwrap();
    // NUL-free, so only the router (not the binary check) refuses it.
    std::fs::write(&path, b"%PDF-1.4\n1 0 obj\n").unwrap();
    let err = app.reload_document(doc).unwrap_err();
    assert_eq!(err.code, scode_proto::ErrorCode::Unsupported, "{err}");
    assert!(
        app.document(doc).is_ok(),
        "the document was closed by the refused reload"
    );
    assert_eq!(app.document_text(doc).unwrap(), "text");
    assert!(app.documents(project).iter().any(|d| d.handle == doc));
}

#[test]
fn m3_shared_document_reload_stays_attached_and_replaces_dirty_text() {
    let (app, root, project) = fixture("m3-shared");
    let path = root.join("d.txt");
    std::fs::write(&path, "one").unwrap();
    let (doc, fake) = open_shared(&app, project, &path, 9, "one");
    std::fs::write(&path, "two").unwrap();
    let reloaded = app.reload_document(doc).expect("reload shared");
    assert_eq!(
        reloaded, doc,
        "the shared document came back detached under a new handle"
    );
    assert_eq!(app.document_text(doc).unwrap(), "two");
    assert_eq!(fake.text(), "two");
    fake.insert_utf16(3, " edited").unwrap();
    assert!(fake.is_dirty());
    std::fs::write(&path, "three").unwrap();
    app.reload_document(doc).unwrap();
    assert_eq!(
        fake.text(),
        "three",
        "a dirty shared document was not resynced"
    );
    assert!(!fake.is_dirty());
}

#[test]
fn m4_automatic_reload_refuses_a_binary_replacement() {
    let (app, root, project) = fixture("m4");
    let path = root.join("e.txt");
    std::fs::write(&path, "text").unwrap();
    let doc = app.open_document(project, &path).unwrap();
    std::fs::write(&path, b"\x00\x01\x02\x00binary").unwrap();
    let events = poll_until(
        &app,
        |events| conflicts(events, doc).len() == 1,
        Duration::from_secs(5),
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)),
        "a binary file was pushed into the editor: {events:?}"
    );
    assert_eq!(app.document_text(doc).unwrap(), "text");
    assert_eq!(
        conflicts(&events, doc).first(),
        Some(&ConflictView::ChangedOnDisk),
        "the replacement must surface as a conflict: {events:?}"
    );
}

#[test]
fn m2_pdf_marker_must_lead_or_the_header_must_be_binary() {
    for (bytes, pdf) in [
        (&b"%PDF-1.4\n1 0 obj\n"[..], true),
        (&b"\n \t%PDF-1.7\n"[..], true),
        (&b"junk before %PDF-1.4\n\x00\x01\xff"[..], true),
        (&b"junk %PDF-1.4 but all ascii text\n"[..], false),
        (
            &b"// docs: see %PDF- in the spec\nfn main() {}\n"[..],
            false,
        ),
        (include_bytes!("../src/project.rs"), false),
        (include_bytes!("../src/classify.rs"), false),
        (include_bytes!("../src/poll.rs"), false),
    ] {
        let kind = classify_bytes(bytes, bytes.len() as u64);
        assert_eq!(
            matches!(kind, ResourceKind::Pdf { .. }),
            pdf,
            "{kind:?} for {:?}",
            String::from_utf8_lossy(&bytes[..bytes.len().min(40)])
        );
    }
}

#[test]
fn low_new_file_refused_by_the_router_leaves_no_file_behind() {
    let (app, root, project) = fixture("new-file");
    let path = root.join("doc.pdf");
    let err = app
        .new_file(project, &path, "%PDF-1.4\n1 0 obj\ntrailer")
        .unwrap_err();
    assert_eq!(err.code, scode_proto::ErrorCode::Unsupported, "{err}");
    assert!(!path.exists(), "the refused file was left on disk");
}

#[cfg(unix)]
#[test]
fn low_delete_file_failure_keeps_the_documents_open() {
    use std::os::unix::fs::PermissionsExt as _;
    let (app, root, project) = fixture("delete-file");
    let path = root.join("f.txt");
    std::fs::write(&path, "x").unwrap();
    let doc = app.open_document(project, &path).unwrap();
    let storage = root.parent().unwrap().join("storage");
    std::fs::set_permissions(&storage, std::fs::Permissions::from_mode(0o500)).unwrap();
    let result = app.delete_file(project, &path, scode_app::DirtyPolicy::Discard);
    std::fs::set_permissions(&storage, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(result.is_err(), "the trash move should have failed");
    assert!(
        app.document(doc).is_ok(),
        "the document was closed although the delete failed"
    );
}

#[test]
fn low_update_settings_reports_a_failed_settings_write() {
    let dir = scratch("settings");
    let root = dir.join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let fs = FaultInjectingFs::failing(
        LocalFs::with_trash_root(dir.join("trash")),
        FaultStep::BeforeWrite,
    );
    let mut config = AppConfig::with_storage_root(dir.join("storage"));
    config.fs = Some(Arc::new(fs));
    let app = App::new(config).expect("app");
    let patch = scode_app::SettingsPatch {
        tab_size: Some(7),
        ..Default::default()
    };
    let err = app.update_settings(patch).unwrap_err();
    assert_eq!(err.code, scode_proto::ErrorCode::Io, "{err}");
    assert_ne!(
        app.settings().tab_size,
        7,
        "the change was applied without being written"
    );
}

#[cfg(unix)]
#[test]
fn low_save_refuses_a_symlink_swapped_in_after_open() {
    let (app, root, project) = fixture("symlink-swap");
    let path = root.join("g.txt");
    let other = root.join("other.txt");
    std::fs::write(&path, "v1").unwrap();
    std::fs::write(&other, "untouched").unwrap();
    let doc = app.open_document(project, &path).unwrap();
    app.document_edited(doc, "mine").unwrap();
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&other, &path).unwrap();
    let err = app.save_document(doc).unwrap_err();
    assert_eq!(err.code, scode_proto::ErrorCode::Conflict, "{err}");
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "untouched");
}

#[test]
fn low_external_reload_keeps_the_explicit_encoding_choice() {
    let (app, root, project) = fixture("encoding-choice");
    let path = root.join("h.txt");
    std::fs::write(&path, "abc\n").unwrap();
    let doc = app.open_document(project, &path).unwrap();
    app.reopen_with_encoding(project, doc, Encoding::Latin1)
        .unwrap();
    let _ = app.poll_events(Duration::from_millis(200));
    std::fs::write(&path, b"caf\xc3\xa9\n").unwrap();
    let events = poll_until(
        &app,
        |_| {
            app.document_text(doc)
                .map(|t| t != "abc\n")
                .unwrap_or(false)
        },
        Duration::from_secs(5),
    );
    assert_eq!(
        app.document_text(doc).unwrap(),
        "caf\u{c3}\u{a9}\n",
        "{events:?}"
    );
    assert_eq!(app.document(doc).unwrap().encoding, Encoding::Latin1);
}

#[test]
fn m6_project_open_removes_backups_expired_24h_after_their_save() {
    let dir = scratch("m6-cleanup");
    let root = dir.join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let storage = dir.join("storage");
    let backups = BackupManager::new(StoragePaths::with_root(storage.clone()).backups_dir());
    let doc = root.join("old.txt");
    std::fs::write(&doc, "v0").unwrap();
    let backup = backups.backup_before_first_write(&doc, b"v0", 10).unwrap();
    backups.mark_saved(&doc, 10).unwrap();
    assert!(backup.exists());
    let app = build(&dir);
    let (_, _project) = open_fixture(&app, &root);
    assert!(!backup.exists(), "an expired backup survived project open");
}

#[cfg(target_os = "linux")]
#[test]
fn m48_project_open_adds_no_second_recursive_watch() {
    fn inotify_watches() -> usize {
        let mut total = 0;
        for entry in std::fs::read_dir("/proc/self/fd").unwrap().flatten() {
            let info = std::fs::read_to_string(format!(
                "/proc/self/fdinfo/{}",
                entry.file_name().to_string_lossy()
            ))
            .unwrap_or_default();
            total += info
                .lines()
                .filter(|line| line.starts_with("inotify wd:"))
                .count();
        }
        total
    }
    let dir = scratch("m48");
    let root = dir.join("proj");
    for i in 0..40 {
        std::fs::create_dir_all(root.join(format!("sub{i}/inner"))).unwrap();
    }
    let before = inotify_watches();
    let app = build(&dir);
    let (_, _project) = open_fixture(&app, &root);
    std::thread::sleep(Duration::from_millis(300));
    let _ = app.poll_events(Duration::from_millis(100));
    let added = inotify_watches().saturating_sub(before);
    // One recursive project watch plus the index's own: 228 pre-fix
    // (a second full recursive settings watch), 121 after.
    assert!(
        added <= 160,
        "two recursive watches of a 40-folder project were installed: +{added} watches"
    );
}
