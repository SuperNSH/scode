//! `scode-ipc/v1` frame codec.
//!
//! Frame on the socket, both directions:
//!
//! ```text
//! u32 LE header_len (1..=65536) | u32 LE payload_len (0..=max_payload) | header JSON | payload
//! ```
//!
//! Both lengths are validated before a single payload/header byte is allocated or read.
//! End of stream exactly at a frame boundary is the typed [`FrameError::Eof`]; a short
//! frame, invalid UTF-8/JSON or an oversized length is [`FrameError::Parse`].

use std::io::{Read, Write};

use scode_proto::{ErrorCode, ScodeError, ScodeResult};

use super::wire;

/// Fixed protocol cap for the JSON header (`docs/ARCHITECTURE-EXTENSIONS.md` §5.2).
pub const MAX_HEADER: u32 = 64 * 1024;
/// Default payload cap (256 MiB).
pub const MAX_PAYLOAD: u32 = 256 * 1024 * 1024;
/// Size of the two length prefixes.
pub const PREFIX_LEN: usize = 8;
/// Message carried by [`ScodeError`] for a clean end of stream at a frame boundary.
pub const EOF_MESSAGE: &str = "eof";
/// Header key naming the field whose JSON value travels in the frame payload as UTF-8 JSON
/// because it did not fit the header: `"params"` of a request, `"result"` of an ok reply.
/// The named field is then absent from the header; [`Frame::reassemble`] puts it back.
pub const PAYLOAD_JSON: &str = "payload_json";

/// Per-connection size limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Header cap; the codec never accepts more than [`MAX_HEADER`] regardless.
    pub max_header: u32,
    /// Payload cap in bytes.
    pub max_payload: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header: MAX_HEADER,
            max_payload: MAX_PAYLOAD,
        }
    }
}

impl Limits {
    /// Limits with the fixed 64 KiB header cap and the given payload cap.
    #[must_use]
    pub const fn with_payload(max_payload: u32) -> Self {
        Self {
            max_header: MAX_HEADER,
            max_payload,
        }
    }
}

/// Errors produced by the frame codec.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    /// Clean end of stream exactly at a frame boundary.
    #[error("eof")]
    Eof,
    /// Malformed frame (bad length, invalid UTF-8/JSON, pixel contract violated).
    #[error("E_PARSE: {0}")]
    Parse(String),
    /// Underlying I/O failure.
    #[error("E_IO: {0}")]
    Io(#[from] std::io::Error),
}

impl From<FrameError> for ScodeError {
    fn from(error: FrameError) -> Self {
        match error {
            FrameError::Eof => Self::new(ErrorCode::Io, EOF_MESSAGE),
            FrameError::Parse(message) => Self::new(ErrorCode::Parse, message),
            FrameError::Io(error) => {
                let code = match error.kind() {
                    std::io::ErrorKind::UnexpectedEof => ErrorCode::Parse,
                    _ => ErrorCode::Io,
                };
                Self::new(code, error.to_string())
            }
        }
    }
}

/// One frame: a JSON header plus an optional raw payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// JSON header (a `serde_json::Value`).
    pub header: serde_json::Value,
    /// Raw payload bytes (straight RGBA8 for inline pixel replies, otherwise opaque).
    pub payload: Vec<u8>,
}

impl Frame {
    /// Builds a frame with no payload.
    #[must_use]
    pub const fn json(header: serde_json::Value) -> Self {
        Self {
            header,
            payload: Vec::new(),
        }
    }

    /// Builds a frame carrying `header`, with its `field` moved into the payload as UTF-8 JSON
    /// when the serialized header would exceed the header cap. Small headers travel as they
    /// are, with an empty payload. A header that carries `pixels` never splits (its payload is
    /// the pixels), so an oversized one is refused like any other.
    pub fn with_json_field(
        header: serde_json::Value,
        field: &str,
        limits: &Limits,
    ) -> ScodeResult<Self> {
        let too_large = match serialize_header(&header, limits) {
            Ok(_) => return Ok(Self::json(header)),
            Err(error) => error,
        };
        let Some(object) = header.as_object() else {
            return Err(too_large.into());
        };
        if object.get(field).is_none() || object.contains_key("pixels") {
            return Err(too_large.into());
        }
        let mut split = object.clone();
        let value = split.remove(field).unwrap_or_default();
        split.insert(
            PAYLOAD_JSON.into(),
            serde_json::Value::String(field.to_owned()),
        );
        let payload = serde_json::to_vec(&value)
            .map_err(|error| FrameError::Parse(format!("{field} not serializable: {error}")))?;
        let payload_len = u32::try_from(payload.len())
            .map_err(|_| FrameError::Parse("payload exceeds u32".into()))?;
        let frame = Self {
            header: serde_json::Value::Object(split),
            payload,
        };
        let header_text = serialize_header(&frame.header, limits)?;
        check_lengths(header_text.len() as u32, payload_len, limits)?;
        Ok(frame)
    }

