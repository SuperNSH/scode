//! Audit v3 (H11, H3 img side) against the real binary.

mod common;

use std::time::{Duration, Instant};

use common::*;
use scode_proto::ErrorCode;
use scode_service::ipc::Reply;
use scode_service::supervisor::{ServiceState, Supervisor};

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
