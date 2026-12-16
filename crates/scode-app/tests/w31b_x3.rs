use scode_app::{App, AppConfig, TrustDecision};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn tmp_base() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("cache/tmp")))
        .unwrap_or_else(|| PathBuf::from("target/w31b-app-tests"));
    std::fs::create_dir_all(&base).expect("create tmp base");
    base
}

fn thread_comms() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/proc/self/task") {
        for entry in rd.flatten() {
            if let Ok(comm) = std::fs::read_to_string(entry.path().join("comm")) {
                out.push(comm.trim().to_string());
            }
        }
    }
    out
}

fn make_many_files(root: &Path, dirs: usize, per_dir: usize) {
    for d in 0..dirs {
        let sub = root.join(format!("d{d}"));
        std::fs::create_dir_all(&sub).expect("dir");
        for f in 0..per_dir {
            std::fs::write(sub.join(format!("f{f}.rs")), "// fixture\n").expect("file");
        }
    }
}

#[test]
fn w31b_x3_project_installer_thread_names_visible_in_comm() {
    let dir = tempfile::Builder::new()
        .prefix("w31b-app-")
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    make_many_files(&root, 100, 200);
    scode_proto::thread_names::reset();
    let app = App::new(AppConfig::with_storage_root(storage)).expect("App::new");
    let mut saw_installer = false;
    let mut saw_watcher = false;
    let started = Instant::now();
    let _project = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("open project");
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && !(saw_installer && saw_watcher) {
        for comm in thread_comms() {
            if comm == "scode-app-inst" {
                saw_installer = true;
            }
            if comm == "scode-app-watch" {
                saw_watcher = true;
            }
        }
        if saw_installer && saw_watcher {
            break;
        }
        let _ = app.poll_events(Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(1));
    }
    let _ = started;
    assert!(
        scode_proto::thread_names::spawned().contains(&"scode-app-inst"),
        "w31b X3 regression: project installer was not spawned under the name scode-app-inst; spawned={:?}",
        scode_proto::thread_names::spawned()
    );
    assert!(
        scode_proto::thread_names::spawned().contains(&"scode-app-watch"),
        "w31b X3 regression: project watcher thread was not spawned under the name scode-app-watch; spawned={:?}",
        scode_proto::thread_names::spawned()
    );
    let _ = app.poll_events(Duration::from_millis(50));
    let _ = std::fs::remove_dir_all(dir.path());
}
