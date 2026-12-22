//! Integration tests for both engines: search, determinism, cap,
//! watch (create/rename/delete), garbage-LMDB recovery, reset, and
//! Ignore-vs-Fff parity over 200 random queries on a 5k-file tree.

mod common;

#[cfg(feature = "fff")]
use common::Lcg;
use common::{TestDir, write};
#[cfg(feature = "fff")]
use scode_index::FffIndex;
use scode_index::{
    EngineId, FileIndex, IgnoreIndex, IndexEvent, IndexEventKind, StoragePaths, open_best,
};
#[cfg(feature = "fff")]
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn small_tree(root: &Path) {
    write(&root.join("src/main.rs"), "fn main() {}");
    write(&root.join("src/lib.rs"), "pub fn lib() {}");
    write(&root.join("src/config.rs"), "pub struct Config;");
    write(&root.join("config/settings.toml"), "key = 1");
    write(&root.join("docs/guide.md"), "# guide");
    write(&root.join("tests/mod_test.rs"), "#[test] fn t() {}");
}

fn collect_until(
    handle: &scode_index::WatchHandle,
    deadline: Duration,
    want: &str,
    mut done: impl FnMut(&[IndexEvent]) -> bool,
) -> Vec<IndexEvent> {
    let start = Instant::now();
    let mut all = Vec::new();
    loop {
        let remaining = deadline
            .checked_sub(start.elapsed())
            .unwrap_or(Duration::ZERO);
        assert!(
            remaining > Duration::ZERO,
            "timed out waiting for {want}; saw {all:?}"
        );
        match handle.recv_timeout(remaining.min(Duration::from_millis(250))) {
            Ok(batch) => {
                let satisfied = done(&batch);
                all.extend(batch);
                if satisfied {
                    return all;
                }
            }
            Err(e) if e.message.contains("timeout") => continue,
            Err(e) => panic!("watch recv failed waiting for {want}: {e}"),
        }
    }
}

fn has_event(events: &[IndexEvent], kind: IndexEventKind, name: &str) -> bool {
    events
        .iter()
        .any(|e| e.kind == kind && e.path.ends_with(name))
}

#[test]
fn ignore_search_determinism_and_frecency() {
    let dir = TestDir::new("ignore-basic");
    let root = dir.sub("root");
    small_tree(&root);
    let index = IgnoreIndex::open(&root).unwrap();
    let stats = index.wait_ready(Duration::from_secs(10)).unwrap();
    assert!(stats.complete, "{stats:?}");
    assert_eq!(stats.files, 6);
    assert_eq!(stats.engine, EngineId::Ignore);
    let first = index.search_paths("main", 10).unwrap();
    assert!(!first.is_empty());
    assert!(first[0].path.ends_with("main.rs"), "{first:?}");
    assert!(first.iter().all(|m| m.score > 0.0));
    let second = index.search_paths("main", 10).unwrap();
    assert_eq!(
        first.iter().map(|m| &m.path).collect::<Vec<_>>(),
        second.iter().map(|m| &m.path).collect::<Vec<_>>()
    );
    index.record_open(&root.join("src/lib.rs"));
    index.record_open(&root.join("src/lib.rs"));
    let lib = index.search_paths("lib", 10).unwrap();
    assert_eq!(lib[0].frecency, 2, "{lib:?}");
    assert!(index.warnings().is_empty());
    index.close().unwrap();
}

#[test]
fn ignore_index_respects_gitignore() {
    let dir = TestDir::new("ignore-gitignore");
    let root = dir.sub("root");
    write(&root.join(".gitignore"), "ignored.rs\n");
    write(&root.join("kept.rs"), "x");
    write(&root.join("ignored.rs"), "x");
    let index = IgnoreIndex::open(&root).unwrap();
    index.wait_ready(Duration::from_secs(10)).unwrap();
    let hits = index.search_paths("ignored", 10).unwrap();
    assert!(
        hits.iter().all(|m| !m.path.ends_with("ignored.rs")),
        "{hits:?}"
    );
    let kept = index.search_paths("kept", 10).unwrap();
    assert!(kept.iter().any(|m| m.path.ends_with("kept.rs")), "{kept:?}");
    index.close().unwrap();
}

