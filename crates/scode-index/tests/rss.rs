#![cfg(feature = "fff")]
//! RSS budget check (ADR-0010: <= 80 MB overhead at 200k files).
//! Ignored by default because it builds a 200k-file fixture under
//! `$HOME/cache/w5-index-fixtures`; run explicitly with
//! `cargo test -p scode-index --test rss -- --ignored --nocapture`.
//! Method: VmRSS delta between just-before-open and after
//! `wait_ready` + one search, on Linux.

use scode_index::{FffIndex, FileIndex, StoragePaths};
use std::path::{Path, PathBuf};
use std::time::Duration;

const N: usize = 200_000;
const BUDGET_BYTES: u64 = 80 * 1024 * 1024;

fn fixture_root() -> PathBuf {
    let home = std::env::var("HOME").expect("HOME set");
    PathBuf::from(home).join("cache/w5-index-fixtures/rss-200k")
}

fn ensure_fixture(root: &Path) {
    let marker = root.join(".complete-200k");
    if marker.exists() {
        return;
    }
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root).unwrap();
    for d in 0..200 {
        for m in 0..10 {
            let dir = root.join(format!("pkg{d}/src{m}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..N / 2000 {
                std::fs::write(dir.join(format!("module_{f}.rs")), "// fixture\n").unwrap();
            }
        }
    }
    std::fs::write(&marker, "200k\n").unwrap();
}

fn vmrss() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("status");
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest.split_whitespace().next().unwrap().parse().unwrap();
            return kb * 1024;
        }
    }
    0
}

#[test]
#[ignore = "200k fixture; run explicitly --ignored"]
fn rss_200k_within_80mb() {
    let root = fixture_root();
    ensure_fixture(&root);
    let storage_root = root.parent().unwrap().join("rss-200k-storage");
    let _ = std::fs::remove_dir_all(&storage_root);
    let storage = StoragePaths::new(&storage_root);
    let before = vmrss();
    let index = FffIndex::open(&root, &storage).unwrap();
    let stats = index.wait_ready(Duration::from_secs(300)).unwrap();
    assert!(stats.complete, "{stats:?}");
    let _ = index.search_paths("module_42", 10).unwrap();
    let after = vmrss();
    let delta = after.saturating_sub(before);
    eprintln!(
        "rss_200k: files={} before={} after={} delta={} bytes ({:.1} MiB) budget={} engine={:?}",
        stats.files,
        before,
        after,
        delta,
        delta as f64 / 1_048_576.0,
        BUDGET_BYTES,
        stats.engine
    );
    eprintln!(
        "rss_200k: fff mmap/content caches disabled (enable_mmap_cache=false, enable_content_indexing=false, zero budget)"
    );
    index.close().unwrap();
    assert!(
        delta <= BUDGET_BYTES,
        "RSS overhead {delta} exceeds 80 MB budget"
    );
}
