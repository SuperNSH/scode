use scode_app::{App, AppConfig, AppEvent, DocHandle, TrustDecision};
use scode_workspace::ConflictView;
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
        .unwrap_or_else(|| PathBuf::from("target/w60-tests"));
    std::fs::create_dir_all(&base).expect("create tmp base");
    base
}

struct Fixture {
    _dir: tempfile::TempDir,
    base: PathBuf,
    storage: PathBuf,
}

fn make_fixture(label: &str) -> Fixture {
    let dir = tempfile::Builder::new()
        .prefix(label)
        .tempdir_in(tmp_base())
        .expect("tempdir under TMPDIR");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&storage).expect("create storage root");
    Fixture {
        base: dir.path().to_path_buf(),
        _dir: dir,
        storage,
    }
}

fn write_file(base: &Path, name: &str, content: &str) -> PathBuf {
    let path = base.join(name);
    std::fs::write(&path, content).expect("write fixture file");
    path
}

fn plain_app(storage: &Path) -> App {
    App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("App::new")
}

fn poll_until(
    app: &App,
    timeout: Duration,
    mut pred: impl FnMut(&AppEvent) -> bool,
) -> Vec<AppEvent> {
    let deadline = Instant::now() + timeout;
    let mut all = Vec::new();
    while Instant::now() < deadline {
        for ev in app.poll_events(Duration::from_millis(20)) {
            let hit = pred(&ev);
            all.push(ev);
            if hit {
                return all;
            }
        }
    }
    all
}

fn settle(app: &App, secs: u64) -> Vec<AppEvent> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut all = Vec::new();
    while Instant::now() < deadline {
        all.extend(app.poll_events(Duration::from_millis(20)));
    }
    all
}

/// W71: a rename whose explicit event the debouncer loses inside the
/// same window as an atomic replace of the destination is never guessed
/// by the single-file watcher: either the explicit rename is visible
/// and followed, or the watcher rescans and the app surfaces the watched
/// file as `DeletedOnDisk`; the read-only document then follows the
/// destination explicitly (nothing is written) and shows its bytes.
#[test]
fn w71_detached_ro_same_batch_rename_and_atomic_replace_is_surfaced_and_followable() {
    let fx = make_fixture("w71-ro-atomic-");
    let file = write_file(&fx.base, "watched.txt", "v1\n");
    let app = plain_app(&fx.storage);
    let doc = app.open_document_read_only(&file).expect("open ro");
    settle(&app, 2);
    let renamed = fx.base.join("watched2.txt");
    let tmp = fx.base.join(".watched2.tmp");
    std::fs::rename(&file, &renamed).expect("rename watched file");
    std::fs::write(&tmp, "v2\n").expect("write temp replacement");
    std::fs::rename(&tmp, &renamed).expect("atomic replace renamed file");
    let mut saw_rescan = false;
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        for ev in app.poll_events(Duration::from_millis(20)) {
            saw_rescan |= matches!(ev, AppEvent::RescanNeeded { .. });
        }
        let followed = app.document(doc).is_ok_and(|i| i.path == renamed);
        let surfaced = saw_rescan
            && app
                .document(doc)
                .is_ok_and(|i| i.path == file && i.conflict == ConflictView::DeletedOnDisk);
        if followed || surfaced {
            break;
        }
    }
    let info = app.document(doc).expect("info");
    if info.path == file {
        assert!(
            saw_rescan && info.conflict == ConflictView::DeletedOnDisk,
            "no explicit rename: the vanished watched file must be surfaced, never a silent stay: {info:?}"
        );
        assert_eq!(app.document_text(doc).unwrap_or_default(), "v1\n");
        app.follow_move(doc, &renamed)
            .expect("W71: explicit follow of the replaced destination");
    }
    let info = app.document(doc).expect("info after follow");
    assert_eq!(info.path, renamed);
    assert_eq!(info.conflict, ConflictView::Clean);
    assert!(info.read_only);
    assert_eq!(app.document_text(doc).unwrap_or_default(), "v2\n");
    assert_eq!(std::fs::read_to_string(&renamed).unwrap(), "v2\n");
    assert!(!file.exists());
}

#[test]
fn w60_01_real_watcher_directory_rename_to_backup_shape_stays_deleted_at_source() {
    let fx = make_fixture("w60-dir-backup-");
    let root = fx.base.join("proj");
    let d = root.join("d");
    std::fs::create_dir_all(&d).expect("create dir");
    let source = d.join("a.txt");
    std::fs::write(&source, "v1\n").expect("write source");
    let app = plain_app(&fx.storage);
    let p = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("open project");
    let doc: DocHandle = app.open_document(p, &source).expect("open doc");
    settle(&app, 2);
    let backup_dir = root.join("d~");
    let backup_file = backup_dir.join("a.txt");
    std::fs::rename(&d, &backup_dir).expect("rename dir to backup shape");
    poll_until(
        &app,
        Duration::from_secs(8),
        |ev| matches!(ev, AppEvent::Conflict { doc: d, view: ConflictView::DeletedOnDisk } if *d == doc),
    );
    let info = app.document(doc).expect("info");
    assert_eq!(info.path, source);
    assert_eq!(info.conflict, ConflictView::DeletedOnDisk);
    assert_eq!(std::fs::read_to_string(&backup_file).unwrap(), "v1\n");
}