#[cfg(feature = "fff")]
#[test]
fn fff_search_record_open_and_empty_query() {
    let dir = TestDir::new("fff-basic");
    let root = dir.sub("root");
    small_tree(&root);
    let storage = StoragePaths::new(dir.sub("storage"));
    let index = FffIndex::open(&root, &storage).unwrap();
    let stats = index.wait_ready(Duration::from_secs(30)).unwrap();
    assert!(stats.complete, "{stats:?}");
    assert_eq!(stats.files, 6, "{stats:?}");
    assert_eq!(stats.engine, EngineId::Fff);
    let hits = index.search_paths("main", 10).unwrap();
    assert!(hits.iter().any(|m| m.path.ends_with("main.rs")), "{hits:?}");
    let all = index.search_paths("", 50).unwrap();
    assert!(!all.is_empty());
    index.record_open(&root.join("src/main.rs"));
    let again = index.search_paths("main", 10).unwrap();
    assert!(!again.is_empty());
    index.close().unwrap();
}

#[test]
fn open_best_picks_an_engine_and_matches_stats() {
    let dir = TestDir::new("open-best");
    let root = dir.sub("root");
    small_tree(&root);
    let storage = StoragePaths::new(dir.sub("storage"));
    let (index, engine) = open_best(&root, &storage).unwrap();
    let stats = index.wait_ready(Duration::from_secs(30)).unwrap();
    assert_eq!(stats.engine, engine);
    assert!(stats.files >= 6, "{stats:?}");
    assert!(!index.search_paths("main", 10).unwrap().is_empty());
    drop(index);
}

#[test]
fn lowered_cap_sets_capped_and_still_answers() {
    let dir = TestDir::new("cap");
    let root = dir.sub("root");
    for i in 0..12 {
        write(&root.join(format!("file{i:02}.rs")), "x");
    }
    let ignore = IgnoreIndex::open_with_cap(&root, 5, Vec::new()).unwrap();
    let stats = ignore.wait_ready(Duration::from_secs(10)).unwrap();
    assert!(stats.capped, "{stats:?}");
    assert!(stats.files <= 5, "{stats:?}");
    assert!(!ignore.search_paths("file", 10).unwrap().is_empty());
    ignore.close().unwrap();

    #[cfg(feature = "fff")]
    {
        let storage = StoragePaths::new(dir.sub("storage"));
        let fff = FffIndex::open_with_cap(&root, &storage, 5).unwrap();
        let stats = fff.wait_ready(Duration::from_secs(30)).unwrap();
        assert!(stats.capped, "{stats:?}");
        assert!(!fff.search_paths("file", 10).unwrap().is_empty());
        fff.close().unwrap();
    }
}

#[cfg(feature = "fff")]
#[test]
fn fff_pre_count_counts_skipped_name_files_w12l4() {
    // W11 LOW-4: a non-dir path with a skipped-name component
    // (a file named "target") must count toward the cap
    // pre-count; 3 files with cap 2 delegate to IgnoreIndex.
    let dir = TestDir::new("fff-precount-skipped");
    let root = dir.sub("root");
    write(&root.join("target"), "junk");
    write(&root.join("a.rs"), "a");
    write(&root.join("b.rs"), "b");
    let storage = StoragePaths::new(dir.sub("storage"));
    let fff = FffIndex::open_with_cap(&root, &storage, 2).unwrap();
    let stats = fff.wait_ready(Duration::from_secs(30)).unwrap();
    assert_eq!(stats.engine, EngineId::Ignore, "{stats:?}");
    assert!(stats.capped, "{stats:?}");
    fff.close().unwrap();
}

