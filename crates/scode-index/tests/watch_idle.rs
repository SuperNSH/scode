mod common;

use common::{TestDir, write};
use scode_index::{FileIndex, IgnoreIndex};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
fn voluntary_switches_by_tid() -> HashMap<u64, u64> {
    let mut out = HashMap::new();
    let Ok(entries) = std::fs::read_dir("/proc/self/task") else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(tid) = entry.file_name().to_string_lossy().parse::<u64>() else {
            continue;
        };
        let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
            continue;
        };
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:")
                && let Ok(value) = rest.trim().parse::<u64>()
            {
                out.insert(tid, value);
            }
        }
    }
    out
}

#[cfg(target_os = "linux")]
#[test]
fn ignore_watch_threads_block_when_idle_and_exit_on_drop() {
    let dir = TestDir::new("watch-idle");
    let root = dir.sub("root");
    write(&root.join("a.rs"), "fn a() {}");
    write(&root.join("b.rs"), "fn b() {}");
    let index = IgnoreIndex::open(&root).unwrap();
    index.wait_ready(Duration::from_secs(30)).unwrap();
    let before_tids: HashSet<u64> = voluntary_switches_by_tid().into_keys().collect();
    let handle = index.watch().unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let spawned = voluntary_switches_by_tid();
    let watch_tids: Vec<u64> = spawned
        .keys()
        .filter(|tid| !before_tids.contains(tid))
        .copied()
        .collect();
    assert!(
        !watch_tids.is_empty(),
        "watch() created no observable threads"
    );
    let start: HashMap<u64, u64> = watch_tids
        .iter()
        .filter_map(|tid| spawned.get(tid).map(|value| (*tid, *value)))
        .collect();
    std::thread::sleep(Duration::from_secs(2));
    let ended = voluntary_switches_by_tid();
    let mut delta = 0u64;
    for tid in &watch_tids {
        let end_value = ended
            .get(tid)
            .copied()
            .unwrap_or_else(|| panic!("watch thread {tid} exited while its handle was alive"));
        delta += end_value.saturating_sub(start.get(tid).copied().unwrap_or(end_value));
    }
    assert!(
        delta <= 10,
        "voluntary context switches over 2s idle window across {} watch threads: {delta}",
        watch_tids.len()
    );
    drop(handle);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let present = voluntary_switches_by_tid();
        let remaining: Vec<u64> = watch_tids
            .iter()
            .filter(|tid| present.contains_key(tid))
            .copied()
            .collect();
        if remaining.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "watch threads still present after handle drop: {remaining:?}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    index.close().unwrap();
}
