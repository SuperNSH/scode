//! `scode-img` through the real `ProcessSupervisor`: spawned with the fixture on fd 0 and
//! `--sandbox` on, every reply checked against the pixel contract (brief §Tests 1).

mod common;

use std::io::Read;
use std::time::{Duration, Instant};

use common::*;
use image::Rgb;
use scode_proto::ErrorCode;
use scode_service::ipc::Delivered;
use scode_service::ipc::{PixelSource, Reply};
use scode_service::supervisor::Supervisor;
use serde_json::json;

fn assert_contract(delivered: &Delivered) {
    match &delivered.reply {
        Reply::Ok(frame) => match frame.pixels {
            Some(PixelSource::Inline(_)) => {
                check_pixel_contract(delivered);
            }
            Some(PixelSource::Shm(_)) => assert!(delivered.pixels.is_empty()),
            None => assert!(delivered.pixels.is_empty()),
        },
        Reply::Err(_) => assert!(delivered.pixels.is_empty()),
    }
}

#[test]
fn a_png_bomb_answers_from_the_header_and_never_hangs() {
    let dir = scratch("bomb");
    let supervisor = Supervisor::new(config(&dir));
    let handle = open_service(
        &supervisor,
        &dir,
        "bomb-100mp.png",
        &png_bomb(10_000, 10_000),
    );

    let started = Instant::now();
    let delivered = request(&supervisor, &handle, "open", json!({}));
    let open_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert_contract(&delivered);
    let result = &ok(&delivered).result;
    assert_eq!(result["width"], 10_000);
    assert_eq!(result["height"], 10_000);
    assert_eq!(result["format"], "Png");
    assert_eq!(result["bytes"], png_bomb(10_000, 10_000).len() as u64);
    assert_eq!(result["decodedBytes"], 400_000_000);
    assert_eq!(result["tileMode"], true);
    assert_eq!(result["supported"], true);
    assert!(open_ms < 50.0, "open took {open_ms:.1} ms");

    let started = Instant::now();
    let tile = request(
        &supervisor,
        &handle,
        "tile",
        json!({"x": 0, "y": 0, "scale": 1}),
    );
    assert_contract(&tile);
    assert_eq!(
        err(&tile).code,
        ErrorCode::Parse,
        "truncated IDAT: {:?}",
        err(&tile)
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "tile took {:?}",
        started.elapsed()
    );

    let started = Instant::now();
    let decoded = request(&supervisor, &handle, "decode", json!({"maxEdge": 2048}));
    assert_contract(&decoded);
    assert_eq!(err(&decoded).code, ErrorCode::Parse, "{:?}", err(&decoded));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "decode took {:?}",
        started.elapsed()
    );
    supervisor.close(&handle).unwrap();
    assert!(handle.reaped());
}

#[test]
fn a2_over_cap_bomb_is_refused_from_the_header() {
    let dir = scratch("cap");
    let supervisor = Supervisor::new(config(&dir));
    let handle = open_service(
        &supervisor,
        &dir,
        "bomb-136mp.png",
        &png_bomb(13_000, 10_500),
    );
    let delivered = request(&supervisor, &handle, "open", json!({}));
    assert_contract(&delivered);
    assert_eq!(ok(&delivered).result["decodedBytes"], 546_000_000);

    let tile = request(
        &supervisor,
        &handle,
        "tile",
        json!({"x": 0, "y": 0, "scale": 1}),
    );
    assert_contract(&tile);
    let error = err(&tile);
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert!(
        error.message.contains("exceeds 512 MiB decode cap"),
        "{error:?}"
    );

    let decoded = request(&supervisor, &handle, "decode", json!({"maxEdge": 2048}));
    assert_contract(&decoded);
    assert_eq!(
        err(&decoded).code,
        ErrorCode::Parse,
        "streaming path on truncated data: {:?}",
        err(&decoded)
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn b_truncated_fixtures_answer_structured_errors_and_exit() {
    let dir = scratch("trunc");
    let supervisor = Supervisor::new(config(&dir));
    let cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "trunc.jpg",
            truncated(&encode_jpeg(1200, 800, pattern_for(1200, 800))),
        ),
        ("trunc.webp", truncated(&encode_webp(1200, 800))),
        ("trunc.gif", truncated(&encode_gif(600, 400))),
        ("trunc.tif", truncated(&tiff_strips(1200, 800))),
    ];
    for (name, bytes) in &cases {
        let handle = open_service(&supervisor, &dir, name, bytes);
        let opened = request(&supervisor, &handle, "open", json!({}));
        assert_contract(&opened);
        match &opened.reply {
            Reply::Ok(_) => {}
            Reply::Err(frame) => assert_eq!(frame.error.code, ErrorCode::Parse, "{name}"),
        }
        let decoded = request(&supervisor, &handle, "decode", json!({"maxEdge": 512}));
        assert_contract(&decoded);
        let code = err(&decoded).code;
        assert!(
            matches!(code, ErrorCode::Parse | ErrorCode::Unsupported),
            "{name}: {:?}",
            err(&decoded)
        );
        let tile = request(&supervisor, &handle, "tile", json!({"x": 0, "y": 0}));
        assert_contract(&tile);
        assert!(
            matches!(err(&tile).code, ErrorCode::Parse | ErrorCode::Unsupported),
            "{name}"
        );
        supervisor.close(&handle).unwrap();
        assert!(handle.reaped(), "{name} reaped");
        assert!(!proc_exists(handle.pid()), "{name} process gone");
    }
}