    /// Undoes [`Self::with_json_field`]: parses the payload as JSON into the field named by
    /// `payload_json` and clears the payload. A frame without the marker is left untouched.
    pub fn reassemble(&mut self) -> Result<(), FrameError> {
        let Some(field) = self
            .header
            .get(PAYLOAD_JSON)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
        else {
            return Ok(());
        };
        let value = serde_json::from_slice(&self.payload)
            .map_err(|error| FrameError::Parse(format!("payload_json {field}: {error}")))?;
        let Some(object) = self.header.as_object_mut() else {
            return Err(FrameError::Parse(
                "payload_json on a non-object header".into(),
            ));
        };
        if object.contains_key(&field) {
            return Err(FrameError::Parse(format!(
                "{field} travels both in the header and in the payload"
            )));
        }
        object.remove(PAYLOAD_JSON);
        object.insert(field, value);
        self.payload.clear();
        Ok(())
    }

    /// Builds a frame, validating the pixel contract without writing anything.
    pub fn new(header: serde_json::Value, payload: Vec<u8>, limits: &Limits) -> ScodeResult<Self> {
        let payload_len = u32::try_from(payload.len())
            .map_err(|_| FrameError::Parse("payload exceeds u32".into()))?;
        let header_text = serialize_header(&header, limits)?;
        check_lengths(header_text.len() as u32, payload_len, limits)?;
        wire::check_pixel_contract(&header, payload_len).map_err(FrameError::Parse)?;
        Ok(Self { header, payload })
    }
}

/// Stateless codec for [`Frame`] over any [`Read`]/[`Write`].
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameCodec;

impl FrameCodec {
    /// Reads one frame. Returns [`FrameError::Eof`] when the stream ends before the first
    /// prefix byte; a stream ending inside a frame is [`FrameError::Parse`].
    pub fn try_read_frame(reader: &mut impl Read, limits: &Limits) -> Result<Frame, FrameError> {
        let mut prefix = [0u8; PREFIX_LEN];
        if reader.read(&mut prefix[..1])? == 0 {
            return Err(FrameError::Eof);
        }
        read_exact(reader, &mut prefix[1..])?;
        let header_len = u32::from_le_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]);
        let payload_len = u32::from_le_bytes([prefix[4], prefix[5], prefix[6], prefix[7]]);
        check_lengths(header_len, payload_len, limits)?;
        let mut header_bytes = vec![0u8; header_len as usize];
        read_exact(reader, &mut header_bytes)?;
        let mut payload = vec![0u8; payload_len as usize];
        read_exact(reader, &mut payload)?;
        let header = parse_header(&header_bytes)?;
        wire::check_pixel_contract(&header, payload_len).map_err(FrameError::Parse)?;
        Ok(Frame { header, payload })
    }

    /// [`Self::try_read_frame`] with [`FrameError`] folded into [`ScodeError`].
    pub fn read_frame(reader: &mut impl Read, limits: &Limits) -> ScodeResult<Frame> {
        Self::try_read_frame(reader, limits).map_err(ScodeError::from)
    }

    /// Validates a frame and returns its length prefix plus the serialized header text.
    ///
    /// Callers that hand fds over with the first bytes ([`crate::ipc::Channel::send`]) write
    /// the prefix themselves and then [`Self::write_body`].
    pub fn encode(
        frame: &Frame,
        limits: &Limits,
    ) -> Result<([u8; PREFIX_LEN], String), FrameError> {
        let payload_len = u32::try_from(frame.payload.len())
            .map_err(|_| FrameError::Parse("payload exceeds u32".into()))?;
        let header_text = serialize_header(&frame.header, limits)?;
        check_lengths(header_text.len() as u32, payload_len, limits)?;
        wire::check_pixel_contract(&frame.header, payload_len).map_err(FrameError::Parse)?;
        let mut prefix = [0u8; PREFIX_LEN];
        prefix[..4].copy_from_slice(&(header_text.len() as u32).to_le_bytes());
        prefix[4..].copy_from_slice(&payload_len.to_le_bytes());
        Ok((prefix, header_text))
    }

    /// Writes header text and payload after the caller wrote the prefix.
    pub fn write_body(
        writer: &mut impl Write,
        header_text: &str,
        payload: &[u8],
    ) -> Result<(), FrameError> {
        writer.write_all(header_text.as_bytes())?;
        writer.write_all(payload)?;
        writer.flush()?;
        Ok(())
    }

    /// Writes one frame after validating lengths and the pixel contract.
    pub fn write_frame(writer: &mut impl Write, frame: &Frame, limits: &Limits) -> ScodeResult<()> {
        let (prefix, header_text) = Self::encode(frame, limits)?;
        writer.write_all(&prefix)?;
        Self::write_body(writer, &header_text, &frame.payload)?;
        Ok(())
    }
}