#[cfg(feature = "fff")]
#[test]
fn fff_search_excludes_skipped_dir_hits_w12l8() {
    // W11 LOW-8: fff indexes target/ but the wrapper must not
    // return hits under skipped dirs (Ignore parity), including
    // when the skipped hit would consume the whole limit.
    let dir = TestDir::new("fff-target-hits");
    let root = dir.sub("root");
    write(&root.join("src/zzneedle.rs"), "src");
    write(&root.join("target/zzneedle.rs"), "target");
    write(&root.join("target/targetonly.rs"), "target only");
    let storage = StoragePaths::new(dir.sub("storage"));
    let fff = FffIndex::open(&root, &storage).unwrap();
    fff.wait_ready(Duration::from_secs(30)).unwrap();
    let hits = fff.search_paths("zzneedle", 10).unwrap();
    assert!(
        hits.iter()
            .all(|h| !h.path.components().any(|c| c.as_os_str() == "target")),
        "skipped-dir hit returned: {hits:?}"
    );
    assert!(
        hits.iter().any(|h| h.path.ends_with("src/zzneedle.rs")),
        "{hits:?}"
    );
    let top = fff.search_paths("zzneedle", 1).unwrap();
    assert_eq!(top.len(), 1, "limit-1 search: {top:?}");
    assert!(
        top[0].path.ends_with("src/zzneedle.rs"),
        "limit-1 search must skip over target hits: {top:?}"
    );
    let only = fff.search_paths("targetonly", 10).unwrap();
    assert!(only.is_empty(), "target-only hit returned: {only:?}");
    // LOW-3: repeated stats() agree (cached picker fold must not
    // change values).
    let s1 = fff.stats();
    let s2 = fff.stats();
    assert_eq!((s1.files, s1.dirs, s1.bytes), (s2.files, s2.dirs, s2.bytes));
    fff.close().unwrap();
}

#[test]
fn ignore_watch_new_dir_immediate_file_w14m1() {
    // W13 MEDIUM-1: files created inside a just-created directory
    // (before the OS watcher registers it) must be delivered by
    // scanning the created directory.
    let dir = TestDir::new("ignore-watch-newdir-w14m1");
    let root = dir.sub("root");
    write(&root.join("seed.rs"), "seed");
    let index = IgnoreIndex::open(&root).unwrap();
    index.wait_ready(Duration::from_secs(10)).unwrap();
    let handle = index.watch().unwrap();
    let newdir = root.join("fresh");
    std::fs::create_dir(&newdir).unwrap();
    let inner = newdir.join("e.txt");
    std::fs::write(&inner, "hi").unwrap();
    let events = collect_until(
        &handle,
        Duration::from_secs(6),
        "Created fresh/e.txt",
        |b| has_event(b, IndexEventKind::Created, "fresh/e.txt"),
    );
    assert!(
        has_event(&events, IndexEventKind::Created, "fresh/e.txt"),
        "{events:?}"
    );
    drop(handle);
    index.close().unwrap();
}

#[cfg(feature = "fff")]
#[test]
fn fff_paging_over_many_skipped_hits_is_fast_w14m2() {
    // W13 MEDIUM-2: paging with page_size tied to the caller
    // limit cost O(skipped/limit) fff calls (limit=1 over 2000
    // skipped hits measured ~849 ms release). With a constant
    // 1024 page the search is one fff call.
    let dir = TestDir::new("fff-paging-w14m2");
    let root = dir.sub("root");
    for i in 0..2000 {
        write(&root.join(format!("target/d{i:04}/zzneedle.rs")), "t");
    }
    write(&root.join("src/zzneedlework.rs"), "src");
    let storage = StoragePaths::new(dir.sub("storage"));
    let fff = FffIndex::open(&root, &storage).unwrap();
    fff.wait_ready(Duration::from_secs(60)).unwrap();
    // limit=10 still has to page past all 2000 skipped hits to
    // learn the single src hit is the only keeper: pre-fix that
    // is ~200 ten-hit fff calls; with a constant 1024 page it is
    // two calls.
    let start = Instant::now();
    let top = fff.search_paths("zzneedle", 10).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(top.len(), 1, "{top:?}");
    assert!(
        top[0].path.ends_with("src/zzneedlework.rs"),
        "search must skip target hits: {top:?}"
    );
    assert!(
        elapsed < Duration::from_millis(1000),
        "paging over skipped hits took {elapsed:?} (page tied to caller limit)"
    );
    fff.close().unwrap();
}