#[test]
fn c_exif_orientation_6_is_reported_and_applied() {
    let dir = scratch("exif");
    let supervisor = Supervisor::new(config(&dir));
    let jpeg = encode_jpeg(40, 20, |x, _| Rgb([(x * 255 / 40) as u8, 0, 0]));
    let handle = open_service(
        &supervisor,
        &dir,
        "rotated.jpg",
        &with_jpeg_exif_orientation(&jpeg, 6),
    );
    let opened = request(&supervisor, &handle, "open", json!({}));
    let result = &ok(&opened).result;
    assert_eq!(result["orientation"], 6);
    assert_eq!(result["width"], 20);
    assert_eq!(result["height"], 40);

    let decoded = request(&supervisor, &handle, "decode", json!({"maxEdge": 2048}));
    assert_eq!(check_pixel_contract(&decoded), (20, 40));
    let top = pixel(&decoded, 10, 1, 20);
    let bottom = pixel(&decoded, 10, 38, 20);
    assert!(near(top, [13, 0, 0, 255], 20), "{top:?}");
    assert!(near(bottom, [242, 0, 0, 255], 20), "{bottom:?}");
    let status = request(&supervisor, &handle, "status", json!({}));
    assert_eq!(ok(&status).result["decoded"], true);
    supervisor.close(&handle).unwrap();
}

#[test]
fn d_straight_alpha_is_preserved() {
    let dir = scratch("alpha");
    let supervisor = Supervisor::new(config(&dir));
    let handle = open_service(
        &supervisor,
        &dir,
        "alpha.png",
        &png_rgba(64, 48, [10, 200, 30, 128]),
    );
    request(&supervisor, &handle, "open", json!({}));
    let decoded = request(&supervisor, &handle, "decode", json!({"maxEdge": 2048}));
    assert_eq!(check_pixel_contract(&decoded), (64, 48));
    assert_eq!(pixel(&decoded, 3, 4, 64).0, [10, 200, 30, 128]);
    let tile = request(
        &supervisor,
        &handle,
        "tile",
        json!({"x": 0, "y": 0, "w": 16, "h": 16}),
    );
    assert_eq!(check_pixel_contract(&tile), (16, 16));
    assert_eq!(pixel(&tile, 7, 7, 16).0[3], 128);
    supervisor.close(&handle).unwrap();
}

