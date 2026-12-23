//! The render contract: whole page and tiles, straight opaque RGBA8 of exactly `w*h*4` bytes,
//! and `shm: true` handing over a sealed memfd with the same bytes.

mod common;

use common::*;
use scode_pdf::tiles::{self, PageSize, TILE};
use scode_service::ipc::{Op, PixelSource, Reply};
use std::io::Read;

fn open(
    scratch: &Scratch,
    supervisor: &scode_service::supervisor::Supervisor,
    pages: usize,
) -> scode_service::supervisor::ServiceHandle {
    let path = scratch.write("doc.pdf", &make_pdf(pages, 20));
    let handle = spawn_file(supervisor, &path, true).expect("spawn");
    let opened = request(supervisor, &handle, Op::Open, serde_json::json!({})).expect("open");
    assert_eq!(ok(&opened)["pageCount"], pages as u64);
    handle
}

fn assert_opaque_and_contract(delivered: &scode_service::ipc::Delivered) -> (u32, u32) {
    let header = delivered.pixel_header().expect("inline pixels");
    let frame = match &delivered.reply {
        Reply::Ok(frame) => frame,
        other => panic!("{other:?}"),
    };
    assert_eq!(frame.result["w"].as_u64(), Some(u64::from(header.w)));
    assert_eq!(frame.result["h"].as_u64(), Some(u64::from(header.h)));
    assert_eq!(delivered.pixels.len(), (header.w * header.h * 4) as usize);
    assert!(
        scode_pdf::render::fully_opaque(&delivered.pixels),
        "every alpha byte must be 255"
    );
    (header.w, header.h)
}

#[test]
fn a_whole_letter_page_at_1x_is_612x792_opaque_rgba() {
    let scratch = Scratch::new("render-whole");
    let supervisor = scratch.supervisor();
    let handle = open(&scratch, &supervisor, 2);
    let rendered = request(
        &supervisor,
        &handle,
        Op::Render,
        serde_json::json!({ "page": 0, "scale": 1.0 }),
    )
    .expect("render");
    assert_eq!(assert_opaque_and_contract(&rendered), (612, 792));
    let result = ok(&rendered);
    assert_eq!(result["page"], 0);
    assert!(result["tile"].is_null());
    assert_eq!(result["truncated"], false);
    assert_eq!(result["provisional"], false);
    assert!(result["ms"].as_f64().unwrap() >= 0.0);
    let ink: usize = rendered
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| **px != [255, 255, 255, 255])
        .count();
    assert!(ink > 200, "the page's text was drawn: {ink} ink pixels");
    assert!(tiles::whole_page_fits(PageSize { w: 612.0, h: 792.0 }, 1.0));
    assert!(!tiles::whole_page_fits(
        PageSize { w: 612.0, h: 792.0 },
        3.0
    ));
    supervisor.close(&handle).expect("close");
}

#[test]
fn tiles_at_3x_follow_the_plan_and_tile_pixels_match_the_whole_page() {
    let scratch = Scratch::new("render-tiles");
    let supervisor = scratch.supervisor();
    let handle = open(&scratch, &supervisor, 1);
    let letter = PageSize { w: 612.0, h: 792.0 };
    let viewport = scode_service::ipc::PixelHeader { w: 1024, h: 768 };
    let plan = tiles::plan_tiles(
        letter,
        3.0,
        reader_core::geom::PixelRect::new(0, 0, viewport.w, viewport.h),
    );
    assert_eq!(plan.len(), 4);
    let whole = request(
        &supervisor,
        &handle,
        Op::Render,
        serde_json::json!({ "page": 0, "scale": 3.0 }),
    )
    .expect("whole");
    assert_eq!(assert_opaque_and_contract(&whole), (1836, 2376));
    for tile in &plan {
        assert!(tile.w <= TILE && tile.h <= TILE);
        let rendered = request(
            &supervisor,
            &handle,
            Op::Render,
            serde_json::json!({ "page": 0, "scale": 3.0, "tile": { "x": tile.x, "y": tile.y, "w": tile.w, "h": tile.h } }),
        )
        .expect("tile");
        assert_eq!(assert_opaque_and_contract(&rendered), (tile.w, tile.h));
        let result = ok(&rendered);
        assert_eq!(result["tile"]["x"], tile.x);
        assert_eq!(result["tile"]["w"], tile.w);
        let (w, h) = (tile.w as usize, tile.h as usize);
        let mut same = 0usize;
        for row in 0..h {
            let whole_row =
                &whole.pixels[((tile.y as usize + row) * 1836 + tile.x as usize) * 4..][..w * 4];
            let tile_row = &rendered.pixels[row * w * 4..][..w * 4];
            same += whole_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(tile_row.as_chunks::<4>().0)
                .filter(|(a, b)| a == b)
                .count();
        }
        let ratio = same as f64 / (w * h) as f64;
        assert!(
            ratio > 0.995,
            "tile ({},{}) matches the whole page on {ratio:.4} of pixels",
            tile.x,
            tile.y
        );
    }
    supervisor.close(&handle).expect("close");
}

#[test]
fn shm_true_returns_a_sealed_memfd_with_the_inline_bytes() {
    let scratch = Scratch::new("render-shm");
    let supervisor = scratch.supervisor();
    let handle = open(&scratch, &supervisor, 1);
    let inline = request(&supervisor, &handle, Op::Render, serde_json::json!({ "page": 0, "scale": 1.0, "tile": { "x": 0, "y": 0, "w": 300, "h": 200 } })).expect("inline");
    assert_eq!(assert_opaque_and_contract(&inline), (300, 200));
    let shm = request(&supervisor, &handle, Op::Render, serde_json::json!({ "page": 0, "scale": 1.0, "tile": { "x": 0, "y": 0, "w": 300, "h": 200 }, "shm": true })).expect("shm");
    let Reply::Ok(frame) = &shm.reply else {
        panic!("{:?}", shm.reply)
    };
    assert_eq!(frame.result["w"], 300);
    match frame.pixels {
        Some(PixelSource::Shm(slot)) => {
            assert_eq!(slot.len, 300 * 200 * 4);
            assert!(slot.slot >= 1);
        }
        other => panic!("{other:?}"),
    }
    assert!(
        shm.pixels.is_empty(),
        "the bytes travel in the memfd, not the payload"
    );
    assert_eq!(shm.fds.len(), 1);
    let mut bytes = Vec::new();
    std::fs::File::from(shm.fds[0].try_clone().expect("clone memfd"))
        .read_to_end(&mut bytes)
        .expect("read memfd");
    assert_eq!(bytes, inline.pixels);
    let _ = slot_of(&shm);
    let next = request(&supervisor, &handle, Op::Render, serde_json::json!({ "page": 0, "scale": 1.0, "tile": { "x": 0, "y": 0, "w": 300, "h": 200 }, "shm": true })).expect("shm 2");
    assert_eq!(
        slot_of(&next),
        slot_of(&shm) + 1,
        "slot numbers are monotonic"
    );
    supervisor.close(&handle).expect("close");
}

fn slot_of(delivered: &scode_service::ipc::Delivered) -> u64 {
    match &delivered.reply {
        Reply::Ok(f) => match f.pixels {
            Some(PixelSource::Shm(s)) => s.slot,
            _ => panic!("{delivered:?}"),
        },
        _ => panic!("{delivered:?}"),
    }
}
