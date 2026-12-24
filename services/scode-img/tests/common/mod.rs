#![allow(dead_code)]

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use image::codecs::jpeg::JpegEncoder;
use image::{ImageBuffer, ImageFormat, Luma, Rgb, RgbImage, Rgba, RgbaImage};
use scode_proto::ScodeResult;
use scode_service::ipc::wire::ReplyOkFrame;
use scode_service::ipc::{Delivered, Op, Reply, WireError};
use scode_service::locator::ServiceId;
use scode_service::supervisor::{Launch, ServiceHandle, Supervisor, SupervisorConfig};

pub const SERVICE: &str = "scode-img";

pub fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_scode-img"))
}

pub fn scratch(tag: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix(&format!("scode-img-{tag}-"))
        .tempdir_in(std::env::temp_dir())
        .expect("scratch dir");
    std::fs::create_dir_all(dir.path().join("services")).expect("services dir");
    std::os::unix::fs::symlink(exe(), dir.path().join("services").join(SERVICE)).expect("symlink");
    dir
}

pub fn config(dir: &tempfile::TempDir) -> SupervisorConfig {
    SupervisorConfig {
        services_dir: dir.path().join("services"),
        data_dir: dir.path().join("data"),
        request_timeout: Duration::from_secs(120),
        kill_grace: Duration::from_millis(250),
        hidden_shutdown: Duration::from_secs(1),
        memory_limit: None,
        ..SupervisorConfig::default()
    }
}

pub fn service_id() -> ServiceId {
    ServiceId::new(SERVICE).expect("service id")
}

pub fn fixture(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> (PathBuf, OwnedFd) {
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).expect("write fixture");
    let doc = open_doc(&path);
    (path, doc)
}

pub fn open_doc(path: &Path) -> OwnedFd {
    let file = std::fs::File::open(path).expect("open doc");
    file.into()
}

pub fn spawn(supervisor: &Supervisor, doc: OwnedFd) -> ScodeResult<ServiceHandle> {
    let mut launch = Launch::new(doc, Vec::<OsString>::new());
    launch.sandbox = true;
    supervisor.spawn(&service_id(), launch)
}

pub fn open_service(
    supervisor: &Supervisor,
    dir: &tempfile::TempDir,
    name: &str,
    bytes: &[u8],
) -> ServiceHandle {
    let (_path, doc) = fixture(dir, name, bytes);
    spawn(supervisor, doc).expect("spawn")
}

pub fn op(name: &str) -> Op {
    match name {
        "open" => Op::Open,
        "close" => Op::Close,
        "status" => Op::Status,
        other => Op::Custom(other.to_owned()),
    }
}

pub fn request(
    supervisor: &Supervisor,
    handle: &ServiceHandle,
    name: &str,
    params: serde_json::Value,
) -> Delivered {
    supervisor
        .request(handle, op(name), params, Duration::from_secs(120))
        .expect("request delivered")
}

pub fn ok(delivered: &Delivered) -> &ReplyOkFrame {
    let Reply::Ok(frame) = &delivered.reply else {
        panic!("expected ok, got {:?}", delivered.reply);
    };
    frame
}

pub fn err(delivered: &Delivered) -> &WireError {
    let Reply::Err(frame) = &delivered.reply else {
        panic!("expected error, got {:?}", delivered.reply);
    };
    &frame.error
}

pub fn check_pixel_contract(delivered: &Delivered) -> (u32, u32) {
    let header = delivered
        .pixel_header()
        .unwrap_or_else(|| panic!("inline pixels, got {:?}", delivered.reply));
    assert_eq!(
        u64::from(header.w) * u64::from(header.h) * 4,
        delivered.pixels.len() as u64
    );
    (header.w, header.h)
}

pub fn pixel(delivered: &Delivered, x: u32, y: u32, w: u32) -> Rgba<u8> {
    let at = ((y * w + x) * 4) as usize;
    Rgba([
        delivered.pixels[at],
        delivered.pixels[at + 1],
        delivered.pixels[at + 2],
        delivered.pixels[at + 3],
    ])
}

pub fn near(actual: Rgba<u8>, expected: [u8; 4], tolerance: u8) -> bool {
    (0..4)
        .into_iter()
        .all(|c| actual.0[c].abs_diff(expected[c]) <= tolerance)
}

pub fn crc32(bytes: &[u8]) -> [u8; 4] {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    (!crc).to_be_bytes()
}

pub fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out.extend_from_slice(&crc32(&out[out.len() - body.len() - 4..]));
}