#[test]
fn e_tiles_of_a_24mp_jpeg_have_the_expected_content() {
    let dir = scratch("tiles");
    let supervisor = Supervisor::new(config(&dir));
    let handle = open_service(&supervisor, &dir, "24mp.jpg", &jpeg_24mp());
    let opened = request(&supervisor, &handle, "open", json!({}));
    let result = &ok(&opened).result;
    assert_eq!(result["width"], 6000);
    assert_eq!(result["height"], 4000);
    assert_eq!(result["format"], "Jpeg");
    assert_eq!(result["tileMode"], true);

    let plan = request(&supervisor, &handle, "tiles", json!({"scale": 1}));
    let plan = &ok(&plan).result;
    assert_eq!(plan["tiles"].as_array().unwrap().len(), 96);
    assert_eq!(
        plan["tiles"][95],
        json!({"x": 5632, "y": 3584, "w": 368, "h": 416})
    );
    let viewport = request(
        &supervisor,
        &handle,
        "tiles",
        json!({"scale": 1, "viewport": {"x": 5999, "y": 3999, "w": 10, "h": 10}}),
    );
    let viewport = &ok(&viewport).result;
    assert_eq!(
        viewport["tiles"],
        json!([{"x": 5632, "y": 3584, "w": 368, "h": 416}])
    );

    let mut tiles = Vec::new();
    for (x, y, expected) in [
        (0u32, 0u32, [220, 30, 30, 255]),
        (5488, 0, [30, 200, 30, 255]),
        (0, 3488, [30, 30, 220, 255]),
        (5488, 3488, [220, 200, 30, 255]),
        (2744, 1744, [245, 245, 245, 255]),
    ] {
        let tile = request(
            &supervisor,
            &handle,
            "tile",
            json!({"x": x, "y": y, "scale": 1}),
        );
        assert_eq!(check_pixel_contract(&tile), (512, 512), "{x},{y}");
        let centre = pixel(&tile, 256, 256, 512);
        assert!(
            near(centre, expected, 25),
            "{x},{y}: {centre:?} vs {expected:?}"
        );
        let corner = pixel(&tile, 8, 8, 512);
        assert!(near(corner, expected, 25), "{x},{y} corner: {corner:?}");
        tiles.push(tile.pixels.clone());
    }
    assert_ne!(tiles[0], tiles[4]);
    assert_ne!(tiles[0], tiles[1]);

    let edge = request(
        &supervisor,
        &handle,
        "tile",
        json!({"x": 5632, "y": 3584, "scale": 1}),
    );
    assert_eq!(check_pixel_contract(&edge), (368, 416));

    let half = request(
        &supervisor,
        &handle,
        "tile",
        json!({"x": 1244, "y": 744, "scale": 0.5}),
    );
    assert_eq!(check_pixel_contract(&half), (512, 512));
    assert!(near(pixel(&half, 256, 256, 512), [245, 245, 245, 255], 25));
    assert_eq!(
        ok(&half).result["scaledWidth"],
        3000,
        "{:?}",
        ok(&half).result
    );
    assert_eq!(ok(&half).result["scaledHeight"], 2000);

    let outside = request(
        &supervisor,
        &handle,
        "tile",
        json!({"x": 6000, "y": 0, "scale": 1}),
    );
    assert_eq!(err(&outside).code, ErrorCode::Parse);
    let outside = request(
        &supervisor,
        &handle,
        "tile",
        json!({"x": 0, "y": 4000, "scale": 0.5}),
    );
    assert_eq!(err(&outside).code, ErrorCode::Parse);
    let bad_scale = request(&supervisor, &handle, "tile", json!({"scale": 0.3}));
    assert_eq!(err(&bad_scale).code, ErrorCode::Parse);
    supervisor.close(&handle).unwrap();
}

