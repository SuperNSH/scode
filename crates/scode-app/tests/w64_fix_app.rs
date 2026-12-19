use scode_app::{App, AppConfig, AppEvent};
use scode_workspace::ConflictView;
use std::path::PathBuf;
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
        .unwrap_or_else(|| PathBuf::from("target/w64-tests"));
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

fn open_ro(fx: &Fixture) -> (App, PathBuf, scode_app::DocHandle) {
    let file = fx.base.join("watched.txt");
    std::fs::write(&file, "v1\n").expect("write watched file");
    let app = App::new(AppConfig::with_storage_root(fx.storage.clone())).expect("App::new");
    let doc = app.open_document_read_only(&file).expect("open ro");
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let _ = app.poll_events(Duration::from_millis(20));
    }
    (app, file, doc)
}

fn settle_for(app: &App, wait: Duration) -> Vec<AppEvent> {
    let deadline = Instant::now() + wait;
    let mut all = Vec::new();
    while Instant::now() < deadline {
        all.extend(app.poll_events(Duration::from_millis(20)));
    }
    all
}

fn wait_for_state(app: &App, wait: Duration, mut ready: impl FnMut() -> bool) -> Vec<AppEvent> {
    let deadline = Instant::now() + wait;
    let mut all = Vec::new();
    while Instant::now() < deadline {
        all.extend(app.poll_events(Duration::from_millis(20)));
        if ready() {
            break;
        }
    }
    all
}

/// W71: rename + atomic replace of the new name + old-name recreation
/// inside one window. With an explicit rename visible the watcher follows
/// and the document shows the replaced bytes; without one the recreated
/// old name is a fact about the watched path and the document shows its
/// bytes. Either way the document is never Clean with text that differs
/// from the file at its own path, and nothing is guessed.
#[test]
fn w71_detached_ro_old_name_recreate_after_replace_is_never_stale_clean() {
    for temp in [".renamed.tmp", "tmp.txt"] {
        let fx = make_fixture(&format!("w71-ro-old-recreate-{temp}-"));
        let (app, file, doc) = open_ro(&fx);
        let dir = file.parent().unwrap().to_path_buf();
        let renamed = dir.join("renamed.txt");
        let tmp = dir.join(temp);
        std::fs::rename(&file, &renamed).unwrap();
        std::fs::write(&tmp, "v2\n").unwrap();
        std::fs::rename(&tmp, &renamed).unwrap();
        std::fs::write(&file, "old-recreated\n").unwrap();
        let events = wait_for_state(&app, Duration::from_secs(8), || {
            app.document(doc).is_ok_and(|info| {
                info.path == renamed
                    || app.document_text(doc).ok().as_deref() == Some("old-recreated\n")
            })
        });
        let info = app.document(doc).expect("info");
        let text = app.document_text(doc).unwrap_or_default();
        assert_eq!(info.conflict, ConflictView::Clean, "events={events:?}");
        let disk = std::fs::read_to_string(&info.path).unwrap();
        assert_eq!(text, disk, "events={events:?}");
        assert!(
            (info.path == renamed && text == "v2\n")
                || (info.path == file && text == "old-recreated\n"),
            "events={events:?} path={:?} text={text:?}",
            info.path
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "old-recreated\n");
        assert_eq!(std::fs::read_to_string(&renamed).unwrap(), "v2\n");
    }
}

#[test]
fn w64_04_detached_ro_rename_delete_unrelated_sibling_overwrite_no_repath() {
    let fx = make_fixture("w64-ro-sibling-overwrite-");
    let (app, file, doc) = open_ro(&fx);
    let dir = file.parent().unwrap().to_path_buf();
    let renamed = dir.join("renamed.txt");
    let sibling = dir.join("sibling.txt");
    std::fs::write(&sibling, "sib1\n").unwrap();
    std::fs::rename(&file, &renamed).unwrap();
    std::fs::remove_file(&renamed).unwrap();
    std::fs::remove_file(&sibling).unwrap();
    std::fs::write(&sibling, "sib2\n").unwrap();
    let events = settle_for(&app, Duration::from_secs(3));
    let info = app.document(doc).expect("info");
    let text = app.document_text(doc).unwrap_or_default();
    let saw_rescan = events
        .iter()
        .any(|ev| matches!(ev, AppEvent::RescanNeeded { .. }));
    assert_eq!(info.path, file, "events={events:?}");
    assert_eq!(text, "v1\n", "events={events:?}");
    assert!(
        info.conflict == ConflictView::DeletedOnDisk || saw_rescan,
        "events={events:?}"
    );
    assert_ne!(info.path, sibling);
    assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "sib2\n");
}