pub(crate) fn read_exact(reader: &mut impl Read, buf: &mut [u8]) -> Result<(), FrameError> {
    reader.read_exact(buf).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            FrameError::Parse("eof inside frame".into())
        } else {
            FrameError::Io(error)
        }
    })
}

pub(crate) fn check_lengths(
    header_len: u32,
    payload_len: u32,
    limits: &Limits,
) -> Result<(), FrameError> {
    if header_len == 0 {
        return Err(FrameError::Parse("header_len = 0".into()));
    }
    if header_len > MAX_HEADER || header_len > limits.max_header {
        return Err(FrameError::Parse(format!(
            "header_len {header_len} exceeds {}",
            MAX_HEADER.min(limits.max_header)
        )));
    }
    if payload_len > limits.max_payload {
        return Err(FrameError::Parse(format!(
            "payload_len {payload_len} exceeds {}",
            limits.max_payload
        )));
    }
    Ok(())
}

fn serialize_header(header: &serde_json::Value, limits: &Limits) -> Result<String, FrameError> {
    let text = serde_json::to_string(header)
        .map_err(|error| FrameError::Parse(format!("header not serializable: {error}")))?;
    let len =
        u32::try_from(text.len()).map_err(|_| FrameError::Parse("header exceeds u32".into()))?;
    check_lengths(len, 0, limits)?;
    Ok(text)
}

