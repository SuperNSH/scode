//! W90 WS1: `scode-app::classify` — the universal resource router.
//! Every file open classifies from a ≤ 64 KiB head before any
//! full read; a 400 MiB sparse binary must never be pulled through
//! `FileSystem::read` with the 512 MiB document cap.

use scode_app::{App, AppConfig, OpenOpts, ProjectHandle, TrustDecision};
use scode_proto::{ErrorCode, ScodeResult};
use scode_workspace::{
    FileBytes, FileSystem, LocalFs, Metadata, WriteOptions, WriteReport,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn tmp_base() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("target/w90-tests"));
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

fn write_bytes(root: &Path, rel: &str, content: &[u8]) -> PathBuf {
    let path = root.join(rel);
    std::fs::write(&path, content).expect("write fixture bytes");
    path
}

fn sparse_file(root: &Path, rel: &str, len: u64, head: &[u8]) -> PathBuf {
    let path = root.join(rel);
    let mut file = std::fs::File::create(&path).expect("create sparse file");
    use std::io::Write;
    file.write_all(head).expect("write head");
    file.set_len(len).expect("set_len");
    drop(file);
    assert_eq!(
        std::fs::metadata(&path).expect("metadata").len(),
        len,
        "sparse file size"
    );
    path
}

fn open_untrusted(app: &App, root: &Path) -> ProjectHandle {
    app.open_project(root, TrustDecision::Untrusted)
        .expect("open project")
}

struct BoundFs {
    inner: LocalFs,
    watched: PathBuf,
    target_max: AtomicUsize,
    target_reads: AtomicUsize,
    all_max: Mutex<Vec<usize>>,
}

impl FileSystem for BoundFs {
    fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
        self.all_max.lock().expect("max list").push(max);
        if path == self.watched {
            self.target_max.store(max, Ordering::SeqCst);
            self.target_reads.fetch_add(1, Ordering::SeqCst);
            assert!(
                max <= 64 * 1024,
                "open_document asked FileSystem::read for {max} bytes of the 400 MiB binary"
            );
        }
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
    fn read_dir(&self, path: &Path) -> ScodeResult<Vec<scode_workspace::DirEntry>> {
        self.inner.read_dir(path)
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

#[test]
fn w90_open_document_never_reads_more_than_64k_of_a_400mib_binary() {
    let fx = make_fixture("w90-open-");
    let bin = sparse_file(&fx.root, "blob.bin", 400 << 20, &[0]);
    let fs = Arc::new(BoundFs {
        inner: LocalFs::with_storage_root(fx.storage.join("fs")),
        watched: bin.clone(),
        target_max: AtomicUsize::new(0),
        target_reads: AtomicUsize::new(0),
        all_max: Mutex::new(Vec::new()),
    });
    let dyn_fs: Arc<dyn FileSystem> = fs.clone();
    let app = App::new(
        AppConfig::with_storage_root(fx.storage.clone()).with_fs(dyn_fs),
    )
    .expect("app");
    let project = open_untrusted(&app, &fx.root);
    let err = app
        .open_document(project, &bin)
        .expect_err("binary open must refuse");
    assert_eq!(err.code, ErrorCode::Unsupported, "{err:?}");
    let detail = err.detail.clone().unwrap_or_default();
    assert!(
        detail.starts_with("classified:UnknownBinary"),
        "detail must start with the stable token: {detail}"
    );
    assert!(
        app.documents(project).is_empty(),
        "refusal leaves no handle"
    );
    let reads = fs.target_reads.load(Ordering::SeqCst);
    let max = fs.target_max.load(Ordering::SeqCst);
    assert!(reads == 0 || max <= 64 * 1024, "{reads} reads, max {max}");
    let _ = OpenOpts::default();
}
