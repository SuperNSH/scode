//! Shared helpers for the `scode-archive` integration tests: fixture builders (the `zip`
//! crate for realistic archives, a hand builder for hostile ones) and a supervisor pointed
//! at the real binary.

#![allow(dead_code)]

use std::ffi::OsString;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::ipc::Op;
use scode_service::locator::ServiceId;
use scode_service::supervisor::{Launch, Supervisor, SupervisorConfig};

pub const ID: &str = "scode-archive";

/// One entry of a hand-built archive (`compressed` is what goes into the file verbatim).
pub struct RawEntry {
    /// Name bytes as stored (any encoding).
    pub name: Vec<u8>,
    /// Compression method field (both headers).
    pub method: u16,
    /// General-purpose flags (both headers).
    pub flags: u16,
    /// Bytes stored in the file.
    pub compressed: Vec<u8>,
    /// Declared size (central directory; local unless `descriptor`).
    pub size: u32,
    /// Declared CRC-32.
    pub crc: u32,
    /// DOS date/time fields.
    pub dos: (u16, u16),
    /// Write a trailing data descriptor (sig, crc, size, size) and zero sizes in the local header.
    pub descriptor: bool,
    /// Extra field bytes for the central directory record.
    pub extra: Vec<u8>,
}

impl RawEntry {
    /// A stored entry with correct size and CRC.
    pub fn stored(name: &str, data: &[u8]) -> Self {
        Self {
            name: name.as_bytes().to_vec(),
            method: 0,
            flags: 0x0800,
            compressed: data.to_vec(),
            size: data.len() as u32,
            crc: crc32(data),
            dos: (0x5421, 0x6000),
            descriptor: false,
            extra: Vec::new(),
        }
    }

    /// A deflated entry with correct size and CRC.
    pub fn deflated(name: &str, data: &[u8]) -> Self {
        let mut entry = Self::stored(name, data);
        entry.method = 8;
        entry.compressed = raw_deflate(data);
        entry
    }
}

/// CRC-32 (IEEE) of `bytes`.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    crc ^ 0xFFFF_FFFF
}

fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// Builds a ZIP file byte for byte: local headers + data, central directory, EOCD.
pub fn build(entries: &[RawEntry], comment: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for entry in entries {
        let local_offset = out.len() as u32;
        let flags = entry.flags | if entry.descriptor { 0x0008 } else { 0 };
        let (lsize, lcrc) = if entry.descriptor {
            (0, 0)
        } else {
            (entry.size, entry.crc)
        };
        out.extend_from_slice(b"PK\x03\x04");
        push_u16(&mut out, 20);
        push_u16(&mut out, flags);
        push_u16(&mut out, entry.method);
        push_u16(&mut out, entry.dos.1);
        push_u16(&mut out, entry.dos.0);
        push_u32(&mut out, lcrc);
        push_u32(&mut out, lsize);
        push_u32(
            &mut out,
            if entry.descriptor {
                0
            } else {
                entry.compressed.len() as u32
            },
        );
        push_u16(&mut out, entry.name.len() as u16);
        push_u16(&mut out, 0);
        out.extend_from_slice(&entry.name);
        out.extend_from_slice(&entry.compressed);
        if entry.descriptor {
            out.extend_from_slice(b"PK\x07\x08");
            push_u32(&mut out, entry.crc);
            push_u32(&mut out, entry.size);
            push_u32(&mut out, entry.compressed.len() as u32);
        }
        central.extend_from_slice(b"PK\x01\x02");
        push_u16(&mut central, 20);
        push_u16(&mut central, 20);
        push_u16(&mut central, flags);
        push_u16(&mut central, entry.method);
        push_u16(&mut central, entry.dos.1);
        push_u16(&mut central, entry.dos.0);
        push_u32(&mut central, entry.crc);
        push_u32(&mut central, entry.compressed.len() as u32);
        push_u32(&mut central, entry.size);
        push_u16(&mut central, entry.name.len() as u16);
        push_u16(&mut central, entry.extra.len() as u16);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u32(&mut central, 0);
        push_u32(&mut central, local_offset);
        central.extend_from_slice(&entry.name);
        central.extend_from_slice(&entry.extra);
    }
    let cd_off = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, entries.len() as u16);
    push_u16(&mut out, entries.len() as u16);
    push_u32(&mut out, central.len() as u32);
    push_u32(&mut out, cd_off);
    push_u16(&mut out, comment.len() as u16);
    out.extend_from_slice(comment);
    out
}

/// Raw deflate stream of `data` (level 6), cut out of a one-entry `zip`-crate archive.
pub fn raw_deflate(data: &[u8]) -> Vec<u8> {
    let bytes = zip_bytes(&[("x", false, data)], b"");
    let lfh = lfh_offsets(&bytes)[0];
    let nlen = u16::from_le_bytes([bytes[lfh + 26], bytes[lfh + 27]]) as usize;
    let elen = u16::from_le_bytes([bytes[lfh + 28], bytes[lfh + 29]]) as usize;
    let cd = cd_offsets(&bytes)[0];
    let csize = u32::from_le_bytes(bytes[cd + 20..cd + 24].try_into().unwrap()) as usize;
    bytes[lfh + 30 + nlen + elen..lfh + 30 + nlen + elen + csize].to_vec()
}

