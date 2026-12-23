//! W90 WS1: `scode-app::classify` — the universal resource router.
//! Every file open classifies from a ≤ 64 KiB head before any
//! full read; a 400 MiB sparse binary must never be pulled through
//! `FileSystem::read` with the 512 MiB document cap.

use scode_app::classify::{
    ArchiveFormat, CLASSIFY_MAX_READ, ImageFormat, OversizeReason, ResourceKind, classify_bytes,
    classify_open, classify_path,
};
use scode_app::{App, AppConfig, ProjectHandle, TrustDecision};
use scode_proto::{ErrorCode, ScodeResult};
use scode_workspace::{FileBytes, FileSystem, LocalFs, Metadata, WriteOptions, WriteReport};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

fn io_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&width.to_be_bytes());
    png.extend_from_slice(&height.to_be_bytes());
    png.extend_from_slice(&[8, 6, 0, 0, 0]);
    png.extend_from_slice(&[0, 0, 0, 0]);
    png
}

fn jpeg_sof0(width: u16, height: u16) -> Vec<u8> {
    let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
    jpg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
    jpg.extend_from_slice(&height.to_be_bytes());
    jpg.extend_from_slice(&width.to_be_bytes());
    jpg.extend_from_slice(&[0x01, 0x01, 0x11, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
    jpg
}

fn webp(fourcc: &[u8; 4], width: u16, height: u16) -> Vec<u8> {
    let mut webp = b"RIFF".to_vec();
    webp.extend_from_slice(&100u32.to_le_bytes());
    webp.extend_from_slice(b"WEBP");
    webp.extend_from_slice(fourcc);
    webp.extend_from_slice(&50u32.to_le_bytes());
    webp.extend_from_slice(&[0u8; 40]);
    match fourcc {
        b"VP8 " => {
            webp[0x1A..0x1C].copy_from_slice(&(width & 0x3FFF).to_le_bytes());
            webp[0x1C..0x1E].copy_from_slice(&(height & 0x3FFF).to_le_bytes());
        }
        b"VP8L" => {
            let bits = u32::from(width - 1) | (u32::from(height - 1) << 14);
            webp[0x15..0x19].copy_from_slice(&bits.to_le_bytes());
        }
        _ => {
            webp[0x18..0x1B].copy_from_slice(&u32::from(width - 1).to_le_bytes()[..3]);
            webp[0x1B..0x1E].copy_from_slice(&u32::from(height - 1).to_le_bytes()[..3]);
        }
    }
    webp
}

fn bmp(width: u32, height: u32) -> Vec<u8> {
    let mut bmp = b"BM".to_vec();
    bmp.extend_from_slice(&[0; 16]);
    bmp.extend_from_slice(&width.to_le_bytes());
    bmp.extend_from_slice(&height.to_le_bytes());
    bmp.extend_from_slice(&[0; 40]);
    bmp
}

fn ico(width: u8, height: u8) -> Vec<u8> {
    let mut ico = vec![0, 0, 1, 0, 1, 0];
    ico.extend_from_slice(&[width, height, 0, 0, 1, 0, 32, 0]);
    ico.extend_from_slice(&[0; 22]);
    ico
}

fn tiff_ii(width: u32, height: u32) -> Vec<u8> {
    let mut tiff = b"II*\0".to_vec();
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    for (tag, value) in [(256u16, width), (257u16, height)] {
        tiff.extend_from_slice(&tag.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&value.to_le_bytes());
    }
    tiff.extend_from_slice(&[0; 4]);
    tiff
}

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
    let app =
        App::new(AppConfig::with_storage_root(fx.storage.clone()).with_fs(dyn_fs)).expect("app");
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
}

#[test]
fn w90_classify_sparse_400mib_reads_at_most_64k() {
    let _guard = io_lock().lock().expect("io lock");
    let fx = make_fixture("w90-sparse-");
    let bin = sparse_file(&fx.root, "big.bin", 400 << 20, &[0x7f, b'E', b'L', b'F']);
    let app = App::new(AppConfig::with_storage_root(fx.storage.clone())).expect("app");
    let project = open_untrusted(&app, &fx.root);
    let resource = app.classify(project, &bin).expect("classify");
    assert_eq!(resource.path, bin);
    assert_eq!(resource.bytes, 400 << 20);
    assert!(
        resource.head_bytes_read <= CLASSIFY_MAX_READ,
        "{}",
        resource.head_bytes_read
    );
    assert_eq!(
        resource.kind,
        ResourceKind::UnknownBinary {
            bytes: 400 << 20,
            magic: [0x7f, b'E', b'L', b'F', 0, 0, 0, 0],
        }
    );
    let direct = classify_path(&bin).expect("classify_path");
    assert_eq!(direct, resource);
    let via_seam = classify_open(&bin, |p| {
        let (head, total) = std::fs::read(p)
            .map(|v| (v.clone(), v.len() as u64))
            .unwrap_or((Vec::new(), 0));
        let head = head[..head.len().min(CLASSIFY_MAX_READ)].to_vec();
        Ok((head, total))
    })
    .expect("classify_open");
    assert_eq!(via_seam, resource);
    assert!(app.documents(project).is_empty());
}

#[test]
fn w90_classify_bytes_table() {
    let text = |is_svg| ResourceKind::TextSource { is_svg };
    let raster = |w, h, bytes, f| ResourceKind::StandardRaster {
        width: w,
        height: h,
        bytes,
        format: f,
    };
    let oversized = |w, h, bytes, f, r| ResourceKind::OversizedOrExoticImage {
        width: w,
        height: h,
        bytes,
        format: f,
        reason: r,
    };
    let unknown = |bytes, magic: &[u8]| {
        let mut m = [0u8; 8];
        m[..magic.len().min(8)].copy_from_slice(&magic[..magic.len().min(8)]);
        ResourceKind::UnknownBinary { bytes, magic: m }
    };
    let png = png_header(1, 1);
    let cases: Vec<(&str, Vec<u8>, u64, ResourceKind)> = vec![
        ("png 1x1", png.clone(), 70, raster(1, 1, 70, ImageFormat::Png)),
        ("png 30MP", png_header(6000, 5000), 70, oversized(Some(6000), Some(5000), 70, ImageFormat::Png, OversizeReason::Pixels)),
        ("jpeg sof0", jpeg_sof0(640, 480), 2_000, raster(640, 480, 2_000, ImageFormat::Jpeg)),
        ("gif87a", b"GIF87a\x20\x00\x10\x00\x00\x00\x00".to_vec(), 43, raster(32, 16, 43, ImageFormat::Gif)),
        ("webp vp8", webp(b"VP8 ", 640, 480), 1_000, raster(640, 480, 1_000, ImageFormat::WebP)),
        ("webp vp8l", webp(b"VP8L", 100, 50), 1_000, raster(100, 50, 1_000, ImageFormat::WebP)),
        ("webp vp8x", webp(b"VP8X", 300, 200), 1_000, raster(300, 200, 1_000, ImageFormat::WebP)),
        ("bmp", bmp(4, 3), 100, raster(4, 3, 100, ImageFormat::Bmp)),
        ("ico", ico(16, 16), 70, raster(16, 16, 70, ImageFormat::Ico)),
        ("tiff ii", tiff_ii(8, 6), 100, oversized(Some(8), Some(6), 100, ImageFormat::Tiff, OversizeReason::Exotic)),
        ("png 70MiB", png.clone(), 70 << 20, oversized(Some(1), Some(1), 70 << 20, ImageFormat::Png, OversizeReason::Bytes)),
        ("png without IHDR dimensions", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\x02".to_vec(), 17, oversized(None, None, 17, ImageFormat::Png, OversizeReason::UnknownDimensions)),
        ("tiff ii without IFD entries", b"II*\0\x08\0\0\0\x02\0\0\0".to_vec(), 14, oversized(None, None, 14, ImageFormat::Tiff, OversizeReason::UnknownDimensions)),
        ("ascii ppm p3 is text", b"P3\n2 2\n255\n255 0 0 0 255 0\n0 0 255 255 255 255\n".to_vec(), 47, text(false)),
        ("radiance hdr is text", b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 2\n".to_vec(), 45, text(false)),
        ("pdf at 0", b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec(), 10, ResourceKind::Pdf { bytes: 10 }),
        ("pdf at 900", vec![b' '; 900].into_iter().chain(b"%PDF-1.7".iter().copied()).collect(), 910, ResourceKind::Pdf { bytes: 910 }),
        ("pdf at 2000 is not pdf", vec![b' '; 2000].into_iter().chain(b"%PDF-1.7".iter().copied()).collect(), 2010, text(false)),
        ("zip local", b"PK\x03\x04\x14\x00\x00\x00\x08\x00".to_vec(), 50, ResourceKind::Archive { bytes: 50, format: ArchiveFormat::Zip }),
        ("zip empty", b"PK\x05\x06".to_vec().into_iter().chain([0; 18]).collect(), 22, ResourceKind::Archive { bytes: 22, format: ArchiveFormat::Zip }),
        ("zip spanned", b"PK\x07\x08pk".to_vec(), 6, ResourceKind::Archive { bytes: 6, format: ArchiveFormat::Zip }),
        ("utf8 prose", "fn main() { println!(\"héllo 世界\"); }\n".as_bytes().to_vec(), 38, text(false)),
        ("utf16le bom", vec![0xFF, 0xFE, b'a', 0, b'\n', 0], 6, text(false)),
        ("utf8 bom", b"\xEF\xBB\xBFhello".to_vec(), 8, text(false)),
        ("svg with prolog", b"<?xml version=\"1.0\"?>\n<!-- c -->\n<svg xmlns=\"http://www.w3.org/2000/svg\"><rect/></svg>".to_vec(), 90, text(true)),
        ("elf", b"\x7fELF\x02\x01\x01\x00".to_vec(), 9, unknown(9, b"\x7fELF\x02\x01\x01\x00")),
        ("nul inside", b"abc\0def\n".to_vec(), 8, unknown(8, b"abc\0def\n")),
        ("empty", Vec::new(), 0, text(false)),
    ];
    for (name, bytes, total, expected) in &cases {
        assert_eq!(
            &classify_bytes(bytes, *total),
            expected,
            "{name}: {bytes:?}"
        );
    }
}

#[test]
fn w90_classify_bytes_text_boundaries_at_the_64k_cut_and_the_sniff_window() {
    let text = ResourceKind::TextSource { is_svg: false };
    let mut head = vec![b'a'; CLASSIFY_MAX_READ - 1];
    head.extend_from_slice("é".as_bytes());
    assert_eq!(
        classify_bytes(&head[..CLASSIFY_MAX_READ], CLASSIFY_MAX_READ as u64 + 1),
        text
    );
    head.truncate(CLASSIFY_MAX_READ - 1);
    head.extend_from_slice("€".as_bytes());
    assert_eq!(classify_bytes(&head, CLASSIFY_MAX_READ as u64 + 2), text);
    head.truncate(CLASSIFY_MAX_READ - 1);
    head.push(0xFF);
    assert_eq!(classify_bytes(&head, CLASSIFY_MAX_READ as u64 + 1), text);
    head[CLASSIFY_MAX_READ - 1] = 0;
    assert_eq!(classify_bytes(&head, CLASSIFY_MAX_READ as u64 + 1), text);
    let mut beyond = vec![b'a'; CLASSIFY_MAX_READ];
    beyond[8191] = 0;
    assert_eq!(
        classify_bytes(&beyond, CLASSIFY_MAX_READ as u64),
        ResourceKind::UnknownBinary {
            bytes: CLASSIFY_MAX_READ as u64,
            magic: [b'a'; 8]
        }
    );
    beyond[8191] = b'a';
    beyond[8192] = 0;
    assert_eq!(classify_bytes(&beyond, CLASSIFY_MAX_READ as u64), text);
    let mut split = vec![b'x'; CLASSIFY_MAX_READ + 1];
    split[CLASSIFY_MAX_READ - 1] = 0xE2;
    split[CLASSIFY_MAX_READ] = 0x82;
    assert_eq!(classify_bytes(&split, CLASSIFY_MAX_READ as u64 + 2), text);
}

#[test]
fn w90_extension_never_decides() {
    let fx = make_fixture("w90-ext-");
    let lying_txt = write_bytes(&fx.root, "photo.txt", &png_header(4, 4));
    let lying_png = write_bytes(&fx.root, "notes.png", b"just text, not an image\n");
    let txt = classify_path(&lying_txt).expect("classify .txt");
    assert!(
        matches!(
            txt.kind,
            ResourceKind::StandardRaster {
                format: ImageFormat::Png,
                width: 4,
                height: 4,
                ..
            }
        ),
        "{:?}",
        txt.kind
    );
    let png = classify_path(&lying_png).expect("classify .png");
    assert_eq!(png.kind, ResourceKind::TextSource { is_svg: false });
    assert_eq!(png.head_bytes_read, 24);
}

#[test]
fn w90_classify_path_errors() {
    let fx = make_fixture("w90-err-");
    let dir = fx.root.join("sub");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let err = classify_path(&dir).expect_err("directory");
    assert_eq!(err.code, ErrorCode::Unsupported, "{err:?}");
    assert!(err.message.contains("not a regular file"), "{err:?}");
    let target = write_bytes(&fx.root, "target.txt", b"hi\n");
    let link = fx.root.join("link.txt");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    let err = classify_path(&link).expect_err("symlink");
    assert_eq!(err.code, ErrorCode::Unsupported, "{err:?}");
    let err = classify_path(&fx.root.join("missing.txt")).expect_err("missing");
    assert_eq!(err.code, ErrorCode::NotFound, "{err:?}");
    let app = App::new(AppConfig::with_storage_root(fx.storage.clone())).expect("app");
    let project = open_untrusted(&app, &fx.root);
    let err = app
        .classify(project, Path::new("../outside.txt"))
        .expect_err("outside");
    assert_eq!(err.code, ErrorCode::Permission, "{err:?}");
    let err = app
        .classify(project, Path::new("sub"))
        .expect_err("dir via App");
    assert_eq!(err.code, ErrorCode::Unsupported, "{err:?}");
    let ok = app.classify(project, &target).expect("file via App");
    assert_eq!(ok.kind, ResourceKind::TextSource { is_svg: false });
}

fn fifo(path: &Path) {
    let dir = std::fs::File::open(path.parent().expect("fifo parent")).expect("open parent");
    let name = path.file_name().expect("fifo name");
    rustix::fs::mknodat(
        &dir,
        name,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .expect("mkfifo");
}

/// Runs `probe` on its own thread and fails when it has not answered within `bound`: a
/// blocking router shows as this timeout, not as a hung test binary.
fn within<T: Send + 'static>(
    bound: std::time::Duration,
    what: &'static str,
    probe: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(probe());
    });
    rx.recv_timeout(bound)
        .unwrap_or_else(|_| panic!("{what} did not answer within {bound:?} (blocked)"))
}

#[test]
fn w90_classify_path_refuses_a_fifo_without_blocking() {
    let fx = make_fixture("w90-fifo-");
    let pipe = fx.root.join("pipe");
    fifo(&pipe);
    let probed = pipe.clone();
    let resource = within(
        std::time::Duration::from_secs(5),
        "classify_path on a FIFO with no writer",
        move || classify_path(&probed),
    )
    .expect_err("a FIFO is not a regular file");
    assert_eq!(resource.code, ErrorCode::Unsupported, "{resource:?}");
    assert!(
        resource.message.contains("not a regular file"),
        "{resource:?}"
    );
    let app = App::new(AppConfig::with_storage_root(fx.storage.clone())).expect("app");
    let project = open_untrusted(&app, &fx.root);
    let app2 = App::new(AppConfig::with_storage_root(fx.storage.clone())).expect("app");
    let project2 = open_untrusted(&app2, &fx.root);
    let pipe2 = pipe.clone();
    let refused = within(
        std::time::Duration::from_secs(5),
        "open_document_with on a FIFO",
        move || {
            app2.open_document_with(
                project2,
                &pipe2,
                &scode_app::OpenOpts {
                    allow_binary: true,
                    ..Default::default()
                },
            )
        },
    )
    .expect_err("a FIFO is never a document");
    assert_eq!(refused.code, ErrorCode::Unsupported, "{refused:?}");
    assert!(
        refused.message.contains("not a regular file"),
        "{refused:?}"
    );
    assert!(app.documents(project).is_empty());
}

#[test]
fn w90_open_document_fails_closed_on_router_errors() {
    let fx = make_fixture("w90-closed-");
    let dir = fx.root.join("sub");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let app = App::new(AppConfig::with_storage_root(fx.storage.clone())).expect("app");
    let project = open_untrusted(&app, &fx.root);
    for opts in [
        scode_app::OpenOpts::default(),
        scode_app::OpenOpts {
            allow_binary: true,
            ..Default::default()
        },
    ] {
        let err = app
            .open_document_with(project, &dir, &opts)
            .expect_err("a directory is not a document");
        assert_eq!(err.code, ErrorCode::Unsupported, "{err:?}");
        assert!(
            err.message.contains("not a regular file"),
            "the router's own refusal, not the read error: {err:?}"
        );
    }
    assert!(app.documents(project).is_empty());
    let text = write_bytes(&fx.root, "ok.txt", b"hi\n");
    let doc = app.open_document(project, &text).expect("text still opens");
    assert!(!app.document(doc).expect("info").binary);
}

#[test]
fn w90_open_document_refusal_tokens_and_allow_binary_override() {
    let fx = make_fixture("w90-tokens-");
    let png = write_bytes(&fx.root, "dot.png", &png_header(4, 4));
    let pdf = write_bytes(&fx.root, "doc.pdf", b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n");
    let zip = write_bytes(&fx.root, "a.zip", b"PK\x03\x04\x14\x00\x00\x00\x08\x00rest");
    let svg = write_bytes(
        &fx.root,
        "v.svg",
        b"<svg xmlns='http://www.w3.org/2000/svg'/>\n",
    );
    let app = App::new(AppConfig::with_storage_root(fx.storage.clone())).expect("app");
    let project = open_untrusted(&app, &fx.root);
    for (path, token) in [
        (&png, "classified:StandardRaster:"),
        (&pdf, "classified:Pdf:"),
        (&zip, "classified:Archive:"),
    ] {
        let err = app
            .open_document(project, path)
            .expect_err("non-text open refuses");
        assert_eq!(err.code, ErrorCode::Unsupported, "{err:?}");
        let detail = err.detail.clone().unwrap_or_default();
        assert!(
            detail.starts_with(token),
            "{token} not at start of {detail}"
        );
    }
    assert!(app.documents(project).is_empty());
    let doc = app.open_document(project, &svg).expect("svg is text");
    assert!(
        !app.document(doc).expect("info").binary,
        "svg opens as text"
    );
    let forced = app
        .open_document_with(
            project,
            &png,
            &scode_app::OpenOpts {
                allow_binary: true,
                ..Default::default()
            },
        )
        .expect("allow_binary opens the png as text");
    assert!(app.document(forced).expect("info").binary);
    let resource = app.classify(project, &png).expect("classify");
    assert_eq!(
        resource.kind,
        ResourceKind::StandardRaster {
            width: 4,
            height: 4,
            bytes: 33,
            format: ImageFormat::Png
        }
    );
}
