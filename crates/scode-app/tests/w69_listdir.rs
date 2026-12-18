use scode_app::{
    App, AppConfig, AppEvent, DirEntry, ListOpts, ProjectHandle, SettingsPatch, TrustDecision,
};
use scode_proto::{ErrorCode, ScodeResult};
use scode_workspace::{
    BoundedDirListing, DirEntry as FsDirEntry, FileBytes, FileSystem, LocalFs, Metadata,
    WriteOptions, WriteReport,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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
        .unwrap_or_else(|| PathBuf::from("target/w69-tests"));
    std::fs::create_dir_all(&base).expect("create tmp base");
    base
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    storage: PathBuf,
}

fn make_fixture(label: &str) -> Fixture {
    let dir = tempfile::Builder::new()
        .prefix(label)
        .tempdir_in(tmp_base())
        .expect("tempdir under TMPDIR");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("create project root");
    std::fs::create_dir_all(&storage).expect("create storage root");
    Fixture {
        _dir: dir,
        root,
        storage,
    }
}

fn write_file(root: &Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(&path, content).expect("write fixture");
    path
}

fn plain_app(storage: &Path) -> App {
    App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("App::new")
}

fn wait_index_complete(app: &App, project: ProjectHandle, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let batch = app.poll_events(Duration::from_millis(5));
        if batch.iter().any(|ev| {
            matches!(
                ev,
                AppEvent::IndexReady { project: p, complete: true, .. } if *p == project
            )
        }) {
            return;
        }
        assert!(Instant::now() < deadline, "index never completed");
    }
}

fn collect_rest(stream: &scode_app::ListStream, batch: usize) -> Vec<DirEntry> {
    let mut all = Vec::new();
    loop {
        let got = stream.next(batch);
        if got.is_empty() {
            break;
        }
        assert!(got.len() <= batch, "batch larger than requested");
        all.extend(got);
    }
    all
}

fn identity(entries: &[DirEntry]) -> Vec<(PathBuf, String, bool)> {
    entries
        .iter()
        .map(|e| (e.path.clone(), e.name.clone(), e.is_dir))
        .collect()
}

fn fill_mixed_fixture(root: &Path) {
    write_file(root, ".gitignore", "*.log\n!keep.log\nbuild/\n");
    write_file(root, ".hidden", "h");
    write_file(root, ".hdir/inner.txt", "h");
    write_file(root, "Alpha.txt", "a");
    write_file(root, "a.txt", "a");
    write_file(root, "beta.txt", "b");
    write_file(root, "sans.txt", "s");
    write_file(root, "keep.log", "k");
    write_file(root, "ignored.log", "i");
    write_file(root, "skip.tmp", "t");
    write_file(root, "build/out.txt", "o");
    write_file(root, "DirB/inner.txt", "d");
    write_file(root, "adir/inner.txt", "a");
    write_file(root, "emptydir/.keep", "");
    std::fs::remove_file(root.join("emptydir/.keep")).expect("empty dir");
    write_file(root, "node_modules/pkg.js", "x");
    write_file(root, "target/out", "x");
    write_file(root, "sub/.gitignore", "ignored.txt\n");
    write_file(root, "sub/ignored.txt", "x");
    write_file(root, "sub/keep.txt", "x");
    write_file(root, "\u{e9}clair.txt", "u");
    write_file(root, "Zed.txt", "z");
    write_file(root, "zebra.txt", "z");
    write_file(root, "\u{4e2d}\u{6587}.txt", "c");
    std::os::unix::fs::symlink(root.join("adir"), root.join("linkdir")).expect("symlink dir");
    std::os::unix::fs::symlink(root.join("a.txt"), root.join("linkfile")).expect("symlink file");
    std::os::unix::fs::symlink(root.join("missing"), root.join("dangling")).expect("dangling");
}

fn check_differential(
    app: &App,
    project: ProjectHandle,
    path: &Path,
    opts: &ListOpts,
    first: usize,
) {
    let baseline = app
        .list_dir(project, path, opts)
        .expect("baseline list_dir");
    let (page, total, stream) = app
        .list_dir_stream(project, path, opts, first)
        .expect("list_dir_stream");
    assert_eq!(total, baseline.len(), "total hint {path:?}");
    assert_eq!(
        page.len(),
        first.min(baseline.len()),
        "first page size {path:?}"
    );
    for entry in &page {
        assert!(entry.meta.is_none(), "first page must not stat: {entry:?}");
        assert_eq!(entry.len, 0);
        assert_eq!(entry.modified_ms, None);
    }
    let rest = collect_rest(&stream, 2);
    let mut all = page;
    all.extend(rest.iter().cloned());
    assert_eq!(
        identity(&all),
        identity(&baseline),
        "order/name diff {path:?} {opts:?}"
    );
    for (got, expected) in all.iter().zip(baseline.iter()).skip(first) {
        assert_eq!(got.meta, expected.meta, "second-pass meta {got:?}");
        assert_eq!(got.len, expected.len);
        assert_eq!(got.modified_ms, expected.modified_ms);
    }
    assert!(baseline.iter().all(|e| e.meta.is_some()));
}

