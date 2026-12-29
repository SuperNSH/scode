//! Review A: framer — no panic on arbitrary bytes, `Eof` only at a frame boundary, pixel
//! contract overflow paths on write and read.

mod common;

use std::io::{Cursor, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};

use scode_service::ipc::{Channel, Frame, FrameCodec, FrameError, Limits, Reply};

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn byte(&mut self) -> u8 {
        (self.next() >> 24) as u8
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn random_block(rng: &mut XorShift, len: usize) -> Vec<u8> {
    let mut block = Vec::with_capacity(len.min(256));
    for _ in 0..len.min(256) {
        block.push(rng.byte());
    }
    block.iter().copied().cycle().take(len).collect()
}

fn adversarial_prefix(rng: &mut XorShift) -> Vec<u8> {
    let header_len = match rng.below(6) {
        0 => 0,
        1 => 65_536,
        2 => 65_537,
        3 => u32::MAX,
        4 => 1 + rng.below(512) as u32,
        _ => rng.byte() as u32,
    };
    let payload_len = match rng.below(8) {
        0 => 0,
        1 => 4,
        2 => 15,
        3 => 16,
        4 => u32::MAX,
        5 => 256 * 1024 * 1024 + 1,
        6 => 1 + rng.below(64) as u32,
        _ => rng.byte() as u32,
    };
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&header_len.to_le_bytes());
    bytes.extend_from_slice(&payload_len.to_le_bytes());
    bytes
}

fn adversarial_header(rng: &mut XorShift) -> Vec<u8> {
    let w = match rng.below(7) {
        0 => 0,
        1 => 1,
        2 => u32::MAX as u64,
        3 => u32::MAX as u64 - 1,
        4 => 1 << 30,
        5 => 65_535,
        _ => rng.below(1 << 20),
    };
    let h = match rng.below(7) {
        0 => 0,
        1 => 1,
        2 => u32::MAX as u64,
        3 => 2_147_483_647,
        4 => 1 << 30,
        5 => 65_535,
        _ => rng.below(1 << 20),
    };
    let header = match rng.below(12) {
        0 => {
            serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": {"inline": {"w": w, "h": h}}})
        }
        1 => {
            serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": {"shm": {"slot": 1, "len": h}}})
        }
        2 => serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": null}),
        3 => serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": w}),
        4 => {
            serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": {"inline": {"w": format!("{w}"), "h": h}}})
        }
        5 => {
            serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": {"inline": {"w": -1, "h": 1.5}}})
        }
        6 => {
            serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": {"inline": {"w": w, "h": h}, "shm": {"slot": 2, "len": 16}}})
        }
        7 => serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": {}}),
        8 => serde_json::json!([1, 2, 3]),
        9 => serde_json::json!({"id": -1, "gen": -1, "ok": "yes", "error": {"code": 1}}),
        10 => serde_json::json!({"result": {}, "error": {}, "id": 1, "gen": 0, "ok": true}),
        _ => {
            serde_json::json!({"id": u64::MAX, "gen": u32::MAX, "ok": false, "error": {"code": "E_PARSE", "message": "x".repeat(40), "detail": null}})
        }
    };
    let mut bytes = serde_json::to_vec(&header).unwrap();
    if bytes.len() > 64 * 1024 {
        bytes.truncate(64 * 1024);
    }
    if rng.below(4) == 0 && !bytes.is_empty() {
        let at = rng.below(bytes.len() as u64) as usize;
        bytes[at] = 0xff;
    }
    if rng.below(8) == 0 {
        bytes.extend_from_slice(b"{\"a\":[".repeat(200).as_slice());
    }
    bytes
}

fn framed(header: &[u8], payload_len: u32, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&(header.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&payload_len.to_le_bytes());
    bytes.extend_from_slice(header);
    bytes.extend_from_slice(payload);
    bytes
}

