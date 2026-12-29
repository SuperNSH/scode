//! Hostile or wrong inputs: empty, truncated, non-PDF, a directory on fd 0, page out of range,
//! bad scales, a tile outside the page, and a 1 M-node page tree — each answers a structured
//! `E_*` or a bounded ok, never a hang, a crash or a faulted service.

mod common;

use std::time::Instant;

use common::*;
use scode_proto::ErrorCode;
use scode_service::ipc::{Op, PixelSource, Reply};
use scode_service::supervisor::ServiceState;

fn scratch_and_supervisor(tag: &str) -> (Scratch, scode_service::supervisor::Supervisor) {
    let scratch = Scratch::new(tag);
    let supervisor = scratch.supervisor();
    (scratch, supervisor)
}

fn assert_structured(delivered: &scode_service::ipc::Delivered, code: ErrorCode) {
    let error = error(delivered);
    assert_eq!(error.code, code, "{delivered:?}");
    assert!(!error.message.is_empty());
}

#[test]
fn empty_truncated_and_non_pdf_bytes_are_parse_errors() {
    let (scratch, supervisor) = scratch_and_supervisor("fault-bad");
    let cases: [(&str, &[u8]); 4] = [
        ("empty.pdf", b""),
        (
            "truncated.pdf",
            b"%PDF-1.4\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pa",
        ),
        (
            "nonpdf.bin",
            b"PK\x03\x04 not a pdf at all, just some zip-ish bytes to confuse a reader\n",
        ),
        (
            "garbage.pdf",
            b"\x00\x01\x02\x03\xff\xfe %PDF- nowhere near a valid header, no xref, no trailer",
        ),
    ];
    for (name, bytes) in cases {
        let path = scratch.write(name, bytes);
        let handle = spawn_file(&supervisor, &path, true).expect("spawn");
        let started = Instant::now();
        let opened =
            request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open replies");
        assert_structured(&opened, ErrorCode::Parse);
        assert!(started.elapsed().as_millis() < 2_000, "{name}");
        assert_eq!(handle.state(), ServiceState::Active, "{name}");
        let pid = handle.pid();
        supervisor.close(&handle).expect("close");
        assert!(!proc_exists(pid), "{name}");
    }
    assert!(supervisor.quarantined().is_empty());
}