pub(crate) fn parse_header(bytes: &[u8]) -> Result<serde_json::Value, FrameError> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| FrameError::Parse("header is not UTF-8".into()))?;
    serde_json::from_str(text).map_err(|error| FrameError::Parse(format!("header JSON: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(frame: &Frame) -> Frame {
        let mut bytes = Vec::new();
        FrameCodec::write_frame(&mut bytes, frame, &Limits::default()).unwrap();
        FrameCodec::read_frame(&mut bytes.as_slice(), &Limits::default()).unwrap()
    }

    #[test]
    fn round_trip_preserves_header_and_payload() {
        let frame = Frame::new(
            serde_json::json!({"id": 7, "gen": 2, "op": "render"}),
            vec![9; 1000],
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(round_trip(&frame), frame);
    }

    #[test]
    fn empty_stream_is_typed_eof() {
        let err = FrameCodec::try_read_frame(&mut &b""[..], &Limits::default()).unwrap_err();
        assert!(matches!(err, FrameError::Eof));
        let scode = ScodeError::from(err);
        assert_eq!(scode.code, ErrorCode::Io);
        assert_eq!(scode.message, EOF_MESSAGE);
    }

    #[test]
    fn truncated_frame_is_parse_not_eof() {
        let frame = Frame::json(serde_json::json!({"id": 1}));
        let mut bytes = Vec::new();
        FrameCodec::write_frame(&mut bytes, &frame, &Limits::default()).unwrap();
        for cut in 1..bytes.len() {
            let err =
                FrameCodec::try_read_frame(&mut &bytes[..cut], &Limits::default()).unwrap_err();
            assert!(matches!(err, FrameError::Parse(_)), "cut {cut}: {err:?}");
        }
    }

    #[test]
    fn large_json_field_travels_in_the_payload_and_back() {
        let limits = Limits::default();
        let mut header = serde_json::json!({
            "id": 1, "gen": 0, "op": "status",
            "params": {"prompt": "p".repeat(70_000)}
        });
        let frame = Frame::with_json_field(header.clone(), "params", &limits).unwrap();
        assert_eq!(frame.payload.len(), 70_013);
        assert_eq!(frame.header["payload_json"], "params");
        assert!(frame.header.get("params").is_none());
        assert!(
            serde_json::to_string(&frame.header).unwrap().len() < 100,
            "the split header must be small"
        );
        let mut bytes = Vec::new();
        FrameCodec::write_frame(&mut bytes, &frame, &limits).unwrap();
        let mut back = FrameCodec::read_frame(&mut bytes.as_slice(), &limits).unwrap();
        back.reassemble().unwrap();
        assert_eq!(back, Frame::json(header.clone()));
        header["params"] = serde_json::json!({"page": 1});
        let frame = Frame::with_json_field(header.clone(), "params", &limits).unwrap();
        assert!(frame.payload.is_empty());
        assert_eq!(frame.header, header);
        let mut plain = Frame::json(header.clone());
        plain.reassemble().unwrap();
        assert_eq!(plain.header, header);
        let mut bogus = Frame::json(serde_json::json!({"payload_json": "params"}));
        bogus.payload = b"{not json".to_vec();
        assert!(bogus.reassemble().is_err());
    }

    #[test]
    fn a_pixel_header_never_splits_and_an_absent_field_is_refused() {
        let limits = Limits::default();
        let pixels = serde_json::json!({
            "id": 1, "gen": 0, "ok": true,
            "result": {"blob": "x".repeat(70_000)},
            "pixels": {"inline": {"w": 2, "h": 2}}
        });
        let error = Frame::with_json_field(pixels, "result", &limits).unwrap_err();
        assert_eq!(error.code, ErrorCode::Parse);
        assert!(error.message.contains("exceeds"), "{error:?}");
        let error = Frame::with_json_field(
            serde_json::json!({"id": 1, "op": "custom", "op2": "x".repeat(70_000)}),
            "params",
            &limits,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Parse);
    }

    #[test]
    fn oversize_lengths_rejected_before_reading_body() {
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
        for header_len in [65_537u32, u32::MAX] {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&header_len.to_le_bytes());
            bytes.extend_from_slice(&4u32.to_le_bytes());
            bytes.extend_from_slice(&[b'x'; 4096]);
            let mut reader = Counter {
                inner: bytes.as_slice(),
                read: 0,
            };
            let err = FrameCodec::try_read_frame(&mut reader, &Limits::default()).unwrap_err();
            assert!(matches!(err, FrameError::Parse(_)), "{err:?}");
            assert_eq!(
                reader.read, PREFIX_LEN,
                "body read for header_len {header_len}"
            );
        }
        let mut oversize = Vec::new();
        oversize.extend_from_slice(&1u32.to_le_bytes());
        oversize.extend_from_slice(&(MAX_PAYLOAD + 1).to_le_bytes());
        let mut reader = Counter {
            inner: oversize.as_slice(),
            read: 0,
        };
        let err = FrameCodec::try_read_frame(&mut reader, &Limits::default()).unwrap_err();
        assert!(matches!(err, FrameError::Parse(_)));
        assert_eq!(reader.read, PREFIX_LEN);
    }

    #[test]
    fn bad_header_bytes_are_parse() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&[0xff, 0xfe]);
        let err =
            FrameCodec::try_read_frame(&mut bytes.as_slice(), &Limits::default()).unwrap_err();
        assert!(matches!(err, FrameError::Parse(_)));
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.push(b'x');
        let err =
            FrameCodec::try_read_frame(&mut bytes.as_slice(), &Limits::default()).unwrap_err();
        assert!(matches!(err, FrameError::Parse(_)));
    }

    #[test]
    fn limits_are_enforced_on_write_and_read() {
        let err = FrameCodec::write_frame(
            &mut Vec::new(),
            &Frame::json(serde_json::json!({"id": 1})),
            &Limits {
                max_header: 1,
                max_payload: 0,
            },
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::Parse);
        let limits = Limits::with_payload(16);
        let frame = Frame {
            header: serde_json::json!({"id": 1}),
            payload: vec![0; 17],
        };
        let mut bytes = Vec::new();
        FrameCodec::write_frame(&mut bytes, &frame, &Limits::default()).unwrap();
        assert_eq!(
            FrameCodec::read_frame(&mut bytes.as_slice(), &limits)
                .unwrap_err()
                .code,
            ErrorCode::Parse
        );
        assert_eq!(
            FrameCodec::write_frame(&mut Vec::new(), &frame, &limits)
                .unwrap_err()
                .code,
            ErrorCode::Parse
        );
    }
}