#[cfg(feature = "fff")]
#[ignore = "end-to-end variant of picker_stats_cache_fresh_follows_key_and_ttl: relies on \
             fff-search's own watcher delivering an in-place modify event, which it does not \
             reliably under parallel test load (W16 L3: never within 60 s in 1/8 runs at 32 \
             threads). The TTL contract itself is unit-tested deterministically."]
#[test]
fn fff_stats_bytes_refresh_after_ttl_w14l1() {
    // W13 LOW-1: bytes stayed stale indefinitely after an
    // in-place resize (cache key had no size epoch). After the
    // 250 ms TTL the fold must refresh.
    let dir = TestDir::new("fff-stats-ttl-w14l1");
    let root = dir.sub("root");
    write(&root.join("a.rs"), "x");
    let storage = StoragePaths::new(dir.sub("storage"));
    let fff = FffIndex::open(&root, &storage).unwrap();
    fff.wait_ready(Duration::from_secs(30)).unwrap();
    let before = fff.stats();
    assert_eq!(before.bytes, 1, "{before:?}");
    std::fs::write(root.join("a.rs"), vec![b'y'; 5001]).unwrap();
    // Poll until fff's watcher observes the resize and the
    // stats TTL expires (W15 LOW-F1): a fixed sleep flaked
    // under load when watcher latency exceeded it, even
    // though the TTL logic itself refreshed at ~251 ms.
    // The deadline only bounds a hang: what we wait on is
    // fff's OWN watcher delivering an in-place modify event,
    // which under a 32-thread parallel test run on a shared
    // box was measured past 10 s (W16 L3: 3/5 runs), so it is
    // load-tolerant (the 25 ms poll returns as soon as the
    // bytes refresh; passing early costs nothing).
    let deadline = Instant::now() + Duration::from_secs(60);
    let after = loop {
        let stats = fff.stats();
        if stats.bytes == 5001 {
            break stats;
        }
        assert!(
            Instant::now() < deadline,
            "stale bytes 10s after resize+TTL: {stats:?}"
        );
        std::thread::sleep(Duration::from_millis(25));
    };
    assert_eq!(after.bytes, 5001, "stale bytes after resize+TTL: {after:?}");
    fff.close().unwrap();
}

#[cfg(feature = "fff")]
#[test]
fn garbage_lmdb_is_destroyed_and_reset_deletes_envs() {
    let dir = TestDir::new("garbage-lmdb");
    let root = dir.sub("root");
    small_tree(&root);
    let storage = StoragePaths::new(dir.sub("storage"));
    std::fs::create_dir_all(storage.frecency_dir()).unwrap();
    std::fs::write(storage.frecency_dir().join("data.mdb"), b"garbage-not-lmdb").unwrap();
    std::fs::write(storage.frecency_dir().join("lock.mdb"), b"garbage").unwrap();
    std::fs::create_dir_all(storage.queries_dir()).unwrap();
    std::fs::write(storage.queries_dir().join("data.mdb"), b"more-garbage").unwrap();
    let index = FffIndex::open(&root, &storage).unwrap();
    index.wait_ready(Duration::from_secs(30)).unwrap();
    assert!(!index.search_paths("main", 10).unwrap().is_empty());
    write(&storage.queries_dir().join("sentinel.txt"), "delete me");
    index.reset_persistent().unwrap();
    assert!(
        !storage.queries_dir().join("sentinel.txt").exists(),
        "reset must delete env dirs"
    );
    assert!(storage.frecency_dir().exists());
    assert!(!index.search_paths("main", 10).unwrap().is_empty());
    index.close().unwrap();
}