#[test]
fn a1_fuzz_250k_frames_no_panic_eof_only_at_boundary() {
    let mut rng = XorShift(0x9e37_79b9_7f4a_7c15);
    let limits = Limits {
        max_header: 64 * 1024,
        max_payload: 64 * 1024,
    };
    let mut eof = 0;
    let mut parse = 0;
    let mut ok = 0;
    let mut io = 0;
    let mut round_tripped = 0;
    const N: u64 = 250_000;
    for i in 0..N {
        let bytes = match i % 4 {
            0 => {
                let len = rng.below(24) as usize;
                random_block(&mut rng, len)
            }
            1 => {
                let mut prefix = adversarial_prefix(&mut rng);
                let extra = rng.below(40) as usize;
                prefix.extend_from_slice(&random_block(&mut rng, extra));
                prefix
            }
            2 => {
                let header = adversarial_header(&mut rng);
                let payload_len = match rng.below(4) {
                    0 => 0,
                    1 => 4,
                    2 => rng.below(1 << 20) as u32,
                    _ => rng.byte() as u32,
                };
                let mut bytes = framed(&header, payload_len, &[]);
                let cut = rng.below((bytes.len() + 1) as u64) as usize;
                bytes.truncate(cut);
                if rng.below(3) == 0 {
                    let extra = rng.below(70) as usize;
                    bytes.extend_from_slice(&random_block(&mut rng, extra));
                }
                bytes
            }
            _ => {
                let w = 1 + rng.below(200) as u32;
                let h = 1 + rng.below(200) as u32;
                let header = serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": {"inline": {"w": w, "h": h}}});
                let len = (w as usize) * (h as usize) * 4;
                let payload = random_block(&mut rng, len.min(4 * 1024));
                let payload = payload
                    .iter()
                    .copied()
                    .cycle()
                    .take(len)
                    .collect::<Vec<u8>>();
                framed(
                    &serde_json::to_vec(&header).unwrap(),
                    payload.len() as u32,
                    &payload,
                )
            }
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            FrameCodec::try_read_frame(&mut Cursor::new(bytes.as_slice()), &limits)
        }));
        let result = match outcome {
            Ok(result) => result,
            Err(_) => panic!("panic on frame {i}: {bytes:02x?}"),
        };
        if bytes.is_empty() {
            assert!(
                matches!(result, Err(FrameError::Eof)),
                "empty input: {result:?}"
            );
        } else {
            assert!(
                !matches!(result, Err(FrameError::Eof)),
                "Eof on non-empty input {i}: {bytes:02x?}"
            );
        }
        match &result {
            Ok(frame) => {
                ok += 1;
                let mut again = Vec::new();
                if FrameCodec::write_frame(&mut again, frame, &limits).is_ok() {
                    round_tripped += 1;
                }
                let _ = Reply::from_header(&frame.header);
            }
            Err(FrameError::Eof) => eof += 1,
            Err(FrameError::Parse(_)) => parse += 1,
            Err(FrameError::Io(_)) => io += 1,
        }
        if i % 50_000 == 0 {
            let (host, mut service) = Channel::pair(limits).unwrap();
            let wire = bytes.clone();
            std::thread::spawn(move || {
                let _ = host.stream().write_all(&wire);
                let _ = host.shutdown_write();
            });
            let mut received = 0;
            loop {
                let outcome = catch_unwind(AssertUnwindSafe(|| service.recv()));
                match outcome {
                    Ok(Ok(Some(_))) => received += 1,
                    Ok(Ok(None)) => {
                        assert!(
                            bytes.is_empty() || received > 0,
                            "clean EOF on a non-empty stream of {i}: {bytes:02x?}"
                        );
                        break;
                    }
                    Ok(Err(_)) => break,
                    Err(_) => panic!("Channel::recv panicked on {bytes:02x?}"),
                }
            }
        }
    }
    eprintln!(
        "a1: {N} frames: ok {ok} (rewritten {round_tripped}), eof {eof}, parse {parse}, io {io}"
    );
    assert!(ok > 40_000, "too few valid frames exercised: {ok}");
}