#[test]
fn w69_differential_cold_matches_list_dir_all_opts() {
    let fx = make_fixture("w69-diff-");
    fill_mixed_fixture(&fx.root);
    let raw_name = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![0xFF, b'.', b't', b'x', b't'])
    };
    std::fs::write(fx.root.join(&raw_name), b"raw").expect("raw name");
    let app =
        App::new(AppConfig::with_storage_root(fx.storage.clone()).with_index_fast_path(false))
            .expect("app");
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    app.update_settings(SettingsPatch {
        files_exclude: Some(vec!["*.tmp".to_string()]),
        ..SettingsPatch::default()
    })
    .expect("settings");
    let combos = [
        ListOpts::default(),
        ListOpts {
            show_hidden: false,
            use_ignore_rules: true,
        },
        ListOpts {
            show_hidden: true,
            use_ignore_rules: false,
        },
        ListOpts {
            show_hidden: false,
            use_ignore_rules: false,
        },
    ];
    for opts in combos {
        for first in [0usize, 1, 3, 100] {
            check_differential(&app, project, Path::new(""), &opts, first);
            check_differential(&app, project, Path::new("sub"), &opts, first);
        }
    }
    let ordered = app
        .list_dir(project, Path::new(""), &ListOpts::default())
        .expect("ordered root");
    let names: Vec<&str> = ordered.iter().map(|e| e.name.as_str()).collect();
    let dir_a = names.iter().position(|n| *n == "adir").expect("adir");
    let dir_b = names.iter().position(|n| *n == "DirB").expect("DirB");
    assert!(dir_a < dir_b, "case-insensitive dirs: {names:?}");
    let file_a = names.iter().position(|n| *n == "a.txt").expect("a.txt");
    let file_z = names.iter().position(|n| *n == "Zed.txt").expect("Zed.txt");
    assert!(file_a < file_z, "case-insensitive files: {names:?}");
    let last_dir = names
        .iter()
        .rposition(|n| ["adir", "DirB", "sub", ".hdir"].contains(n))
        .expect("dirs");
    let first_file = names
        .iter()
        .position(|n| n.ends_with(".txt"))
        .expect("file");
    assert!(last_dir < first_file, "dirs before files: {names:?}");
}

#[test]
fn w69_stream_errors_and_empty_dir() {
    let fx = make_fixture("w69-err-");
    write_file(&fx.root, "adir/a.txt", "a");
    write_file(&fx.root, "file.txt", "x");
    std::fs::create_dir_all(fx.root.join("emptydir")).expect("empty dir");
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let missing = app
        .list_dir_stream(project, Path::new("missing"), &ListOpts::default(), 10)
        .expect_err("missing");
    assert_eq!(missing.code, ErrorCode::NotFound);
    let outside = fx.root.parent().expect("parent").join("outside");
    let err = app
        .list_dir_stream(project, &outside, &ListOpts::default(), 10)
        .expect_err("outside");
    assert_eq!(err.code, ErrorCode::Permission);
    let bad = app
        .list_dir_stream(
            ProjectHandle::new(9999),
            Path::new(""),
            &ListOpts::default(),
            10,
        )
        .expect_err("bad project");
    assert_eq!(bad.code, ErrorCode::NotFound);
    let not_dir = app
        .list_dir_stream(project, Path::new("file.txt"), &ListOpts::default(), 10)
        .expect_err("file path");
    assert_eq!(not_dir.code, ErrorCode::Parse);
    let (page, total, stream) = app
        .list_dir_stream(project, Path::new("emptydir"), &ListOpts::default(), 10)
        .expect("empty");
    assert!(page.is_empty());
    assert_eq!(total, 0);
    assert!(stream.next(5).is_empty());
}