/// Archive from the `zip` crate: `(name, is_dir, data)` with deflate for files, optional comment.
pub fn zip_bytes(entries: &[(&str, bool, &[u8])], comment: &[u8]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, is_dir, data) in entries {
        if *is_dir {
            writer
                .add_directory(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
        } else {
            writer
                .start_file(
                    *name,
                    zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated),
                )
                .unwrap();
            writer.write_all(data).unwrap();
        }
    }
    writer
        .set_raw_comment(comment.to_vec().into_boxed_slice())
        .unwrap();
    writer.finish().unwrap().into_inner()
}

/// Parses the directory of `bytes` in memory.
pub fn open(bytes: &[u8]) -> ScodeResult<scode_archive::zip::Archive> {
    scode_archive::zip::read_directory(bytes)
}

/// The error code of a failed `open`.
pub fn open_code(bytes: &[u8]) -> ErrorCode {
    open(bytes).expect_err("refused").code
}

/// Offset of the EOCD record in a built archive.
pub fn eocd_at(bytes: &[u8]) -> usize {
    bytes
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .expect("eocd")
}

/// Offsets of every central directory header.
pub fn cd_offsets(bytes: &[u8]) -> Vec<usize> {
    bytes
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == b"PK\x01\x02")
        .map(|(i, _)| i)
        .collect()
}

/// Offsets of every local file header.
pub fn lfh_offsets(bytes: &[u8]) -> Vec<usize> {
    bytes
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == b"PK\x03\x04")
        .map(|(i, _)| i)
        .collect()
}

pub fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_scode-archive"))
}

pub fn scratch(tag: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix(&format!("scode-archive-{tag}-"))
        .tempdir_in(std::env::temp_dir())
        .expect("scratch dir");
    std::fs::create_dir_all(dir.path().join("services")).expect("services dir");
    std::os::unix::fs::symlink(exe(), dir.path().join("services").join(ID)).expect("symlink");
    dir
}

pub fn config(dir: &tempfile::TempDir) -> SupervisorConfig {
    SupervisorConfig {
        services_dir: dir.path().join("services"),
        data_dir: dir.path().join("data"),
        request_timeout: Duration::from_secs(10),
        kill_grace: Duration::from_millis(250),
        hidden_shutdown: Duration::from_millis(200),
        memory_limit: None,
        ..SupervisorConfig::default()
    }
}

pub fn open_doc(path: &std::path::Path) -> OwnedFd {
    rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .expect("open doc")
}

/// Writes `bytes` to a file and opens it as the document fd.
pub fn doc(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> OwnedFd {
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).expect("write doc");
    open_doc(&path)
}

pub fn doc_memfd(bytes: &[u8]) -> OwnedFd {
    let file = tempfile::tempfile_in(std::env::temp_dir()).expect("memfd-like tmpfile");
    file.write_all_at(bytes, 0).expect("write");
    OwnedFd::from(file)
}

pub fn service_id() -> ServiceId {
    ServiceId::new(ID).expect("service id")
}

/// Spawns the real binary with the document on fd 0, sandboxed.
pub fn spawn(
    supervisor: &Supervisor,
    doc: OwnedFd,
) -> ScodeResult<scode_service::supervisor::ServiceHandle> {
    let mut launch = Launch::new(doc, Vec::<OsString>::new());
    launch.sandbox = true;
    supervisor.spawn(&service_id(), launch)
}

pub fn req(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    op: Op,
    params: serde_json::Value,
) -> ScodeResult<scode_service::ipc::Delivered> {
    supervisor.request(handle, op, params, Duration::from_secs(10))
}

pub fn tree() -> Op {
    Op::Custom("tree".into())
}

pub fn read() -> Op {
    Op::Custom("read".into())
}

pub fn ok(delivered: &scode_service::ipc::Delivered) -> serde_json::Value {
    match &delivered.reply {
        scode_service::ipc::Reply::Ok(frame) => frame.result.clone(),
        scode_service::ipc::Reply::Err(frame) => panic!("unexpected error {:?}", frame.error),
    }
}

pub fn err(delivered: &scode_service::ipc::Delivered) -> ScodeError {
    match &delivered.reply {
        scode_service::ipc::Reply::Ok(frame) => panic!("unexpected ok {:?}", frame.result),
        scode_service::ipc::Reply::Err(frame) => frame.error.to_scode(),
    }
}

pub fn proc_exists(pid: i32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

pub fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    predicate()
}

/// `Threads:` field of `/proc/<pid>/status`.
pub fn threads_of(pid: i32) -> usize {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap()
        .lines()
        .find(|line| line.starts_with("Threads:"))
        .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

/// PSS in KiB from `/proc/<pid>/smaps_rollup`.
pub fn pss_kib(pid: i32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
        .unwrap()
        .lines()
        .find(|line| line.starts_with("Pss:"))
        .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

/// (utime + stime ticks, voluntary context switches) of a process from `/proc/<pid>/stat`
/// and `/proc/<pid>/status`.
pub fn cpu_ticks_and_voluntary(pid: i32) -> (u64, u64) {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields: Vec<&str> = stat
        .rsplit(')')
        .next()
        .unwrap()
        .split_whitespace()
        .collect();
    let ticks: u64 = fields[11].parse().unwrap_or(0) + fields[12].parse().unwrap_or(0);
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let voluntary = status
        .lines()
        .find(|line| line.starts_with("voluntary_ctxt_switches:"))
        .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0);
    (ticks, voluntary)
}