#[test]
fn ranking_is_deterministic_across_opens() {
    let dir = TestDir::new("determinism");
    let root = dir.sub("root");
    small_tree(&root);
    for _round in 0..2 {
        #[cfg(feature = "fff")]
        {
            let storage = StoragePaths::new(dir.sub(&format!("storage{_round}")));
            let fff = FffIndex::open(&root, &storage).unwrap();
            fff.wait_ready(Duration::from_secs(30)).unwrap();
            let a = fff.search_paths("lib", 10).unwrap();
            let b = fff.search_paths("lib", 10).unwrap();
            assert_eq!(paths(&a), paths(&b));
            fff.close().unwrap();
        }
        let ignore = IgnoreIndex::open(&root).unwrap();
        ignore.wait_ready(Duration::from_secs(10)).unwrap();
        let a = ignore.search_paths("lib", 10).unwrap();
        let b = ignore.search_paths("lib", 10).unwrap();
        assert_eq!(paths(&a), paths(&b));
        ignore.close().unwrap();
    }
    // Cross-open determinism for the ignore engine (parallel walk
    // order must not leak into results).
    let mut orders = Vec::new();
    for _ in 0..2 {
        let ignore = IgnoreIndex::open(&root).unwrap();
        ignore.wait_ready(Duration::from_secs(10)).unwrap();
        orders.push(paths(&ignore.search_paths("main", 10).unwrap()));
        ignore.close().unwrap();
    }
    assert_eq!(orders[0], orders[1]);
}

fn paths(matches: &[scode_index::PathMatch]) -> Vec<PathBuf> {
    matches.iter().map(|m| m.path.clone()).collect()
}

fn watch_scenario(_label: &str, handle: &scode_index::WatchHandle, root: &Path) {
    // Create.
    write(&root.join("watched_new.rs"), "new");
    let events = collect_until(handle, Duration::from_secs(10), "create", |b| {
        has_event(b, IndexEventKind::Created, "watched_new.rs")
    });
    assert!(
        has_event(&events, IndexEventKind::Created, "watched_new.rs"),
        "{events:?}"
    );
    // Rename.
    std::fs::rename(root.join("watched_new.rs"), root.join("watched_renamed.rs")).unwrap();
    let events = collect_until(handle, Duration::from_secs(10), "rename", |b| {
        b.iter().any(|e| {
            e.kind == IndexEventKind::Renamed
                && e.path.ends_with("watched_renamed.rs")
                && e.old_path
                    .as_ref()
                    .is_some_and(|p| p.ends_with("watched_new.rs"))
        })
    });
    assert!(
        events.iter().any(|e| e.kind == IndexEventKind::Renamed),
        "{events:?}"
    );
    // Delete.
    std::fs::remove_file(root.join("watched_renamed.rs")).unwrap();
    let events = collect_until(handle, Duration::from_secs(10), "delete", |b| {
        has_event(b, IndexEventKind::Removed, "watched_renamed.rs")
    });
    assert!(
        has_event(&events, IndexEventKind::Removed, "watched_renamed.rs"),
        "{events:?}"
    );
}

#[cfg(feature = "fff")]
#[test]
fn watch_fff_create_rename_delete() {
    let dir = TestDir::new("watch-fff");
    let root = dir.sub("root");
    small_tree(&root);
    let storage = StoragePaths::new(dir.sub("storage"));
    let index = FffIndex::open(&root, &storage).unwrap();
    index.wait_ready(Duration::from_secs(30)).unwrap();
    let handle = index.watch().unwrap();
    watch_scenario("fff", &handle, &root);
    drop(handle);
    index.close().unwrap();
}