pub fn png_bomb(width: u32, height: u32) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = width.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png_chunk(&mut png, b"IHDR", &ihdr);
    png_chunk(&mut png, b"IDAT", &[0x78, 0x9c, 0x01]);
    png_chunk(&mut png, b"IEND", &[]);
    png
}

pub fn pattern_for(w: u32, h: u32) -> impl Fn(u32, u32) -> Rgb<u8> {
    move |x, y| pattern(x, y, w, h)
}

pub fn pattern(x: u32, y: u32, w: u32, h: u32) -> Rgb<u8> {
    let block = 512;
    let corner = |cx: u32, cy: u32, colour: [u8; 3]| {
        (x >= cx && x < cx + block && y >= cy && y < cy + block).then_some(colour)
    };
    let (cx, cy) = (w.saturating_sub(block) / 2, h.saturating_sub(block) / 2);
    if let Some(colour) = corner(0, 0, [220, 30, 30])
        .or_else(|| corner(w - block, 0, [30, 200, 30]))
        .or_else(|| corner(0, h - block, [30, 30, 220]))
        .or_else(|| corner(w - block, h - block, [220, 200, 30]))
        .or_else(|| corner(cx, cy, [245, 245, 245]))
    {
        return Rgb(colour);
    }
    Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, 128])
}

pub fn encode_jpeg(w: u32, h: u32, f: impl Fn(u32, u32) -> Rgb<u8>) -> Vec<u8> {
    let image = RgbImage::from_fn(w, h, f);
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 95)
        .encode_image(&image)
        .expect("jpeg encode");
    bytes
}

pub fn jpeg_24mp() -> Vec<u8> {
    static JPEG: OnceLock<Vec<u8>> = OnceLock::new();
    JPEG.get_or_init(|| encode_jpeg(6000, 4000, pattern_for(6000, 4000)))
        .clone()
}

pub fn png_rgba(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    let image = RgbaImage::from_pixel(w, h, Rgba(rgba));
    let mut bytes = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Png)
        .expect("png encode");
    bytes
}

pub fn tiff_strips(w: u32, h: u32) -> Vec<u8> {
    let image = RgbImage::from_fn(w, h, pattern_for(w, h));
    let mut bytes = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Tiff)
        .expect("tiff encode");
    bytes
}

pub fn gray_tiff(w: u32, h: u32) -> Vec<u8> {
    let image = ImageBuffer::<Luma<u8>, Vec<u8>>::from_fn(w, h, |x, _| Luma([(x * 255 / w) as u8]));
    let mut bytes = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Tiff)
        .expect("tiff encode");
    bytes
}

pub fn encode_webp(w: u32, h: u32) -> Vec<u8> {
    let image = RgbImage::from_fn(w, h, pattern_for(w, h));
    let mut bytes = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::WebP)
        .expect("webp encode");
    bytes
}

pub fn encode_gif(w: u32, h: u32) -> Vec<u8> {
    let image = RgbImage::from_fn(w, h, pattern_for(w, h));
    let mut bytes = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Gif)
        .expect("gif encode");
    bytes
}

pub fn with_jpeg_exif_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    assert!(jpeg.starts_with(&[0xFF, 0xD8]));
    let mut exif = b"Exif\0\0".to_vec();
    exif.extend_from_slice(b"II*\0");
    exif.extend_from_slice(&8u32.to_le_bytes());
    exif.extend_from_slice(&1u16.to_le_bytes());
    exif.extend_from_slice(&0x0112u16.to_le_bytes());
    exif.extend_from_slice(&3u16.to_le_bytes());
    exif.extend_from_slice(&1u32.to_le_bytes());
    exif.extend_from_slice(&orientation.to_le_bytes());
    exif.extend_from_slice(&0u32.to_le_bytes());
    let mut out = vec![0xFF, 0xD8];
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&exif);
    out.extend_from_slice(&jpeg[2..]);
    out
}

pub fn truncated(bytes: &[u8]) -> Vec<u8> {
    bytes[..bytes.len() * 6 / 10].to_vec()
}

pub fn heif_header(brand: &[u8; 4], width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0x18u32.to_be_bytes());
    out.extend_from_slice(b"ftyp");
    out.extend_from_slice(brand);
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(brand);
    out.extend_from_slice(b"mif1");
    let ispe = {
        let mut ispe = 20u32.to_be_bytes().to_vec();
        ispe.extend_from_slice(b"ispe");
        ispe.extend_from_slice(&0u32.to_be_bytes());
        ispe.extend_from_slice(&width.to_be_bytes());
        ispe.extend_from_slice(&height.to_be_bytes());
        ispe
    };
    let ipco = {
        let mut ipco = (8 + ispe.len() as u32).to_be_bytes().to_vec();
        ipco.extend_from_slice(b"ipco");
        ipco.extend_from_slice(&ispe);
        ipco
    };
    let iprp = {
        let mut iprp = (8 + ipco.len() as u32).to_be_bytes().to_vec();
        iprp.extend_from_slice(b"iprp");
        iprp.extend_from_slice(&ipco);
        iprp
    };
    out.extend_from_slice(&(12 + iprp.len() as u32).to_be_bytes());
    out.extend_from_slice(b"meta");
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&iprp);
    out
}

