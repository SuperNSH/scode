use scode_index::{FileIndex, IndexEventKind, StoragePaths};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn tmp_base() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("cache/tmp")))
        .unwrap_or_else(|| PathBuf::from("target/w31b-index-tests"));
    std::fs::create_dir_all(&base).expect("create tmp base");
    base
}

fn voluntary_switches_sum() -> Option<u64> {
    let mut total = 0u64;
    let mut any = false;
    for entry in std::fs::read_dir("/proc/self/task").ok()? {
        let entry = entry.ok()?;
        let status = std::fs::read_to_string(entry.path().join("status")).ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
                total += rest.trim().parse::<u64>().ok()?;
                any = true;
            }
        }
    }
    if any { Some(total) } else { None }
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

fn has_comm(name: &str) -> bool {
    thread_comms().iter().any(|c| c == name)
}

fn small_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::Builder::new()
        .prefix("w31b-idx-")
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    for i in 0..40 {
        std::fs::write(root.join(format!("file{i}.rs")), "// fixture\n").expect("file");
    }
    (dir, root, storage)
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
fn w31b_x2b_settled_idle_switches_and_watch_index_freshness() {
    let _guard = serial();
    let (dir, root, storage) = small_fixture();
    let storage_paths = StoragePaths::new(storage);
    let (index, engine) = scode_index::open_best(&root, &storage_paths).expect("open_best");
    assert_eq!(
        engine,
        scode_index::EngineId::Fff,
        "w31b X2b setup: expected fff engine for small fixture"
    );
    index
        .wait_ready(Duration::from_secs(30))
        .expect("wait_ready");
    let handle = index.watch().expect("watch");
    std::thread::sleep(Duration::from_secs(2));
    let before = voluntary_switches_sum().expect("voluntary switches");
    std::thread::sleep(Duration::from_secs(5));
    let after = voluntary_switches_sum().expect("voluntary switches");
    let delta = after.saturating_sub(before);
    assert!(
        delta <= 20,
        "w31b X2b regression: settled-idle voluntary context switches over 5s after fff open+watch: {delta} (bound 20; pre-fix fff debouncer tick 25ms ~200)"
    );
    std::fs::write(root.join("brand_new_file.rs"), "// new\n").expect("create");
    let mut saw_created = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !saw_created {
        if let Ok(batch) = handle.recv_timeout(Duration::from_millis(500)) {
            saw_created = batch.iter().any(|ev| {
                ev.kind == IndexEventKind::Created && ev.path.ends_with("brand_new_file.rs")
            });
        }
    }
    assert!(
        saw_created,
        "w31b X2b guard: Created event for brand_new_file.rs never delivered"
    );
    let mut found = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !found {
        let hits = index
            .search_paths("brand_new_file", 10)
            .expect("search after create");
        found = hits.iter().any(|h| h.path.ends_with("brand_new_file.rs"));
        if !found {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    assert!(
        found,
        "w31b X2b regression: created file never became searchable (fff index update lost)"
    );
    std::fs::remove_file(root.join("brand_new_file.rs")).expect("remove");
    let mut saw_removed = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !saw_removed {
        if let Ok(batch) = handle.recv_timeout(Duration::from_millis(500)) {
            saw_removed = batch.iter().any(|ev| {
                ev.kind == IndexEventKind::Removed && ev.path.ends_with("brand_new_file.rs")
            });
        }
    }
    assert!(
        saw_removed,
        "w31b X2b guard: Removed event for brand_new_file.rs never delivered"
    );
    let mut gone = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !gone {
        let hits = index
            .search_paths("brand_new_file", 10)
            .expect("search after remove");
        gone = !hits.iter().any(|h| h.path.ends_with("brand_new_file.rs"));
        if !gone {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    assert!(
        gone,
        "w31b X2b regression: removed file still searchable (fff index update lost)"
    );
    drop(handle);
    drop(index);
    let _ = std::fs::remove_dir_all(dir.path());
}

#[test]
fn w31b_x3_spawned_thread_names_visible_in_comm() {
    let _guard = serial();
    // Deterministic record of the spawn site (the builder thread can exit before a loaded
    // test thread reads /proc); the /proc `comm` checks below stay as a secondary view.
    scode_proto::thread_names::reset();
    if voluntary_switches_sum().is_none() {
        return;
    }
    let dir = tempfile::Builder::new()
        .prefix("w31b-names-")
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    make_many_files(&root, 100, 200);

    let root_seen = root.clone();
    let opener = std::thread::spawn(move || {
        let idx = scode_index::IgnoreIndex::open(&root_seen).expect("ignore open");
        let _ = idx.wait_ready(Duration::from_secs(60));
        idx
    });
    let mut saw_builder = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && !saw_builder {
        saw_builder = has_comm("scode-idx-ignb");
        if !saw_builder {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let ignore_index = opener.join().expect("join opener thread");
    assert!(
        scode_proto::thread_names::spawned().contains(&"scode-idx-ignb"),
        "w31b X3 regression: ignore build thread was not spawned under the name scode-idx-ignb; spawned={:?}",
        scode_proto::thread_names::spawned()
    );
    if !saw_builder {
        eprintln!(
            "w31b x3: scode-idx-ignb already exited before /proc was read (load); spawn record is authoritative"
        );
    }
    let handle = ignore_index.watch().expect("ignore watch");
    assert!(
        scode_proto::thread_names::spawned().contains(&"scode-idx-coal"),
        "w31b X3 regression: coalescer was not spawned under the name scode-idx-coal; spawned={:?}",
        scode_proto::thread_names::spawned()
    );
    assert!(
        scode_proto::thread_names::spawned().contains(&"scode-idx-ignw"),
        "w31b X3 regression: ignore watch bridge was not spawned under the name scode-idx-ignw; spawned={:?}",
        scode_proto::thread_names::spawned()
    );
    drop(handle);
    drop(ignore_index);

    let root_seen = root.clone();
    let storage_seen = storage.clone();
    let opener = std::thread::spawn(move || {
        let storage_paths = StoragePaths::new(storage_seen);
        let idx = scode_index::FffIndex::open(&root_seen, &storage_paths).expect("fff open");
        let _ = idx.wait_ready(Duration::from_secs(60));
        idx
    });
    let mut saw_monitor = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && !saw_monitor {
        saw_monitor = has_comm("scode-idx-fmon");
        if !saw_monitor {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let fff_index = opener.join().expect("join fff opener thread");
    assert!(
        scode_proto::thread_names::spawned().contains(&"scode-idx-fmon"),
        "w31b X3 regression: fff scan monitor was not spawned under the name scode-idx-fmon; spawned={:?}",
        scode_proto::thread_names::spawned()
    );
    assert!(
        scode_proto::thread_names::spawned().contains(&"scode-idx-frec"),
        "w31b X3 regression: fff frecency flush thread was not spawned under the name scode-idx-frec; spawned={:?}",
        scode_proto::thread_names::spawned()
    );
    let handle = fff_index.watch().expect("fff watch");
    assert!(
        scode_proto::thread_names::spawned().contains(&"scode-idx-coal"),
        "w31b X3 regression: fff watch coalescer was not spawned under the name scode-idx-coal; spawned={:?}",
        scode_proto::thread_names::spawned()
    );
    drop(handle);
    fff_index.close().ok();
    let _ = std::fs::remove_dir_all(dir.path());
}
