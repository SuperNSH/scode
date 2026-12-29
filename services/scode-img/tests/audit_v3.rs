//! Audit v3 (H11, H3 img side) against the real binary.

mod common;

use std::time::{Duration, Instant};

use common::*;
use scode_proto::ErrorCode;
use scode_service::ipc::Reply;
use scode_service::supervisor::{ServiceHandle, ServiceState, Supervisor};

#[test]
fn h11_a_header_claiming_a_width_near_u32_max_answers_quickly() {
    let dir = scratch("h11");
    let supervisor = Supervisor::new(config(&dir));
    let handle = open_service(&supervisor, &dir, "bomb.png", &png_bomb(0xFFFF_FFF0, 1));
    let started = Instant::now();
    let opened = supervisor.request(
        &handle,
        op("open"),
        serde_json::json!({}),
        Duration::from_secs(5),
    );
    let error = match opened {
        Ok(delivered) => err(&delivered).clone(),
        Err(error) => panic!("open: {error}"),
    };
    eprintln!(
        "h11: open of a 4294967280×1 header in {:?}: {error:?}",
        started.elapsed()
    );
    assert_eq!(error.code, ErrorCode::Parse, "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(2));
    let tiles = supervisor.request(
        &handle,
        op("tiles"),
        serde_json::json!({"scale": 1}),
        Duration::from_secs(5),
    );
    let error = match tiles {
        Ok(delivered) => err(&delivered).clone(),
        Err(error) => panic!("tiles: {error}"),
    };
    assert!(started.elapsed() < Duration::from_secs(4), "{error:?}");
    assert_eq!(handle.state(), ServiceState::Active);
    assert!(supervisor.quarantined().is_empty(), "quarantined");
}

#[test]
fn h3_a_full_tile_plan_of_a_60000_pixel_image_arrives_whole() {
    let dir = scratch("h3");
    let supervisor = Supervisor::new(config(&dir));
    let handle = open_service(&supervisor, &dir, "big.png", &png_bomb(60_000, 60_000));
    let opened = request(&supervisor, &handle, "open", serde_json::json!({}));
    assert_eq!(ok(&opened).result["supported"], true);
    let tiles = request(
        &supervisor,
        &handle,
        "tiles",
        serde_json::json!({"scale": 1}),
    );
    let Reply::Ok(frame) = &tiles.reply else {
        panic!("tiles: {:?}", tiles.reply);
    };
    let count = frame.result["tiles"].as_array().unwrap().len();
    eprintln!(
        "h3: {} tiles, {} bytes, truncated {}",
        count,
        frame.result.to_string().len(),
        frame.result["truncated"]
    );
    assert_eq!(count, 118 * 118);
    assert_eq!(frame.result["truncated"], false);
    assert_eq!(handle.state(), ServiceState::Active);
}

fn sample16(x: u32, _: u32) -> [u16; 4] {
    [(x << 8) as u16, 0x7F00, 0x1200, 0x7000]
}

fn assert_16_bit_decode(handle: &ServiceHandle, supervisor: &Supervisor, (w, h): (u32, u32)) {
    let decoded = request(
        supervisor,
        handle,
        "decode",
        serde_json::json!({"maxEdge": 2048}),
    );
    assert_eq!(check_pixel_contract(&decoded), (w, h));
    assert_eq!(pixel(&decoded, 100, 7, w).0, [100, 127, 0x12, 0x70]);
    assert_eq!(pixel(&decoded, 0, h - 1, w).0, [0, 127, 0x12, 0x70]);
    let tile = request(
        supervisor,
        handle,
        "tile",
        serde_json::json!({"x": 16, "y": 8, "w": 16, "h": 16}),
    );
    assert_eq!(check_pixel_contract(&tile), (16, 16));
    assert_eq!(pixel(&tile, 0, 0, 16).0, [16, 127, 0x12, 0x70]);
    assert_eq!(pixel(&tile, 15, 15, 16).0, [31, 127, 0x12, 0x70]);
    let status = request(supervisor, handle, "status", serde_json::json!({}));
    assert_eq!(ok(&status).result["decoded"], true);
    assert_eq!(
        ok(&status).result["decodedBytes"],
        u64::from(w) * u64::from(h) * 4
    );
}

#[test]
fn m24_a_16_bit_png_counts_eight_bytes_per_pixel() {
    let dir = scratch("m24");
    let supervisor = Supervisor::new(config(&dir));
    let bytes = png_rgba16(120, 60, sample16);
    let handle = open_service(&supervisor, &dir, "16bit.png", &bytes);
    let opened = request(&supervisor, &handle, "open", serde_json::json!({}));
    let result = &ok(&opened).result;
    eprintln!("m24: open {result}");
    assert_eq!(result["format"], "Png");
    assert_eq!(result["supported"], true);
    assert_eq!(result["decodedBytes"], 57_600);
    assert_16_bit_decode(&handle, &supervisor, (120, 60));
    assert_eq!(handle.state(), ServiceState::Active);
    supervisor.close(&handle).unwrap();
}

#[test]
fn m24_b_a_16_bit_interlaced_png_counts_eight_bytes_and_decodes() {
    let dir = scratch("m24-interlaced");
    let supervisor = Supervisor::new(config(&dir));
    let bytes = png_interlaced(120, 60, png::BitDepth::Sixteen, sample16);
    let handle = open_service(&supervisor, &dir, "16bit-i.png", &bytes);
    let opened = request(&supervisor, &handle, "open", serde_json::json!({}));
    let result = &ok(&opened).result;
    eprintln!("m24 interlaced: open {result}");
    assert_eq!(result["decodedBytes"], 57_600);
    assert_16_bit_decode(&handle, &supervisor, (120, 60));
    supervisor.close(&handle).unwrap();
}

#[test]
fn m25_a_jpeg_with_trailing_data_after_eoi_decodes() {
    let dir = scratch("m25");
    let supervisor = Supervisor::new(config(&dir));
    let jpeg = encode_jpeg(40, 20, |x, _| image::Rgb([(x * 255 / 40) as u8, 0, 0]));
    let mut bytes = jpeg.clone();
    bytes.extend_from_slice(&[0u8; 300]);
    bytes.extend_from_slice(&encode_jpeg(4, 4, |_, _| image::Rgb([9, 9, 9])));
    bytes.extend_from_slice(&[0u8; 100]);
    let handle = open_service(&supervisor, &dir, "photo.jpg", &bytes);
    let opened = request(&supervisor, &handle, "open", serde_json::json!({}));
    assert_eq!(ok(&opened).result["bytes"], bytes.len() as u64);
    let decoded = request(
        &supervisor,
        &handle,
        "decode",
        serde_json::json!({"maxEdge": 2048}),
    );
    eprintln!("m25: decode {:?}", decoded.reply);
    assert_eq!(check_pixel_contract(&decoded), (40, 20));
    assert!(near(pixel(&decoded, 30, 10, 40), [191, 0, 0, 255], 20));
    let tile = request(
        &supervisor,
        &handle,
        "tile",
        serde_json::json!({"x": 0, "y": 0, "w": 8, "h": 8}),
    );
    assert_eq!(check_pixel_contract(&tile), (8, 8));
    assert!(near(pixel(&tile, 4, 4, 8), [26, 0, 0, 255], 20));
    supervisor.close(&handle).unwrap();
}

#[test]
fn low_interlaced_png_over_the_cap_is_refused_with_a_reason_not_an_empty_overview() {
    let dir = scratch("low-interlaced");
    let supervisor = Supervisor::new(config(&dir));
    let bytes = png_header_bomb(13_000, 13_000, 8, 6, 1);
    let handle = open_service(&supervisor, &dir, "interlaced.png", &bytes);
    let opened = request(&supervisor, &handle, "open", serde_json::json!({}));
    assert_eq!(ok(&opened).result["supported"], true);
    assert_eq!(ok(&opened).result["decodedBytes"], 676_000_000);
    let started = Instant::now();
    let decoded = request(
        &supervisor,
        &handle,
        "decode",
        serde_json::json!({"maxEdge": 2048}),
    );
    let error = err(&decoded).clone();
    eprintln!(
        "interlaced over the cap: {error:?} in {:?}",
        started.elapsed()
    );
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert!(error.message.contains("interlaced"), "{error:?}");
    let tile = request(
        &supervisor,
        &handle,
        "tile",
        serde_json::json!({"x": 0, "y": 0}),
    );
    assert_eq!(err(&tile).code, ErrorCode::Unsupported);
    assert_eq!(handle.state(), ServiceState::Active);
    supervisor.close(&handle).unwrap();
}

#[test]
fn low_an_xmp_block_before_the_exif_block_does_not_hide_the_orientation() {
    let dir = scratch("low-xmp");
    let supervisor = Supervisor::new(config(&dir));
    let jpeg = encode_jpeg(40, 20, |x, _| image::Rgb([(x * 255 / 40) as u8, 0, 0]));
    let bytes = with_xmp_before(&with_jpeg_exif_orientation(&jpeg, 6));
    let handle = open_service(&supervisor, &dir, "xmp.jpg", &bytes);
    let opened = request(&supervisor, &handle, "open", serde_json::json!({}));
    let result = &ok(&opened).result;
    eprintln!("xmp before exif: {result}");
    assert_eq!(result["format"], "Jpeg");
    assert_eq!(result["orientation"], 6);
    assert_eq!(result["width"], 20);
    assert_eq!(result["height"], 40);
    let decoded = request(
        &supervisor,
        &handle,
        "decode",
        serde_json::json!({"maxEdge": 2048}),
    );
    assert_eq!(check_pixel_contract(&decoded), (20, 40));
    supervisor.close(&handle).unwrap();
}

#[test]
fn low_big_endian_tiff_orientation_is_read() {
    let dir = scratch("low-tiff-be");
    let supervisor = Supervisor::new(config(&dir));
    let bytes = tiff_big_endian(6);
    let handle = open_service(&supervisor, &dir, "be.tif", &bytes);
    let opened = request(&supervisor, &handle, "open", serde_json::json!({}));
    let result = &ok(&opened).result;
    eprintln!("big-endian tiff: {result}");
    assert_eq!(result["format"], "Tiff");
    assert_eq!(result["orientation"], 6);
    assert_eq!(result["width"], 3);
    assert_eq!(result["height"], 7);
    supervisor.close(&handle).unwrap();
}

fn fringe_image() -> Vec<u8> {
    let image = image::RgbaImage::from_fn(64, 48, |x, _| {
        image::Rgba(if x < 32 {
            [200, 0, 0, 255]
        } else {
            [0, 0, 200, 0]
        })
    });
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .expect("png encode");
    bytes
}

#[test]
fn low_e_downscaling_is_alpha_premultiplied() {
    let dir = scratch("low-premult");
    let supervisor = Supervisor::new(config(&dir));
    let handle = open_service(&supervisor, &dir, "fringe.png", &fringe_image());
    request(&supervisor, &handle, "open", serde_json::json!({}));
    let decoded = request(
        &supervisor,
        &handle,
        "decode",
        serde_json::json!({"maxEdge": 16}),
    );
    assert_eq!(check_pixel_contract(&decoded), (16, 12));
    let (inner, edge, clear) = (
        pixel(&decoded, 7, 6, 16),
        pixel(&decoded, 8, 6, 16),
        pixel(&decoded, 15, 6, 16),
    );
    eprintln!("premult decode: {inner:?} {edge:?} {clear:?}");
    assert!(near(inner, [200, 0, 0, 223], 4), "{inner:?}");
    assert!(near(edge, [200, 0, 0, 32], 8), "{edge:?}");
    assert_eq!(clear.0, [0, 0, 0, 0]);
    let tile = request(
        &supervisor,
        &handle,
        "tile",
        serde_json::json!({"x": 0, "y": 0, "w": 32, "h": 24, "scale": 0.5}),
    );
    assert_eq!(check_pixel_contract(&tile), (32, 24));
    let edge = pixel(&tile, 15, 12, 32);
    eprintln!("premult tile: edge {edge:?}");
    assert!(near(edge, [200, 0, 0, 223], 4), "{edge:?}");
    supervisor.close(&handle).unwrap();
}

#[test]
fn low_f_a_truncated_deflate_stream_is_a_parse_error_not_empty_data() {
    let dir = scratch("low-deflate");
    let supervisor = Supervisor::new(config(&dir));
    let full = png_rgba(64, 48, [10, 200, 30, 128]);
    let bytes = png_cut_deflate(&full, 8);
    assert!(bytes.len() < full.len());
    let handle = open_service(&supervisor, &dir, "cut.png", &bytes);
    let opened = request(&supervisor, &handle, "open", serde_json::json!({}));
    eprintln!("cut deflate: open {:?}", opened.reply);
    let decoded = request(
        &supervisor,
        &handle,
        "decode",
        serde_json::json!({"maxEdge": 2048}),
    );
    eprintln!("cut deflate: decode {:?}", decoded.reply);
    assert_eq!(err(&decoded).code, ErrorCode::Parse);
    let tile = request(
        &supervisor,
        &handle,
        "tile",
        serde_json::json!({"x": 0, "y": 0, "w": 8, "h": 8}),
    );
    assert_eq!(err(&tile).code, ErrorCode::Parse);
    supervisor.close(&handle).unwrap();
}
