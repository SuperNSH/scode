#[global_allocator]
static ALLOC: memtag::Counting = memtag::Counting;

#[path = "../tests/common/mod.rs"]
mod common;

use std::fs::File;
use std::hint::black_box;
use std::sync::OnceLock;

use common::{jpeg_24mp, pattern_for, png_bomb, tiff_tiled};
use scode_img::memory::DECODE_CAP;
use scode_img::{decode, header};

fn bomb() -> &'static [u8] {
    static BOMB: OnceLock<Vec<u8>> = OnceLock::new();
    BOMB.get_or_init(|| png_bomb(10_000, 10_000))
}

fn jpeg_file() -> &'static (tempfile::TempDir, File, header::Info) {
    static JPEG: OnceLock<(tempfile::TempDir, File, header::Info)> = OnceLock::new();
    JPEG.get_or_init(|| {
        let bytes = jpeg_24mp();
        let dir = tempfile::Builder::new()
            .prefix("scode-img-bench-")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let path = dir.path().join("24mp.jpg");
        std::fs::write(&path, &bytes).unwrap();
        let file = File::open(&path).unwrap();
        let info = header::inspect(&header::read_head(&file).unwrap(), bytes.len() as u64).unwrap();
        (dir, file, info)
    })
}

fn tiff_file() -> &'static (tempfile::TempDir, File, header::Info) {
    static TIFF: OnceLock<(tempfile::TempDir, File, header::Info)> = OnceLock::new();
    TIFF.get_or_init(|| {
        let bytes = tiff_tiled(4096, 3072, |x, y| pattern_for(4096, 3072)(x, y).0);
        let dir = tempfile::Builder::new()
            .prefix("scode-img-bench-tiff-")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let path = dir.path().join("tiled.tif");
        std::fs::write(&path, &bytes).unwrap();
        let file = File::open(&path).unwrap();
        let info = header::inspect(&header::read_head(&file).unwrap(), bytes.len() as u64).unwrap();
        (dir, file, info)
    })
}

fn decoded_24mp() -> &'static decode::Decoded {
    static DECODED: OnceLock<decode::Decoded> = OnceLock::new();
    DECODED.get_or_init(|| decode::full(&jpeg_file().1, &jpeg_file().2, DECODE_CAP).unwrap())
}

fn open_header_100mp() {
    black_box(header::inspect(bomb(), bomb().len() as u64).unwrap());
}

fn decode_fit_2048_24mp_jpeg() {
    let decoded = decode::full(&jpeg_file().1, &jpeg_file().2, DECODE_CAP).unwrap();
    black_box(decode::fit_to_edge(&decoded.rgba, 2048));
}

fn tile_512_24mp_scale1() {
    black_box(decode::crop_tile(decoded_24mp(), 2744, 1744, 512, 512, 1).unwrap());
}

fn decode_fit_2048_tiff_tiled() {
    let decoded = decode::full(&tiff_file().1, &tiff_file().2, DECODE_CAP).unwrap();
    black_box(decode::fit_to_edge(&decoded.rgba, 2048));
}

#[divan::bench(name = "open_header_100mp")]
fn bench_open_header_100mp() {
    open_header_100mp();
}

#[divan::bench(name = "decode_fit_2048_24mp_jpeg")]
fn bench_decode_fit_2048_24mp_jpeg() {
    decode_fit_2048_24mp_jpeg();
}

#[divan::bench(name = "tile_512_24mp_scale1")]
fn bench_tile_512_24mp_scale1() {
    tile_512_24mp_scale1();
}

#[divan::bench(name = "decode_fit_2048_tiff_tiled")]
fn bench_decode_fit_2048_tiff_tiled() {
    decode_fit_2048_tiff_tiled();
}

fn p95_pass() {
    let ops: [(&str, fn()); 4] = [
        ("open_header_100mp", open_header_100mp),
        ("decode_fit_2048_24mp_jpeg", decode_fit_2048_24mp_jpeg),
        ("tile_512_24mp_scale1", tile_512_24mp_scale1),
        ("decode_fit_2048_tiff_tiled", decode_fit_2048_tiff_tiled),
    ];
    let samples = 30u32;
    for (name, op) in ops {
        for _ in 0..3 {
            op();
        }
        let mut times: Vec<u64> = (0..samples)
            .map(|_| {
                let started = std::time::Instant::now();
                op();
                started.elapsed().as_nanos() as u64
            })
            .collect();
        times.sort_unstable();
        let at = |q: f64| times[(q * f64::from(samples - 1)).round() as usize];
        println!(
            "{name:<32} p50 {:>10.3} ms  p95 {:>10.3} ms  (n={samples})",
            at(0.5) as f64 / 1e6,
            at(0.95) as f64 / 1e6
        );
    }
}

fn main() {
    if std::env::var_os("SCODE_IMG_P95").is_some() {
        p95_pass();
    } else {
        divan::main();
    }
}
