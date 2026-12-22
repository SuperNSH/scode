//! `scode-ipc/v1` frame round-trip throughput (divan). Run: `cargo bench -p scode-service`.

use std::io::Cursor;

use divan::Bencher;
use scode_service::ipc::{Frame, FrameCodec, Limits};

fn main() {
    divan::main();
}

const JSON_HEADER: &str = r#"{"id":1,"gen":0,"ok":true,"result":{"pageCount":300,"outline":[{"title":"1 Introduction","page":1},{"title":"2 Method","page":17}],"encrypted":false}}"#;

fn json_frame_4k() -> Frame {
    let header = serde_json::from_str(JSON_HEADER).unwrap();
    Frame {
        header,
        payload: vec![0u8; 4096 - JSON_HEADER.len() - 8],
    }
}

fn rgba_frame(w: usize, h: usize) -> Frame {
    Frame {
        header: serde_json::json!({"id": 2, "gen": 0, "ok": true, "result": {"page": 3}, "pixels": {"inline": {"w": w, "h": h}}}),
        payload: vec![0u8; w * h * 4],
    }
}

#[divan::bench]
fn frame_roundtrip_4k_json(bencher: Bencher) {
    let frame = json_frame_4k();
    let limits = Limits::default();
    bencher.bench(|| {
        let mut sink = Vec::with_capacity(8192);
        FrameCodec::write_frame(&mut sink, &frame, &limits).unwrap();
        let decoded = FrameCodec::read_frame(&mut Cursor::new(&sink), &limits).unwrap();
        assert_eq!(decoded.payload.len(), frame.payload.len());
    });
}

#[divan::bench]
fn frame_roundtrip_1224x1584_rgba(bencher: Bencher) {
    let frame = rgba_frame(1224, 1584);
    let limits = Limits::default();
    let total = frame.payload.len() + 256;
    bencher
        .counter(divan::counter::BytesCount::new(total as u64))
        .bench(|| {
            let mut sink = Vec::with_capacity(total);
            FrameCodec::write_frame(&mut sink, &frame, &limits).unwrap();
            let decoded = FrameCodec::read_frame(&mut Cursor::new(&sink), &limits).unwrap();
            assert_eq!(decoded.payload.len(), frame.payload.len());
        });
}
