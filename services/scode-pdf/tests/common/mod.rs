//! Shared helpers: a supervisor over the real `scode-pdf` binary, generated PDFs, `/proc` readers.

#![allow(dead_code, unused_imports)]

pub use scode_pdf::pdfgen::{PageTreeBomb, TOPICS, heading, make_dense_pdf, make_pdf};

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fs::{Mode, OFlags};
use scode_proto::ScodeResult;
use scode_service::ipc::{Delivered, Op, Reply};
use scode_service::locator::ServiceId;
use scode_service::sandbox::SandboxPolicy;
use scode_service::supervisor::{Launch, ServiceHandle, Supervisor, SupervisorConfig};

pub const PDF: &str = "scode-pdf";
pub const TIMEOUT: Duration = Duration::from_secs(10);

pub fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_scode-pdf"))
}

/// A scratch dir under `$TMPDIR` (never `/tmp`: the brief's rule) holding `services/scode-pdf`.
pub struct Scratch {
    pub dir: PathBuf,
}

impl Scratch {
    pub fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("scode-pdf-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("services")).expect("scratch dir");
        let link = dir.join("services").join(PDF);
        if !link.exists() {
            std::os::unix::fs::symlink(exe(), &link).expect("symlink scode-pdf");
        }
        Self { dir }
    }

    pub fn supervisor(&self) -> Supervisor {
        Supervisor::new(SupervisorConfig {
            services_dir: self.dir.join("services"),
            data_dir: self.dir.join("data"),
            sandbox: SandboxPolicy {
                font_dirs: Vec::new(),
                ..SandboxPolicy::default()
            },
            request_timeout: TIMEOUT,
            kill_grace: Duration::from_millis(250),
            ..SupervisorConfig::default()
        })
    }