fn rgba(bytes: &[u8], x: u32, y: u32, w: u32) -> image::Rgba<u8> {
    let at = ((y * w + x) * 4) as usize;
    image::Rgba([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

#[test]
fn f_shm_bytes_equal_the_inline_bytes() {
    let dir = scratch("shm");
    let supervisor = Supervisor::new(config(&dir));
    let handle = open_service(&supervisor, &dir, "24mp.jpg", &jpeg_24mp());
    request(&supervisor, &handle, "open", json!({}));
    let inline = request(
        &supervisor,
        &handle,
        "decode",
        json!({"maxEdge": 2048, "shm": false}),
    );
    assert_eq!(check_pixel_contract(&inline), (2048, 1365));
    let shm = request(
        &supervisor,
        &handle,
        "decode",
        json!({"maxEdge": 2048, "shm": true}),
    );
    assert_contract(&shm);
    let Reply::Ok(frame) = &shm.reply else {
        panic!()
    };
    let PixelSource::Shm(slot) = frame.pixels.unwrap() else {
        panic!("{:?}", frame.pixels)
    };
    assert_eq!(slot.len, inline.pixels.len() as u64);
    assert!(shm.pixels.is_empty());
    assert_eq!(shm.fds.len(), 1);
    let mut bytes = Vec::new();
    std::fs::File::from(shm.fds[0].try_clone().unwrap())
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, inline.pixels);
    assert_eq!(frame.result["width"], 2048);
    assert_eq!(frame.result["scale"], 1.0);

    let shm_tile = request(
        &supervisor,
        &handle,
        "tile",
        json!({"x": 0, "y": 0, "shm": true}),
    );
    let Reply::Ok(frame) = &shm_tile.reply else {
        panic!()
    };
    assert!(matches!(frame.pixels, Some(PixelSource::Shm(_))));
    let mut bytes = Vec::new();
    std::fs::File::from(shm_tile.fds[0].try_clone().unwrap())
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes.len(), 512 * 512 * 4);
    assert!(near(rgba(&bytes, 256, 256, 512), [220, 30, 30, 255], 25));
    supervisor.close(&handle).unwrap();
}

#[test]
fn g_exotic_headers_report_dimensions_but_are_not_decoded() {
    let dir = scratch("exotic");
    let supervisor = Supervisor::new(config(&dir));
    let cases: Vec<(&str, Vec<u8>, &str, u64, u64)> = vec![
        (
            "a.heic",
            heif_header(b"heic", 4032, 3024),
            "Heic",
            4032,
            3024,
        ),
        ("a.avif", heif_header(b"avif", 800, 600), "Avif", 800, 600),
        ("a.psd", psd_header(3000, 2000), "Psd", 3000, 2000),
    ];
    for (name, bytes, format, width, height) in &cases {
        let handle = open_service(&supervisor, &dir, name, bytes);
        let opened = request(&supervisor, &handle, "open", json!({}));
        assert_contract(&opened);
        let result = &ok(&opened).result;
        assert_eq!(result["format"], *format, "{name}");
        assert_eq!(result["width"], *width, "{name}");
        assert_eq!(result["height"], *height, "{name}");
        assert_eq!(result["supported"], false, "{name}");
        assert!(result["reason"].is_string(), "{name}");
        let decoded = request(&supervisor, &handle, "decode", json!({}));
        assert_contract(&decoded);
        assert_eq!(err(&decoded).code, ErrorCode::Unsupported, "{name}");
        let tile = request(&supervisor, &handle, "tile", json!({"x": 0, "y": 0}));
        assert_eq!(err(&tile).code, ErrorCode::Unsupported, "{name}");
        supervisor.close(&handle).unwrap();
    }
}

#[test]
fn h_non_image_is_a_parse_error() {
    let dir = scratch("text");
    let supervisor = Supervisor::new(config(&dir));
    let handle = open_service(
        &supervisor,
        &dir,
        "notes.txt",
        b"hello world, not an image\n",
    );
    let opened = request(&supervisor, &handle, "open", json!({}));
    let error = err(&opened);
    assert_eq!(error.code, ErrorCode::Parse);
    assert!(error.message.starts_with("not an image"), "{error:?}");
    let decoded = request(&supervisor, &handle, "decode", json!({}));
    assert_eq!(err(&decoded).code, ErrorCode::Parse);
    supervisor.close(&handle).unwrap();
}

#[test]
fn i_other_formats_decode_first_frame_and_tiff_tiles() {
    let dir = scratch("formats");
    let supervisor = Supervisor::new(config(&dir));
    for (name, bytes, format, (w, h)) in [
        (
            "p.webp",
            encode_webp(1400, 1000),
            "WebP",
            (1400_u32, 1000_u32),
        ),
        ("p.gif", encode_gif(1400, 1000), "Gif", (1400, 1000)),
        (
            "p.tiled.tif",
            tiff_tiled(1400, 1000, |x, y| pattern(x, y, 1400, 1000).0),
            "Tiff",
            (1400, 1000),
        ),
    ] {
        let handle = open_service(&supervisor, &dir, name, &bytes);
        let opened = request(&supervisor, &handle, "open", json!({}));
        assert_contract(&opened);
        let result = &ok(&opened).result;
        assert_eq!(result["format"], format, "{name}");
        assert_eq!(result["supported"], true, "{name}");
        let decoded = request(&supervisor, &handle, "decode", json!({"maxEdge": 2048}));
        assert!(
            matches!(decoded.reply, Reply::Ok(_)),
            "{name}: {:?}",
            decoded.reply
        );
        assert_eq!(check_pixel_contract(&decoded), (w, h), "{name}");
        let probe = pixel(&decoded, 5, 5, w);
        assert!(near(probe, [220, 30, 30, 255], 30), "{name}: {probe:?}");
        let tile = request(
            &supervisor,
            &handle,
            "tile",
            json!({"x": 700, "y": 450, "w": 24, "h": 24}),
        );
        assert_eq!(check_pixel_contract(&tile), (24, 24), "{name}");
        assert_eq!(ok(&tile).result["x"], 700, "{name}");
        assert!(
            near(pixel(&tile, 12, 12, 24), [245, 245, 245, 255], 30),
            "{name}: {:?}",
            pixel(&tile, 12, 12, 24)
        );
        let closed = request(&supervisor, &handle, "close", json!({}));
        assert_eq!(ok(&closed).result["closed"], true);
        let status = request(&supervisor, &handle, "status", json!({}));
        assert_eq!(ok(&status).result["decoded"], false);
        assert!(
            ok(&status).result["memtag"]
                .as_str()
                .unwrap()
                .contains("allocated now")
        );
        let again = request(&supervisor, &handle, "open", json!({}));
        assert_eq!(ok(&again).result["supported"], true, "{name}");
        supervisor.close(&handle).unwrap();
    }
}

#[test]
fn j2_strips_tiff_with_the_ifd_at_the_end_reports_unknown_dimensions() {
    let dir = scratch("tiff-ifd");
    let supervisor = Supervisor::new(config(&dir));
    let bytes = tiff_strips(1400, 1000);
    let handle = open_service(&supervisor, &dir, "strips.tif", &bytes);
    let opened = request(&supervisor, &handle, "open", json!({}));
    let result = &ok(&opened).result;
    assert_eq!(result["format"], "Tiff");
    assert_eq!(result["bytes"], bytes.len() as u64);
    if result["width"].is_null() {
        assert_eq!(result["supported"], false);
        assert_eq!(result["reason"], "dimensions not within the first 64 KiB");
        let decoded = request(&supervisor, &handle, "decode", json!({}));
        assert_eq!(err(&decoded).code, ErrorCode::Parse);
    } else {
        assert_eq!(result["supported"], true);
    }
    supervisor.close(&handle).unwrap();
}

#[test]
fn j_unknown_ops_and_params_are_refused_as_parse_or_unsupported() {
    let dir = scratch("ops");
    let supervisor = Supervisor::new(config(&dir));
    let handle = open_service(
        &supervisor,
        &dir,
        "small.png",
        &png_rgba(8, 8, [1, 2, 3, 255]),
    );
    let unknown = request(&supervisor, &handle, "export", json!({}));
    assert_eq!(err(&unknown).code, ErrorCode::Unsupported);
    let early = request(&supervisor, &handle, "tile", json!({"x": 0, "y": 0}));
    assert_eq!(err(&early).code, ErrorCode::Parse);
    request(&supervisor, &handle, "open", json!({}));
    let edge = request(&supervisor, &handle, "decode", json!({"maxEdge": 8192}));
    assert_eq!(err(&edge).code, ErrorCode::Parse);
    let edge = request(&supervisor, &handle, "decode", json!({"maxEdge": 1}));
    assert_eq!(check_pixel_contract(&edge), (1, 1));
    let oversized = request(
        &supervisor,
        &handle,
        "tile",
        json!({"x": 0, "y": 0, "w": 513}),
    );
    assert_eq!(err(&oversized).code, ErrorCode::Parse);
    let status = request(&supervisor, &handle, "status", json!({}));
    let result = &ok(&status).result;
    assert_eq!(result["threads"], 1);
    assert_eq!(
        result["threadsMeasured"], false,
        "sandboxed: /proc is denied"
    );
    assert_eq!(result["decoded"], true);
    assert_eq!(result["decodedBytes"], 256);
    supervisor.close(&handle).unwrap();
}

fn proc_exists(pid: i32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}
