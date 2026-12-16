use scode_app::{App, AppConfig, AppEvent};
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
        .unwrap_or_else(|| PathBuf::from("target/w62-tests"));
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

#[test]
fn w62_03_detached_ro_unrelated_sibling_create_does_not_repath_doc() {
    let fx = make_fixture("w62-ro-hijack-");
    let file = write_file(&fx.base, "watched.txt", "v1\n");
    let app = plain_app(&fx.storage);
    let doc = app.open_document_read_only(&file).expect("open ro");
    settle(&app, 2);
    let renamed = fx.base.join("renamed.txt");
    let sibling = fx.base.join("sibling.txt");
    std::fs::rename(&file, &renamed).expect("rename watched file");
    std::fs::remove_file(&renamed).expect("delete renamed file");
    std::fs::write(&sibling, "sib\n").expect("write unrelated sibling");
    let events = poll_until(&app, Duration::from_secs(8), |ev| {
        matches!(ev, AppEvent::RescanNeeded { .. })
    });
    let info = app.document(doc).expect("info");
    assert_eq!(info.path, file);
    assert_eq!(app.document_text(doc).unwrap_or_default(), "v1\n");
    assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "sib\n");
    assert!(
        events
            .iter()
            .any(|ev| matches!(ev, AppEvent::RescanNeeded { .. })),
        "W62-03 regression: expected RescanNeeded, got {events:?}"
    );
}