    pub fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::write(&path, bytes).expect("write fixture");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Opens `path` the way the host does: `O_RDONLY | O_NOFOLLOW`.
pub fn open_doc(path: &Path) -> OwnedFd {
    rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .expect("open doc")
}

pub fn spawn(supervisor: &Supervisor, doc: OwnedFd, sandbox: bool) -> ScodeResult<ServiceHandle> {
    let mut launch = Launch::new(doc, Vec::<OsString>::new());
    launch.sandbox = sandbox;
    supervisor.spawn(&ServiceId::new(PDF).expect("service id"), launch)
}

pub fn spawn_file(
    supervisor: &Supervisor,
    path: &Path,
    sandbox: bool,
) -> ScodeResult<ServiceHandle> {
    spawn(supervisor, open_doc(path), sandbox)
}

pub fn request(
    supervisor: &Supervisor,
    handle: &ServiceHandle,
    op: Op,
    params: serde_json::Value,
) -> ScodeResult<Delivered> {
    supervisor.request(handle, op, params, TIMEOUT)
}

pub fn ok(delivered: &Delivered) -> &serde_json::Value {
    match &delivered.reply {
        Reply::Ok(frame) => &frame.result,
        Reply::Err(frame) => panic!("expected ok, got {frame:?}"),
    }
}

pub fn error(delivered: &Delivered) -> &scode_service::ipc::WireError {
    match &delivered.reply {
        Reply::Ok(frame) => panic!("expected an error, got {frame:?}"),
        Reply::Err(frame) => &frame.error,
    }
}

pub fn proc_exists(pid: i32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// `Pss:` of `/proc/<pid>/smaps_rollup`, in KiB.
pub fn pss_kib(pid: i32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    text.lines()
        .find(|l| l.starts_with("Pss:"))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// `(utime + stime)` ticks of the process from `/proc/<pid>/stat` (fields 14 and 15).
pub fn cpu_ticks(pid: i32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after = text.rfind(')')?;
    let fields: Vec<&str> = text[after + 2..].split_whitespace().collect();
    let utime: u64 = fields[11].parse().ok()?;
    let stime: u64 = fields[12].parse().ok()?;
    Some(utime + stime)
}

/// `(voluntary, nonvoluntary)` context switches from `/proc/<pid>/status`.
pub fn ctx_switches(pid: i32) -> Option<(u64, u64)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let get = |key: &str| -> Option<u64> {
        text.lines()
            .find(|l| l.starts_with(key))?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
    };
    Some((
        get("voluntary_ctxt_switches:")?,
        get("nonvoluntary_ctxt_switches:")?,
    ))
}

/// Threads of the process: entries of `/proc/<pid>/task`.
pub fn threads(pid: i32) -> usize {
    std::fs::read_dir(format!("/proc/{pid}/task"))
        .map(|d| d.count())
        .unwrap_or(0)
}

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

pub fn seed(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/fuzz")
        .join(name)
}

pub const SEEDS: [&str; 14] = [
    "fuzz-01-jpx-oom.pdf",
    "fuzz-02-ccitt-oom.bin",
    "fuzz-03-ccitt-hang.bin",
    "fuzz-04-render-hang.pdf",
    "fuzz-05-glyph-cache-overflow.pdf",
    "fuzz-06-ops-parse-oob.pdf",
    "fuzz-07-hayro-font-diff-overflow.pdf",
    "fuzz-08-predictor-mul-overflow.bin",
    "fuzz-09-predictor-div-zero.bin",
    "fuzz-10-ccitt-rows-past-the-limit.bin",
    "fuzz-11-jbig2-empty-height-classes.pdf",
    "fuzz-12-jbig2-refinement-past-the-page.bin",
    "fuzz-13-cid-widths-over-45-million-cids.pdf",
    "fuzz-14-jbig2-pattern-128-wide.bin",
];

/// `data` as a `FlateDecode` stream decodes to: zlib-wrapped deflate.
pub fn zlib(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(data).expect("deflate");
    encoder.finish().expect("finish deflate")
}

/// A one-page PDF of `content` (its content stream, Flate-compressed) with Helvetica as `/F1`
/// and a `MediaBox` of `media`.
pub fn flate_page(media: &str, content: &[u8]) -> Vec<u8> {
    flate_pages(media, &[content])
}

/// A PDF of one page per content stream, all `media`-sized, Helvetica as `/F1`.
pub fn flate_pages(media: &str, contents: &[&[u8]]) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        Vec::new(),
        // why: WinAnsi lets a Latin-1 byte in a literal string name its character.
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
    ];
    let mut kids = Vec::new();
    for content in contents {
        objects.push(flate_stream(content));
        let content_id = objects.len();
        objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox {media} /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>").into_bytes());
        kids.push(objects.len());
    }
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids.iter()
            .map(|k| format!("{k} 0 R"))
            .collect::<Vec<_>>()
            .join(" "),
        kids.len()
    )
    .into_bytes();
    scode_pdf::pdfgen::assemble(&objects)
}

fn flate_stream(content: &[u8]) -> Vec<u8> {
    let z = zlib(content);
    let mut stream =
        format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", z.len()).into_bytes();
    stream.extend_from_slice(&z);
    stream.extend_from_slice(b"\nendstream");
    stream
}

/// One `Tj` of `glyphs` letters inside a Flate stream (H12: a few kilobytes on disk).
pub fn text_bomb(glyphs: usize) -> Vec<u8> {
    let content = format!("BT /F1 12 Tf 72 700 Td ({}) Tj ET\n", "a".repeat(glyphs)).into_bytes();
    flate_page("[0 0 612 792]", &content)
}