pub fn psd_header(width: u32, height: u32) -> Vec<u8> {
    let mut out = b"8BPS".to_vec();
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&[0; 6]);
    out.extend_from_slice(&3u16.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&8u16.to_be_bytes());
    out.extend_from_slice(&3u16.to_be_bytes());
    out.extend_from_slice(&[0; 64]);
    out
}

pub fn tiff_tiled(width: u32, height: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let tile = 512u32;
    let cols = width.div_ceil(tile);
    let rows = height.div_ceil(tile);
    let mut tiles: Vec<Vec<u8>> = Vec::new();
    for ty in 0..rows {
        for tx in 0..cols {
            let mut data = Vec::with_capacity((tile * tile * 3) as usize);
            for y in 0..tile {
                for x in 0..tile {
                    data.extend_from_slice(&f(
                        (tx * tile + x).min(width - 1),
                        (ty * tile + y).min(height - 1),
                    ));
                }
            }
            tiles.push(data);
        }
    }
    type Entry = (u16, u16, u32, u32);
    let entries_base: [Entry; 7] = [
        (256, 4, 1, width),
        (257, 4, 1, height),
        (258, 3, 3, 0),
        (259, 3, 1, 1),
        (262, 3, 1, 2),
        (277, 3, 1, 3),
        (284, 3, 1, 1),
    ];
    let mut entries: Vec<Entry> = entries_base.to_vec();
    entries.push((322, 3, 1, tile));
    entries.push((323, 3, 1, tile));
    entries.push((324, 4, tiles.len() as u32, 0));
    entries.push((325, 4, tiles.len() as u32, 0));
    entries.sort_by_key(|e| e.0);
    let ifd_offset = 8usize;
    let after_ifd = ifd_offset + 2 + 12 * entries.len() + 4;
    let bits_offset = after_ifd;
    let offsets_offset = bits_offset + 6;
    let counts_offset = offsets_offset + 4 * tiles.len();
    let data_offset = counts_offset + 4 * tiles.len();
    let mut offsets = Vec::new();
    let mut at = data_offset;
    for data in &tiles {
        offsets.push(at as u32);
        at += data.len();
    }
    for (tag, _, _, value) in &mut entries {
        *value = match tag {
            258 => bits_offset as u32,
            324 => offsets_offset as u32,
            325 => counts_offset as u32,
            _ => *value,
        };
    }
    let mut out = b"II*\0".to_vec();
    out.extend_from_slice(&(ifd_offset as u32).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (tag, ty, count, value) in &entries {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&[8, 0, 8, 0, 8, 0]);
    for offset in &offsets {
        out.extend_from_slice(&offset.to_le_bytes());
    }
    for data in &tiles {
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    }
    for data in &tiles {
        out.extend_from_slice(data);
    }
    out
}

pub fn pss_kib(pid: i32) -> u64 {
    let rollup =
        std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).expect("smaps_rollup");
    rollup
        .lines()
        .find_map(|line| line.strip_prefix("Pss:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kib| kib.parse().ok())
        .expect("Pss line")
}

pub fn host_pss_kib() -> u64 {
    pss_kib(std::process::id() as i32)
}

pub fn threads_of(pid: i32) -> u32 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).expect("status");
    status
        .lines()
        .find_map(|line| line.strip_prefix("Threads:"))
        .and_then(|rest| rest.trim().parse().ok())
        .expect("Threads line")
}

pub struct ProcCounters {
    pub utime: u64,
    pub stime: u64,
    pub voluntary: u64,
}

pub fn counters(pid: i32) -> ProcCounters {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("stat");
    let fields: Vec<&str> = stat
        .rsplit(')')
        .next()
        .expect("after comm")
        .split_whitespace()
        .collect();
    let utime = fields[11].parse().expect("utime");
    let stime = fields[12].parse().expect("stime");
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).expect("status");
    let voluntary = status
        .lines()
        .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
        .and_then(|rest| rest.trim().parse().ok())
        .expect("voluntary");
    ProcCounters {
        utime,
        stime,
        voluntary,
    }
}