#[test]
fn w69_warm_index_path_matches_fs_and_skips_read_dir() {
    let fx = make_fixture("w69-warm-");
    fill_mixed_fixture(&fx.root);
    let raw_name = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![0xFE, b'x'])
    };
    std::fs::write(fx.root.join(&raw_name), b"raw").expect("raw name");
    struct CountingFs {
        inner: LocalFs,
        read_dir_calls: AtomicUsize,
        visit_dir_calls: AtomicUsize,
    }
    impl FileSystem for CountingFs {
        fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
            self.inner.read(path, max)
        }
        fn write_atomic(
            &self,
            path: &Path,
            bytes: &[u8],
            opts: WriteOptions,
        ) -> ScodeResult<WriteReport> {
            self.inner.write_atomic(path, bytes, opts)
        }
        fn metadata(&self, path: &Path) -> ScodeResult<Metadata> {
            self.inner.metadata(path)
        }
        fn read_dir(&self, path: &Path) -> ScodeResult<Vec<FsDirEntry>> {
            self.read_dir_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.read_dir(path)
        }
        fn visit_dir(
            &self,
            path: &Path,
            visitor: &mut dyn FnMut(FsDirEntry) -> ScodeResult<()>,
        ) -> ScodeResult<()> {
            self.visit_dir_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.visit_dir(path, visitor)
        }
        fn read_dir_bounded(
            &self,
            path: &Path,
            max_entries: usize,
        ) -> ScodeResult<BoundedDirListing> {
            self.inner.read_dir_bounded(path, max_entries)
        }
        fn create_dir_all(&self, path: &Path) -> ScodeResult<()> {
            self.inner.create_dir_all(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> ScodeResult<()> {
            self.inner.rename(from, to)
        }
        fn remove(&self, path: &Path, trash: bool) -> ScodeResult<()> {
            self.inner.remove(path, trash)
        }
    }
    let counting = Arc::new(CountingFs {
        inner: LocalFs::with_storage_root(fx.storage.join("fs")),
        read_dir_calls: AtomicUsize::new(0),
        visit_dir_calls: AtomicUsize::new(0),
    });
    let dyn_fs: Arc<dyn FileSystem> = counting.clone();
    let app =
        App::new(AppConfig::with_storage_root(fx.storage.clone()).with_fs(dyn_fs)).expect("app");
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    app.update_settings(SettingsPatch {
        files_exclude: Some(vec!["*.tmp".to_string()]),
        ..SettingsPatch::default()
    })
    .expect("settings");
    wait_index_complete(&app, project, Duration::from_secs(60));
    std::thread::sleep(Duration::from_millis(100));
    let opts = ListOpts::default();
    let baseline = app
        .list_dir(project, Path::new(""), &opts)
        .expect("fs list");
    let before_reads = counting.read_dir_calls.load(Ordering::SeqCst);
    let before_visits = counting.visit_dir_calls.load(Ordering::SeqCst);
    let (page, total, stream) = app
        .list_dir_stream(project, Path::new(""), &opts, 5)
        .expect("warm stream");
    let rest = collect_rest(&stream, 3);
    let mut all = page;
    all.extend(rest);
    assert_eq!(
        identity(&all),
        identity(&baseline),
        "warm vs fs names/order"
    );
    assert_eq!(total, baseline.len());
    assert_eq!(
        counting.read_dir_calls.load(Ordering::SeqCst),
        before_reads,
        "warm path must not call read_dir"
    );
    assert_eq!(
        counting.visit_dir_calls.load(Ordering::SeqCst),
        before_visits,
        "warm path must not scan directory"
    );
    for opts in [
        ListOpts {
            show_hidden: false,
            use_ignore_rules: true,
        },
        ListOpts::default(),
    ] {
        let baseline = app.list_dir(project, Path::new("sub"), &opts).expect("sub");
        let (page, total, stream) = app
            .list_dir_stream(project, Path::new("sub"), &opts, 50)
            .expect("warm sub");
        let rest = collect_rest(&stream, 10);
        let mut all = page;
        all.extend(rest);
        assert_eq!(identity(&all), identity(&baseline));
        assert_eq!(total, baseline.len());
    }
}