#[test]
fn watch_ignore_create_rename_delete() {
    let dir = TestDir::new("watch-ignore");
    let root = dir.sub("root");
    small_tree(&root);
    let index = IgnoreIndex::open(&root).unwrap();
    index.wait_ready(Duration::from_secs(10)).unwrap();
    let handle = index.watch().unwrap();
    watch_scenario("ignore", &handle, &root);
    drop(handle);
    index.close().unwrap();
}

#[cfg(feature = "fff")]
const VOCAB: [&str; 10] = [
    "main", "lib", "config", "module", "util", "parser", "index", "search", "buffer", "token",
];

#[cfg(feature = "fff")]
fn build_5k_tree(root: &Path) -> Vec<String> {
    let mut stems = Vec::with_capacity(5000);
    let mut idx = 0usize;
    for d in 0..50 {
        for m in 0..10 {
            for k in 0..10 {
                let stem = format!("{}_module_{idx:04}", VOCAB[(d + m + k) % VOCAB.len()]);
                write(&root.join(format!("cr{d}/sub{m}/{stem}.rs")), "x");
                stems.push(stem);
                idx += 1;
            }
        }
    }
    stems
}

#[cfg(feature = "fff")]
#[test]
fn parity_ignore_results_are_subset_of_fff_over_200_queries() {
    let dir = TestDir::new("parity");
    let root = dir.sub("root");
    let stems = build_5k_tree(&root);
    assert_eq!(stems.len(), 5000);
    let storage = StoragePaths::new(dir.sub("storage"));
    let fff = FffIndex::open(&root, &storage).unwrap();
    fff.wait_ready(Duration::from_secs(60)).unwrap();
    let ignore = IgnoreIndex::open(&root).unwrap();
    ignore.wait_ready(Duration::from_secs(60)).unwrap();
    let mut rng = Lcg(0x5eed);
    let mut failures: Vec<String> = Vec::new();
    let mut total_ignore_hits = 0usize;
    let mut total_both = 0usize;
    for i in 0..200 {
        let pick = (rng.next() as usize) % stems.len();
        let stem = &stems[pick];
        let query = match i % 3 {
            0 => stem[stem.len() - 6..].to_string(),
            1 => stem[2..10.min(stem.len())].to_string(),
            _ => stem[..7].to_string(),
        };
        let ignore_hits = ignore.search_paths(&query, 5000).unwrap();
        let fff_hits = fff.search_paths(&query, 5000).unwrap();
        let fff_set: HashSet<PathBuf> = fff_hits.iter().map(|m| m.path.clone()).collect();
        total_ignore_hits += ignore_hits.len();
        for hit in &ignore_hits {
            if fff_set.contains(&hit.path) {
                total_both += 1;
            } else {
                failures.push(format!(
                    "query={query:?} missing {:?} (ignore score {})",
                    hit.path, hit.score
                ));
            }
        }
    }
    eprintln!(
        "parity: {total_both}/{total_ignore_hits} ignore hits also returned by fff; failures={}",
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "parity failures (first 10): {:?}",
        &failures[..failures.len().min(10)]
    );
    ignore.close().unwrap();
    fff.close().unwrap();
}

fn build_many(root: &Path, dirs: usize, per_dir: usize) {
    for d in 0..dirs {
        let dir = root.join(format!("pkg{d}"));
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..per_dir {
            std::fs::write(dir.join(format!("module_{f}.rs")), "x").unwrap();
        }
    }
}