#[test]
fn a_directory_on_fd0_fails_to_open_with_io_or_parse() {
    let (_scratch, supervisor) = scratch_and_supervisor("fault-dir");
    let dir = rustix::fs::open(
        ".",
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .expect("open dir");
    let handle = spawn(&supervisor, dir, true).expect("spawn");
    let opened =
        request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open replies");
    let error = error(&opened);
    assert!(
        matches!(error.code, ErrorCode::Io | ErrorCode::Parse),
        "{error:?}"
    );
    assert_eq!(handle.state(), ServiceState::Active);
    let pid = handle.pid();
    supervisor.close(&handle).expect("close");
    assert!(!proc_exists(pid));
}

#[test]
fn page_scale_and_tile_errors_are_rejected_before_rendering() {
    let (scratch, supervisor) = scratch_and_supervisor("fault-params");
    let path = scratch.write("three.pdf", &make_pdf(3, 5));
    let handle = spawn_file(&supervisor, &path, true).expect("spawn");
    let opened = request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open");
    assert_eq!(ok(&opened)["pageCount"], 3);

    for (name, params) in [
        (
            "page out of range",
            serde_json::json!({ "page": 3, "scale": 1.0 }),
        ),
        (
            "page out of range far",
            serde_json::json!({ "page": 99999, "scale": 1.0 }),
        ),
        ("scale 0", serde_json::json!({ "page": 0, "scale": 0.0 })),
        (
            "scale negative",
            serde_json::json!({ "page": 0, "scale": -1.0 }),
        ),
        (
            "scale NaN",
            serde_json::json!({ "page": 0, "scale": "NaN" }),
        ),
        ("scale 65", serde_json::json!({ "page": 0, "scale": 65.0 })),
        ("scale missing", serde_json::json!({ "page": 0 })),
        (
            "page not a number",
            serde_json::json!({ "page": "one", "scale": 1.0 }),
        ),
        (
            "tile outside the page",
            serde_json::json!({ "page": 0, "scale": 1.0, "tile": { "x": 700, "y": 0, "w": 64, "h": 64 } }),
        ),
        (
            "tile zero wide",
            serde_json::json!({ "page": 0, "scale": 1.0, "tile": { "x": 0, "y": 0, "w": 0, "h": 64 } }),
        ),
        (
            "tile too large",
            serde_json::json!({ "page": 0, "scale": 1.0, "tile": { "x": 0, "y": 0, "w": 513, "h": 64 } }),
        ),
    ] {
        let rendered = request(&supervisor, &handle, Op::Render, params).expect("render replies");
        assert_eq!(
            error(&rendered).code,
            ErrorCode::Parse,
            "{name}: {:?}",
            rendered.reply
        );
        assert!(rendered.pixels.is_empty(), "{name}");
    }
    for (name, params) in [
        (
            "text page out of range",
            (Op::Text, serde_json::json!({ "page": 3 })),
        ),
        ("find empty", (Op::Find, serde_json::json!({ "query": "" }))),
        (
            "find max too large",
            (Op::Find, serde_json::json!({ "query": "a", "max": 10_001 })),
        ),
        (
            "find bad regex",
            (Op::Find, serde_json::json!({ "query": "(", "regex": true })),
        ),
        (
            "export bad format",
            (Op::Export, serde_json::json!({ "format": "docx" })),
        ),
        (
            "export page out of range",
            (Op::Export, serde_json::json!({ "pages": [7] })),
        ),
        (
            "select bad rect",
            (
                Op::Custom("select".into()),
                serde_json::json!({ "page": 0, "rect": [0, 0] }),
            ),
        ),
        (
            "unknown op",
            (Op::Custom("rotate".into()), serde_json::json!({})),
        ),
        ("list is not ours", (Op::List, serde_json::json!({}))),
    ] {
        let (op, params) = params;
        let reply = request(&supervisor, &handle, op, params).expect("replies");
        let code = error(&reply).code;
        assert!(
            matches!(code, ErrorCode::Parse | ErrorCode::Unsupported),
            "{name}: {reply:?}"
        );
    }
    let again = request(&supervisor, &handle, Op::Status, serde_json::json!({})).expect("status");
    assert_eq!(
        ok(&again)["pageCount"],
        3,
        "the service survived every bad request"
    );
    assert_eq!(handle.state(), ServiceState::Active);
    supervisor.close(&handle).expect("close");
}

#[test]
fn a_tile_partly_outside_the_page_is_clamped_to_it() {
    let (scratch, supervisor) = scratch_and_supervisor("fault-clamp");
    let path = scratch.write("one.pdf", &make_pdf(1, 5));
    let handle = spawn_file(&supervisor, &path, true).expect("spawn");
    request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open");
    let rendered = request(
        &supervisor,
        &handle,
        Op::Render,
        serde_json::json!({ "page": 0, "scale": 1.0, "tile": { "x": 580, "y": 770, "w": 128, "h": 128 } }),
    )
    .expect("render replies");
    let result = ok(&rendered);
    assert_eq!(
        (result["w"].as_u64(), result["h"].as_u64()),
        (Some(32), Some(22)),
        "{result}"
    );
    assert_eq!(result["tile"]["x"], 580);
    assert_eq!(result["tile"]["y"], 770);
    assert!(matches!(
        rendered.pixel_header(),
        Some(scode_service::ipc::PixelHeader { w: 32, h: 22 })
    ));
    assert_eq!(rendered.pixels.len(), 32 * 22 * 4);
    assert!(
        matches!(rendered.reply, Reply::Ok(ref f) if matches!(f.pixels, Some(PixelSource::Inline(_))))
    );
    supervisor.close(&handle).expect("close");
}

#[test]
fn a_million_node_page_tree_is_bounded_not_a_hang() {
    let (scratch, supervisor) = scratch_and_supervisor("fault-tree");
    let bomb = PageTreeBomb::new(1_000_000);
    assert!(bomb.bytes.len() > 40_000_000, "{} bytes", bomb.bytes.len());
    let path = scratch.write("bomb.pdf", &bomb.bytes);
    let handle = spawn_file(&supervisor, &path, true).expect("spawn");
    let started = Instant::now();
    let opened =
        request(&supervisor, &handle, Op::Open, serde_json::json!({})).expect("open replies");
    let ms = started.elapsed().as_millis();
    match &opened.reply {
        Reply::Ok(frame) => {
            assert_eq!(frame.result["pageCount"], 1, "{}", frame.result);
            let rendered = request(
                &supervisor,
                &handle,
                Op::Render,
                serde_json::json!({ "page": 0, "scale": 1.0 }),
            )
            .expect("render replies");
            assert!(
                matches!(rendered.reply, Reply::Ok(_))
                    || matches!(&rendered.reply, Reply::Err(f) if f.error.code == ErrorCode::Parse)
            );
        }
        Reply::Err(frame) => assert_eq!(frame.error.code, ErrorCode::Parse, "{frame:?}"),
    }
    eprintln!(
        "BOMB open+render {ms} ms for {} objects ({} MiB)",
        bomb.objects,
        bomb.bytes.len() >> 20
    );
    assert!(ms < 8_000, "open took {ms} ms");
    assert_eq!(handle.state(), ServiceState::Active);
    let status = request(&supervisor, &handle, Op::Status, serde_json::json!({})).expect("status");
    eprintln!("BOMB status {}", ok(&status));
    let live = ok(&status)["liveBytes"].as_i64().unwrap_or(0);
    assert!(live < 512 << 20, "live bytes {live}");
    let pid = handle.pid();
    supervisor.close(&handle).expect("close");
    assert!(!proc_exists(pid));
}