#[test]
fn w69_warm_index_reconciles_watcher_changes() {
    let fx = make_fixture("w69-watch-");
    write_file(&fx.root, "a.txt", "a");
    write_file(&fx.root, "dir/b.txt", "b");
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    wait_index_complete(&app, project, Duration::from_secs(60));
    let opts = ListOpts::default();
    let names = |app: &App| -> Vec<String> {
        let (page, _, stream) = app
            .list_dir_stream(project, Path::new(""), &opts, 100)
            .expect("stream");
        let mut all = page;
        all.extend(collect_rest(&stream, 100));
        all.into_iter().map(|e| e.name).collect()
    };
    assert!(names(&app).contains(&"a.txt".to_string()));
    let new_file = fx.root.join("zz_new.txt");
    std::fs::write(&new_file, "n").expect("create");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if names(&app).contains(&"zz_new.txt".to_string()) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "watcher creation not reflected in warm path"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    std::fs::remove_file(&new_file).expect("remove");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if !names(&app).contains(&"zz_new.txt".to_string()) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "watcher removal not reflected in warm path"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn w69_stream_cancel_and_backpressure() {
    let fx = make_fixture("w69-cancel-");
    for i in 0..3000u32 {
        std::fs::write(fx.root.join(format!("f{i:05}.txt")), b"x").expect("file");
    }
    let app =
        App::new(AppConfig::with_storage_root(fx.storage.clone()).with_index_fast_path(false))
            .expect("app");
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open");
    let opts = ListOpts::default();
    scode_proto::thread_names::reset();
    let (page, total, stream) = app
        .list_dir_stream(project, Path::new(""), &opts, 25)
        .expect("stream");
    assert_eq!(page.len(), 25);
    assert_eq!(total, 3000);
    assert!(!stream.is_finished());
    assert!(stream.next(0).is_empty());
    assert!(!stream.is_finished());
    assert!(
        scode_proto::thread_names::spawned().contains(&"scode-list-stream"),
        "stream worker must use named thread"
    );
    let batch = stream.next(7);
    assert_eq!(batch.len(), 7);
    assert!(batch.iter().all(|e| e.meta.is_some()));
    let start = Instant::now();
    drop(stream);
    assert!(
        start.elapsed() <= Duration::from_secs(1),
        "dropping stream took {:?}",
        start.elapsed()
    );
    let (page, total, stream) = app
        .list_dir_stream(project, Path::new(""), &opts, 10)
        .expect("stream2");
    assert_eq!(page.len(), 10);
    assert_eq!(total, 3000);
    let rest = collect_rest(&stream, 13);
    assert_eq!(rest.len(), 2990);
    assert!(stream.is_finished());
    assert!(stream.next(10).is_empty());
}

#[test]
#[ignore = "w69 cold/warm perf rows; run with --ignored --release"]
fn w69_perf_cold_1k_10k_100k_and_warm_100k() {
    fn flat_fixture(root: &Path, entries: usize) {
        std::fs::create_dir_all(root).expect("root");
        for i in 0..entries {
            std::fs::write(root.join(format!("f{i:06}.txt")), b"x").expect("file");
        }
    }
    fn median_min(mut samples: Vec<f64>) -> (f64, f64) {
        samples.sort_by(f64::total_cmp);
        let min = samples[0];
        let p50 = samples[samples.len() / 2];
        (p50, min)
    }
    let base = tempfile::Builder::new()
        .prefix("w69-perf-")
        .tempdir_in(tmp_base())
        .expect("tmpdir");
    let samples = 9usize;
    let opts = ListOpts::default();
    for entries in [1_000usize, 10_000, 100_000] {
        let root = base.path().join(format!("flat-{entries}"));
        flat_fixture(&root, entries);
        let storage = base.path().join(format!("storage-cold-{entries}"));
        std::fs::create_dir_all(&storage).expect("storage");
        let app = App::new(AppConfig::with_storage_root(storage).with_index_fast_path(false))
            .expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open");
        let (_, _, s) = app
            .list_dir_stream(project, Path::new(""), &opts, 200)
            .expect("warmup");
        drop(s);
        let mut times = Vec::new();
        for _ in 0..samples {
            let start = Instant::now();
            let (page, total, stream) = app
                .list_dir_stream(project, Path::new(""), &opts, 200)
                .expect("cold");
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(total, entries);
            assert_eq!(page.len(), 200);
            drop(stream);
            times.push(elapsed);
        }
        let (p50, min) = median_min(times);
        eprintln!("w69 cold flat-{entries}: p50 {p50:.3} ms min {min:.3} ms");
        assert!(p50 <= 100.0, "cold flat-{entries} p50 {p50:.3} ms > 100 ms");
    }
    let root = base.path().join("flat-100000");
    let storage = base.path().join("storage-warm-100000");
    std::fs::create_dir_all(&storage).expect("storage");
    let app = plain_app(&storage);
    let project = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("open");
    wait_index_complete(&app, project, Duration::from_secs(120));
    let (_, _, s) = app
        .list_dir_stream(project, Path::new(""), &opts, 200)
        .expect("warmup warm");
    drop(s);
    let mut times = Vec::new();
    for _ in 0..samples {
        let start = Instant::now();
        let (page, total, stream) = app
            .list_dir_stream(project, Path::new(""), &opts, 200)
            .expect("warm");
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(total, 100_000);
        assert_eq!(page.len(), 200);
        drop(stream);
        times.push(elapsed);
    }
    let (p50, min) = median_min(times);
    eprintln!("w69 warm flat-100000: p50 {p50:.3} ms min {min:.3} ms");
    assert!(p50 <= 20.0, "warm flat-100k p50 {p50:.3} ms > 20 ms");
}
