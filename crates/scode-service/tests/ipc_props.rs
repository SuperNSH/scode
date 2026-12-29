//! Property tests for the `scode-ipc/v1` codec and channel: random frames round-trip,
//! truncated/garbled bytes never panic, lengths are rejected before any body byte is read,
//! pixel-length lies are rejected on both sides, and fds travel with their frame.

mod common;

use std::io::{Cursor, Read};
use std::os::fd::AsFd;

use proptest::prelude::*;
use scode_proto::ErrorCode;
use scode_service::ipc::{Channel, Frame, FrameCodec, FrameError, Limits, PixelSource, Reply};

fn header_json() -> impl Strategy<Value = serde_json::Value> {
    prop_oneof![
        Just(serde_json::json!({"id": 1, "gen": 0, "op": "status", "params": {}})),
        (0u64..1 << 20, 0u32..8, "[a-z]{0,64}", 0u64..1 << 40).prop_map(
            |(id, generation, op, page)| {
                serde_json::json!({"id": id, "gen": generation, "op": op, "params": {"page": page}})
            }
        ),
        Just(serde_json::json!({"id": 2, "gen": 1, "ok": true, "result": [1, 2, {"x": null}]})),
        Just(
            serde_json::json!({"id": 3, "gen": 1, "ok": false, "error": {"code": "E_PARSE", "message": "m", "detail": "d"}})
        ),
    ]
}

fn frame() -> impl Strategy<Value = Frame> {
    (
        header_json(),
        prop::collection::vec(any::<u8>(), 0..64 * 1024 + 16),
    )
        .prop_map(|(header, payload)| Frame { header, payload })
}

fn inline_frame() -> impl Strategy<Value = Frame> {
    (1u32..600, 1u32..600).prop_map(|(w, h)| Frame {
        header: serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": {"inline": {"w": w, "h": h}}}),
        payload: vec![7u8; (w as usize) * (h as usize) * 4],
    })
}

fn encode(frame: &Frame) -> Vec<u8> {
    let mut bytes = Vec::new();
    FrameCodec::write_frame(&mut bytes, frame, &Limits::default()).unwrap();
    bytes
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn random_frames_round_trip(frame in frame()) {
        let bytes = encode(&frame);
        assert!(bytes.len() <= 64 * 1024 + 64 * 1024 + 24);
        let decoded = FrameCodec::read_frame(&mut bytes.as_slice(), &Limits::default()).unwrap();
        prop_assert_eq!(decoded, frame);
    }

    #[test]
    fn random_inline_pixel_frames_round_trip(frame in inline_frame()) {
        let bytes = encode(&frame);
        let decoded = FrameCodec::read_frame(&mut bytes.as_slice(), &Limits::default()).unwrap();
        prop_assert_eq!(decoded, frame);
    }

    #[test]
    fn truncation_never_panics(frame in frame(), cut in 0..(64 * 1024 + 64 * 1024 + 24)) {
        let bytes = encode(&frame);
        let cut = (cut as usize).min(bytes.len());
        let result = FrameCodec::try_read_frame(&mut &bytes[..cut], &Limits::default());
        match (cut, result) {
            (0, Err(FrameError::Eof)) => {}
            (n, Err(FrameError::Parse(_))) if n < bytes.len() => {}
            (n, Ok(decoded)) if n == bytes.len() => prop_assert_eq!(decoded, frame),
            (n, other) => prop_assert!(false, "cut {n}/{}: {other:?}", bytes.len()),
        }
    }

    #[test]
    fn garbled_prefix_never_panics(prefix in any::<[u8; 8]>(), tail in prop::collection::vec(any::<u8>(), 0..4096)) {
        let mut bytes = prefix.to_vec();
        bytes.extend_from_slice(&tail);
        let mut reader = CountingReader { inner: Cursor::new(bytes), read: 0 };
        let result = FrameCodec::try_read_frame(&mut reader, &Limits::default());
        if let Ok(decoded) = result {
            prop_assert!(serde_json::to_string(&decoded.header).unwrap().len() <= 64 * 1024);
            prop_assert!(decoded.payload.len() <= 256 * 1024 * 1024);
        }
    }

    #[test]
    fn oversized_lengths_rejected_before_body(header_len in (65_537u32..=u32::MAX), payload_len in any::<u32>()) {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&header_len.to_le_bytes());
        bytes.extend_from_slice(&payload_len.to_le_bytes());
        bytes.extend_from_slice(&[b'{'; 70_000]);
        let mut reader = CountingReader { inner: Cursor::new(bytes), read: 0 };
        let result = FrameCodec::try_read_frame(&mut reader, &Limits::default());
        prop_assert!(matches!(result, Err(FrameError::Parse(_))), "{result:?}");
        prop_assert_eq!(reader.read, 8, "body bytes read for header_len {}", header_len);
    }

    #[test]
    fn payload_length_lie_rejected_on_write_and_read(w in 1u32..600, h in 1u32..600, extra in 1usize..64) {
        let frame = Frame {
            header: serde_json::json!({"id": 1, "ok": true, "pixels": {"inline": {"w": w, "h": h}}}),
            payload: vec![0; (w as usize) * (h as usize) * 4 + extra],
        };
        let write = FrameCodec::write_frame(&mut Vec::new(), &frame, &Limits::default()).unwrap_err();
        prop_assert_eq!(write.code, ErrorCode::Parse);
        prop_assert_eq!(write.message, "pixel length mismatch");

        let mut bytes = Vec::new();
        let header = serde_json::to_string(&frame.header).unwrap();
        bytes.extend_from_slice(&(header.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(frame.payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(&frame.payload);
        let read = FrameCodec::read_frame(&mut bytes.as_slice(), &Limits::default()).unwrap_err();
        prop_assert_eq!(read.code, ErrorCode::Parse);
        prop_assert_eq!(read.message, "pixel length mismatch");
    }

    #[test]
    fn channel_round_trip_with_and_without_fds(frame in frame(), pass_fd in any::<bool>()) {
        let (a, b) = Channel::pair(Limits::default()).unwrap();
        let handle = a.stream().try_clone().unwrap();
        let borrowed: Vec<std::os::fd::BorrowedFd<'_>> = if pass_fd { vec![handle.as_fd()] } else { Vec::new() };
        a.send(&frame, &borrowed).unwrap();
        let mut b = b;
        let received = b.recv().unwrap().unwrap();
        prop_assert_eq!(received.frame, frame);
        prop_assert_eq!(received.fds.len(), usize::from(pass_fd));
        a.shutdown_write().unwrap();
        prop_assert!(b.recv().unwrap().is_none());
    }

    #[test]
    fn replies_parse_back(frame in frame()) {
        let reply = Reply::ok(4, 2, serde_json::json!({"pages": [1, 2]}), Some(PixelSource::Inline(scode_service::ipc::PixelHeader { w: 2, h: 2 })));
        let header = reply.to_header();
        prop_assert_eq!(Reply::from_header(&header).unwrap(), reply);
        let _ = frame;
    }
}

struct CountingReader<R> {
    inner: R,
    read: usize,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n;
        Ok(n)
    }
}