/// `n` glyphs at one place, each a piece of its own (H13).
pub fn pieces_bomb(n: usize) -> Vec<u8> {
    // why: a direction change starts a new run, and text squeezed to 5 % makes every pair overlap by under 0.15 em, which the line joiner treats as touching.
    const NARROW: &[u8] = b"ijlrtf";
    let (c, s) = (10f64.to_radians().cos(), 10f64.to_radians().sin());
    let mut content = String::from("BT /F1 12 Tf 5 Tz\n");
    for k in 0..n {
        let b = if k % 2 == 0 { s } else { -s };
        content.push_str(&format!(
            "{c:.6} {b:.6} {} {c:.6} 72 700 Tm ({}) Tj\n",
            -b,
            NARROW[k % NARROW.len()] as char
        ));
    }
    content.push_str("ET\n");
    flate_page("[0 0 612 792]", content.as_bytes())
}

/// A page of `ops` one-glyph `Tj` operators.
pub fn many_tj(ops: usize) -> Vec<u8> {
    let content = format!(
        "BT /F1 6 Tf 1 0 0 1 72 700 Tm {}ET\n",
        "(a) Tj ".repeat(ops)
    );
    flate_page("[0 0 612 792]", content.as_bytes())
}

/// A page of `ops` path operators without a painting one.
pub fn many_path_ops(ops: usize) -> Vec<u8> {
    let content = "0 0 m\n".repeat(ops);
    flate_page("[0 0 612 792]", content.as_bytes())
}

/// `pages` dense pages of `glyphs` letters each (one `Tj` a page).
pub fn dense_pages(pages: usize, glyphs: usize) -> Vec<u8> {
    let contents: Vec<Vec<u8>> = (0..pages)
        .map(|p| {
            format!(
                "BT /F1 6 Tf 72 700 Td (p{p} {}) Tj ET\n",
                "a".repeat(glyphs)
            )
            .into_bytes()
        })
        .collect();
    let refs: Vec<&[u8]> = contents.iter().map(Vec::as_slice).collect();
    flate_pages("[0 0 612 792]", &refs)
}

fn literal(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for c in text.chars() {
        match c {
            '(' | ')' | '\\' => {
                out.push(b'\\');
                out.push(c as u8);
            }
            c if (c as u32) < 256 => out.push(c as u8),
            _ => out.push(b'?'),
        }
    }
    out
}

/// A page of `lines` accented lines with `needle` on the first and the last (H14).
pub fn accented_lines(lines: usize, needle: &str) -> Vec<u8> {
    let mut content = b"BT /F1 11 Tf 1 0 0 1 72 720 Tm 14 TL (".to_vec();
    content.extend(literal(&format!(
        "Un rapport sévère: le mot {needle} est loin ci-dessous."
    )));
    content.extend_from_slice(b") Tj T*\n");
    for i in 0..lines {
        content.extend_from_slice(b"(");
        content.extend(literal(&format!("Ligne numéro {i}: café, naïve, über, déjà vu, À bientôt, sévère, çà et là, très bien, élève, Noël, garçon.")));
        content.extend_from_slice(b") Tj T*\n");
    }
    content.extend_from_slice(b"(");
    content.extend(literal(&format!(
        "Voici le {needle} après beaucoup de lignes accentuées, n'est-ce pas?"
    )));
    content.extend_from_slice(b") Tj ET\n");
    flate_page("[0 0 612 792]", &content)
}

/// A page placing a 1 x 1 image `images` times.
pub fn many_images(images: usize) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /Im 5 0 R >> >> /Contents 4 0 R >>".to_vec(),
    ];
    let mut content = String::with_capacity(images * 40);
    for i in 0..images {
        content.push_str(&format!(
            "q 4 0 0 4 {} {} cm /Im Do Q\n",
            10 + (i % 100) * 6,
            10 + (i / 100) * 6
        ));
    }
    objects.push(flate_stream(content.as_bytes()));
    objects.push(b"<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\x80\nendstream".to_vec());
    scode_pdf::pdfgen::assemble(&objects)
}

/// `status` → `peakBytes` of the service.
pub fn peak_bytes(supervisor: &Supervisor, handle: &ServiceHandle) -> i64 {
    let status = request(supervisor, handle, Op::Status, serde_json::json!({})).expect("status");
    ok(&status)["peakBytes"].as_i64().unwrap_or(0)
}
