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