#[test]
fn ignore_search_finds_dotfiles_and_skips_dotgit() {
    // M2: dotfiles are searchable; skip-dir contents (.git) are not.
    let dir = TestDir::new("ignore-dotfiles");
    let root = dir.sub("root");
    write(&root.join("normal.rs"), "x");
    write(&root.join(".hidden.rs"), "x");
    write(&root.join(".hdir/inner.rs"), "x");
    write(&root.join(".git/secret.rs"), "x");
    let index = IgnoreIndex::open(&root).unwrap();
    let stats = index.wait_ready(Duration::from_secs(10)).unwrap();
    assert_eq!(stats.files, 3, "{stats:?}");
    let hidden = index.search_paths("hidden", 10).unwrap();
    assert!(
        hidden.iter().any(|m| m.path.ends_with(".hidden.rs")),
        "{hidden:?}"
    );
    let inner = index.search_paths("inner", 10).unwrap();
    assert!(
        inner.iter().any(|m| m.path.ends_with(".hdir/inner.rs")),
        "{inner:?}"
    );
    let secret = index.search_paths("secret", 10).unwrap();
    assert!(
        secret.iter().all(|m| !m.path.ends_with("secret.rs")),
        "{secret:?}"
    );
    index.close().unwrap();
}

#[cfg(feature = "fff")]
#[test]
fn fff_search_finds_dotfiles_and_skips_dotgit() {
    // M2: engine parity for dotfiles via the wrapper supplement.
    let dir = TestDir::new("fff-dotfiles");
    let root = dir.sub("root");
    write(&root.join("normal.rs"), "x");
    write(&root.join(".hidden.rs"), "x");
    write(&root.join(".hdir/inner.rs"), "x");
    write(&root.join(".git/secret.rs"), "x");
    let storage = StoragePaths::new(dir.sub("storage"));
    let index = FffIndex::open(&root, &storage).unwrap();
    let stats = index.wait_ready(Duration::from_secs(30)).unwrap();
    assert_eq!(stats.files, 3, "{stats:?}");
    let hidden = index.search_paths("hidden", 10).unwrap();
    assert!(
        hidden.iter().any(|m| m.path.ends_with(".hidden.rs")),
        "{hidden:?}"
    );
    let inner = index.search_paths("inner", 10).unwrap();
    assert!(
        inner.iter().any(|m| m.path.ends_with(".hdir/inner.rs")),
        "{inner:?}"
    );
    let secret = index.search_paths("secret", 10).unwrap();
    assert!(
        secret.iter().all(|m| !m.path.ends_with("secret.rs")),
        "{secret:?}"
    );
    index.close().unwrap();
}

#[test]
fn ignore_watch_subscribe_does_not_snapshot_tree() {
    // H4: watch() must return promptly on a large tree (no synchronous
    // full snapshot), and still deliver create events.
    let dir = TestDir::new("ignore-watch-fast");
    let root = dir.sub("root");
    build_many(&root, 30, 1000);
    let index = IgnoreIndex::open(&root).unwrap();
    index.wait_ready(Duration::from_secs(60)).unwrap();
    let start = Instant::now();
    let handle = index.watch().unwrap();
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(150),
        "watch() blocked {elapsed:?} snapshotting"
    );
    write(&root.join("watched_new.rs"), "new");
    let events = collect_until(&handle, Duration::from_secs(10), "create", |b| {
        has_event(b, IndexEventKind::Created, "watched_new.rs")
    });
    assert!(
        has_event(&events, IndexEventKind::Created, "watched_new.rs"),
        "{events:?}"
    );
    drop(handle);
    index.close().unwrap();
}

#[cfg(feature = "fff")]
#[test]
fn fff_cap_monitor_bounds_scan() {
    // M4: the wrapper cap must bound the fff scan, not just flag it.
    let dir = TestDir::new("fff-cap-monitor");
    let root = dir.sub("root");
    build_many(&root, 100, 200);
    let storage = StoragePaths::new(dir.sub("storage"));
    let index = FffIndex::open_with_cap(&root, &storage, 50).unwrap();
    let stats = index.wait_ready(Duration::from_secs(60)).unwrap();
    assert!(stats.capped, "{stats:?}");
    assert!(
        stats.files < 10_000,
        "cap not enforced, files={}",
        stats.files
    );
    let _hits = index.search_paths("module_1", 10).unwrap();
    index.close().unwrap();
}