#[test]
fn a2_pixel_contract_overflow_and_zero_paths() {
    let limits = Limits::default();
    let inline = |w: u64, h: u64| serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": {"inline": {"w": w, "h": h}}});
    for (w, h, payload_len) in [
        (u32::MAX as u64, u32::MAX as u64, u32::MAX),
        (u32::MAX as u64, 1, 4),
        (1 << 30, 1, 0),
        (1 << 30, 1, u32::MAX),
        (1 << 30, 4, 0),
        (0, 1, 0),
        (1, 0, 0),
        (0, 0, 0),
        (2, 2_147_483_647, u32::MAX),
        (3, 1, 12 + 1),
        (u32::MAX as u64, u32::MAX as u64, 0),
    ] {
        let header = inline(w, h);
        let written = Frame::new(
            header.clone(),
            vec![0; payload_len.min(1 << 16) as usize],
            &limits,
        );
        let bytes = framed(
            &serde_json::to_vec(&header).unwrap(),
            payload_len,
            &vec![0; payload_len.min(1 << 16) as usize],
        );
        let read = FrameCodec::try_read_frame(&mut bytes.as_slice(), &Limits::default());
        let expected_ok = w > 0
            && h > 0
            && w.checked_mul(h).and_then(|p| p.checked_mul(4)) == Some(u64::from(payload_len));
        assert_eq!(
            written.is_ok(),
            expected_ok,
            "write w={w} h={h} len={payload_len}"
        );
        assert_eq!(
            read.is_ok(),
            expected_ok,
            "read w={w} h={h} len={payload_len}"
        );
        if !expected_ok {
            let err = written.unwrap_err();
            assert!(
                err.message.contains("pixel length mismatch")
                    || err.code == scode_proto::ErrorCode::Parse,
                "{err:?}"
            );
            assert!(matches!(read, Err(FrameError::Parse(_))), "{read:?}");
        }
    }
    let shm = serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": {"shm": {"slot": 1, "len": 16}}});
    assert!(Frame::new(shm.clone(), Vec::new(), &limits).is_ok());
    assert!(Frame::new(shm.clone(), vec![0; 16], &limits).is_err());
    let bytes = framed(&serde_json::to_vec(&shm).unwrap(), 16, &[0; 16]);
    assert!(matches!(
        FrameCodec::try_read_frame(&mut bytes.as_slice(), &limits),
        Err(FrameError::Parse(_))
    ));
    let zero_len_shm = serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "pixels": {"shm": {"slot": 1, "len": 0}}});
    assert!(Frame::new(zero_len_shm, Vec::new(), &limits).is_err());
    let no_pixels = Frame {
        header: serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}}),
        payload: vec![9; 1 << 20],
    };
    let _ = &limits;
    let mut bytes = Vec::new();
    FrameCodec::write_frame(&mut bytes, &no_pixels, &limits).unwrap();
    let decoded = FrameCodec::read_frame(&mut bytes.as_slice(), &limits).unwrap();
    assert_eq!(decoded.payload.len(), 1 << 20);
    let reply = Reply::from_header(&decoded.header).unwrap();
    assert!(matches!(
        reply,
        Reply::Ok(frame) if frame.pixels.is_none()
    ));
}

#[test]
fn a3_lengths_validated_before_body_allocation_with_byte_counting_reader() {
    use std::io::Read;
    struct Counter<R> {
        inner: R,
        read: usize,
    }
    impl<R: Read> Read for Counter<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read += n;
            Ok(n)
        }
    }
    for (header_len, payload_len) in [
        (1u32, 64 * 1024 + 1u32),
        (64 * 1024, 1),
        (0, 0),
        (64 * 1024 + 1, 0),
    ] {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&header_len.to_le_bytes());
        bytes.extend_from_slice(&payload_len.to_le_bytes());
        bytes.extend_from_slice(&[b' '; 200 * 1024]);
        let mut reader = Counter {
            inner: bytes.as_slice(),
            read: 0,
        };
        let result = FrameCodec::try_read_frame(
            &mut reader,
            &Limits {
                max_header: 64 * 1024,
                max_payload: 64 * 1024,
            },
        );
        if header_len == 0 || header_len > 64 * 1024 || payload_len > 64 * 1024 {
            assert!(matches!(result, Err(FrameError::Parse(_))), "{result:?}");
            assert_eq!(reader.read, 8, "body read for {header_len}/{payload_len}");
        }
    }
}
