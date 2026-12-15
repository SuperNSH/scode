use scode_index::{FileIndex, IgnoreIndex, IndexEvent};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn probe_dir(tag: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
            home.join("cache/tmp")
        });
    base.join(format!("w33-probe-{tag}-{}", std::process::id()))
}

fn wait_for_event(handle: &scode_index::WatchHandle, name: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut seen: Vec<PathBuf> = Vec::new();
    while Instant::now() < deadline {
        match handle.recv_timeout(Duration::from_millis(500)) {
            Ok(batch) => {
                for ev in &batch {
                    seen.push(ev.path.clone());
                }
                if batch.iter().any(|ev: &IndexEvent| ev.path.file_name().map(|n| n == name).unwrap_or(false)) {
                    return true;
                }
            }
            Err(_) => continue,
        }
    }
    println!("OBSERVE wait_for_event missing {name} seen={seen:?}");
    false
}

pub fn restart() -> i32 {
    let mut failures = 0usize;
    let root = probe_dir("watch").join("root");
    let _ = std::fs::remove_dir_all(root.parent().expect("parent"));
    std::fs::create_dir_all(&root).expect("root");
    std::fs::write(root.join("a.rs"), "fn a() {}\n").expect("write a");
    let index = IgnoreIndex::open(&root).expect("open index");
    index.wait_ready(Duration::from_secs(30)).expect("ready");
    let handle = index.watch().expect("watch 1");
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(root.join("b.rs"), "fn b() {}\n").expect("write b");
    let ok_b = wait_for_event(&handle, "b.rs", Duration::from_secs(10));
    println!("{} first-watch-event b.rs ok={ok_b}", if ok_b { "PASS" } else { "FAIL" });
    if !ok_b { failures += 1; }
    drop(handle);
    let handle2 = index.watch().expect("watch 2 after drop");
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(root.join("d.rs"), "fn d() {}\n").expect("write d");
    let ok_d = wait_for_event(&handle2, "d.rs", Duration::from_secs(10));
    println!("{} restart-watch-event d.rs ok={ok_d}", if ok_d { "PASS" } else { "FAIL" });
    if !ok_d { failures += 1; }
    drop(handle2);
    for cycle in 0..5 {
        let name = format!("cycle{cycle}.rs");
        let started = Instant::now();
        let h = index.watch().expect("watch cycle");
        drop(h);
        let h = index.watch().expect("watch cycle second");
        std::fs::write(root.join(&name), "fn c() {}\n").expect("write cycle");
        let ok = wait_for_event(&h, &name, Duration::from_secs(10));
        println!(
            "{} rapid-drop-rewatch cycle={cycle} ok={ok} elapsed_ms={}",
            if ok { "PASS" } else { "FAIL" },
            started.elapsed().as_millis()
        );
        if !ok { failures += 1; }
        drop(h);
    }
    let handle3 = index.watch().expect("watch in-flight drop");
    std::fs::write(root.join("inflight.rs"), "fn i() {}\n").expect("write inflight");
    drop(handle3);
    let handle4 = index.watch().expect("watch after inflight drop");
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(root.join("after.rs"), "fn after() {}\n").expect("write after");
    let ok_after = wait_for_event(&handle4, "after.rs", Duration::from_secs(10));
    println!("{} drop-during-window-then-rewatch ok={ok_after}", if ok_after { "PASS" } else { "FAIL" });
    if !ok_after { failures += 1; }
    drop(handle4);
    let _ = index.close();
    let _ = std::fs::remove_dir_all(root.parent().expect("parent"));
    println!("watch-restart failures={failures}");
    if failures == 0 { 0 } else { 1 }
}

