#![forbid(unsafe_code)]

//! Stdio framing transport: a capped Content-Length reader, frame
//! writer, internal JSON-RPC message parsing, and the bounded
//! request queue (ReqQueue) used by the in-house MainLoop.
//!
//! The ADR-0004 gates fail on async-lsp 0.2.4 by inspection of its
//! published source: Message::read allocates vec![0u8; content_len]
//! with no cap, MainLoop::new uses mpsc::unbounded, and a malformed
//! frame returns Err from run() (the loop exits on the first bad
//! frame, so "ignore, stop on the 11th" is unreachable). This
//! module is the documented fallback: capped reader that rejects
//! Content-Length above 64 MiB before allocating or reading the
//! body, reused buffers, and ReqQueue with explicit admission.

use parking_lot::Mutex;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use std::collections::HashMap;
use std::fmt;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Maximum accepted frame body, in bytes (64 MiB).
pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
/// Maximum header line length accepted before rejecting the frame.
pub const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;
/// Maximum number of header lines per frame.
pub const MAX_HEADERS: usize = 32;
/// Maximum preamble junk lines skipped before one frame header
/// before the frame is reported Malformed (countable by the
/// server loop; H4). Libtest banners and similar stdio noise are
/// a handful of lines, well under this cap.
pub const MAX_PREAMBLE_LINES: usize = 32;
/// Maximum preamble junk bytes skipped before one frame header.
pub const MAX_PREAMBLE_BYTES: usize = 8 * 1024;

/// Reads one line (through newline, or to EOF) into out (cleared
/// first), storing at most cap bytes. Memory is bounded by cap
/// plus the underlying buffer: an over-long line is consumed to
/// its newline in discarded chunks and reported via the returned
/// truncated flag instead of materialising the whole line (H4
/// bounded header reads, opt #2). Returns (total_line_bytes,
/// truncated); total is 0 only on EOF with no input.
pub(crate) async fn read_line_bounded<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    cap: usize,
) -> Result<(usize, bool), TransportError> {
    out.clear();
    let mut total = 0usize;
    let mut truncated = false;
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            return Ok((total, truncated));
        }
        match memchr::memchr(b'\n', buf) {
            Some(idx) => {
                let take = &buf[..=idx];
                if !truncated {
                    let room = cap.saturating_sub(out.len());
                    if take.len() > room {
                        out.extend_from_slice(&take[..room]);
                        truncated = true;
                    } else {
                        out.extend_from_slice(take);
                    }
                }
                total += idx + 1;
                reader.consume(idx + 1);
                return Ok((total, truncated));
            }
            None => {
                let len = buf.len();
                if !truncated {
                    let room = cap.saturating_sub(out.len());
                    if len > room {
                        out.extend_from_slice(&buf[..room]);
                        truncated = true;
                    } else {
                        out.extend_from_slice(buf);
                    }
                }
                total += len;
                reader.consume(len);
            }
        }
    }
}

/// Transport-level failures. Server-controlled bytes are untrusted:
/// every path here returns an error instead of panicking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    /// Content-Length claimed more than MAX_FRAME_BYTES. Nothing
    /// proportional to the claimed length was allocated and the
    /// body was not read.
    OversizedFrame {
        /// Claimed Content-Length from the wire.
        claimed: u64,
    },
    /// Malformed header or JSON body. The stream stays at a frame
    /// boundary when the body was fully consumed.
    Malformed(String),
    /// Underlying I/O failure (EOF mid-frame, broken pipe, ...).
    Io(String),
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OversizedFrame { claimed } => {
                write!(f, "oversized frame: Content-Length {claimed} exceeds cap")
            }
            Self::Malformed(msg) => write!(f, "malformed frame: {msg}"),
            Self::Io(msg) => write!(f, "transport io: {msg}"),
        }
    }
}

impl std::error::Error for TransportError {}

impl From<std::io::Error> for TransportError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

impl From<TransportError> for ScodeError {
    fn from(error: TransportError) -> Self {
        match error {
            TransportError::OversizedFrame { claimed } => ScodeError::new(
                ErrorCode::Lsp,
                format!(
                    "oversized LSP frame rejected ({claimed} bytes claimed, cap {MAX_FRAME_BYTES})"
                ),
            ),
            TransportError::Malformed(msg) => {
                ScodeError::new(ErrorCode::Lsp, format!("malformed LSP frame: {msg}"))
            }
            TransportError::Io(msg) => ScodeError::new(ErrorCode::Lsp, msg),
        }
    }
}

/// Capped frame reader over any AsyncBufRead. Header and body
/// buffers are reused across frames (rust-string-perf: no fresh
/// allocations per frame on the hot path).
pub struct CappedLspReader<R> {
    inner: R,
    header_line: Vec<u8>,
    body: Vec<u8>,
}

impl<R> CappedLspReader<R> {
    /// Creates a reader with empty reusable buffers.
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            header_line: Vec::new(),
            body: Vec::new(),
        }
    }

    /// The body of the most recently read frame (valid until the
    /// next call to next_frame).
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Takes the body buffer, leaving an empty one behind. Hands
    /// ownership to the caller so reader tasks can parse without a
    /// copy; call next_frame_with_body to recycle the caller's
    /// buffer into the reader instead.
    pub fn take_body(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.body)
    }
}

impl<R: AsyncBufRead + Unpin> CappedLspReader<R> {
    /// Reads one frame into the caller's body buffer (swapped
    /// with the reader's own buffer, so capacity is recycled in
    /// both directions and no per-frame copy is needed).
    pub async fn next_frame_with_body(
        &mut self,
        body: &mut Vec<u8>,
    ) -> Result<Option<()>, TransportError> {
        std::mem::swap(&mut self.body, body);
        let result = self.next_frame().await;
        std::mem::swap(&mut self.body, body);
        result
    }

    /// Reads one frame into the reused body buffer. Returns
    /// Ok(None) on clean EOF at a frame boundary, Err(OversizedFrame)
    /// before allocating for an over-cap claim, and Err(Malformed)
    /// for bad headers or a missing Content-Length.
    pub async fn next_frame(&mut self) -> Result<Option<()>, TransportError> {
        let mut content_len: Option<u64> = None;
        let mut seen_any = false;
        let mut headers = 0usize;
        let mut preamble_lines = 0usize;
        let mut preamble_bytes = 0usize;
        loop {
            // H4/opt#2: bounded header reads. The line is capped
            // at MAX_HEADER_LINE_BYTES of storage however long
            // the wire line is; over-long lines are consumed
            // (discarded) to their newline, never materialised.
            let (n, truncated) = read_line_bounded(
                &mut self.inner,
                &mut self.header_line,
                MAX_HEADER_LINE_BYTES,
            )
            .await?;
            if truncated {
                return Err(TransportError::Malformed(
                    "header line exceeds cap".to_string(),
                ));
            }
            if n == 0 {
                if seen_any {
                    return Err(TransportError::Io("EOF inside frame headers".to_string()));
                }
                return Ok(None);
            }
            seen_any = true;
            let header_text = match std::str::from_utf8(&self.header_line) {
                Ok(s) => s,
                Err(_) => {
                    return Err(TransportError::Malformed(
                        "header line is not valid UTF-8".to_string(),
                    ));
                }
            };
            let line = header_text
                .strip_suffix("\r\n")
                .or_else(|| header_text.strip_suffix('\n'))
                .unwrap_or(header_text);
            if line.is_empty() {
                if headers == 0 && content_len.is_none() {
                    // Leading blank lines at a frame boundary are
                    // skipped (stdio preamble resync), but counted
                    // toward the preamble cap (H4).
                    preamble_lines += 1;
                    preamble_bytes += 1;
                    if preamble_lines > MAX_PREAMBLE_LINES || preamble_bytes > MAX_PREAMBLE_BYTES {
                        return Err(TransportError::Malformed(
                            "preamble junk exceeds cap".to_string(),
                        ));
                    }
                    continue;
                }
                break;
            }
            // Resync: a preamble glued to the first header line
            // ("...preamble... Content-Length: N") yields the
            // effective header starting at the last whitespace
            // before the colon. Junk lines before any valid
            // header are skipped the same way.
            let effective: &str = match line.split_once(':') {
                Some((name_part, _)) if name_part.contains([' ', '\t']) => {
                    let colon = match line.find(':') {
                        Some(i) => i,
                        None => 0,
                    };
                    let prefix = &line[..colon];
                    let start = prefix.rfind([' ', '\t']).map_or(0, |i| i + 1);
                    &line[start..]
                }
                _ => line,
            };
            let Some((name, value)) = effective.split_once(':') else {
                if headers == 0 && content_len.is_none() {
                    // Preamble junk: skipped, but bounded and
                    // countable (H4) so the server malformed budget
                    // stays reachable.
                    preamble_lines += 1;
                    preamble_bytes += effective.len();
                    if preamble_lines > MAX_PREAMBLE_LINES || preamble_bytes > MAX_PREAMBLE_BYTES {
                        return Err(TransportError::Malformed(
                            "preamble junk exceeds cap".to_string(),
                        ));
                    }
                    continue;
                }
                return Err(TransportError::Malformed(format!(
                    "header without colon ({} bytes)",
                    effective.len()
                )));
            };
            headers += 1;
            if headers > MAX_HEADERS {
                return Err(TransportError::Malformed(
                    "too many header lines".to_string(),
                ));
            }
            let value = value.trim();
            if name.eq_ignore_ascii_case("Content-Length") {
                let Ok(parsed) = value.parse::<u64>() else {
                    return Err(TransportError::Malformed(format!(
                        "invalid Content-Length value ({value})"
                    )));
                };
                if parsed > MAX_FRAME_BYTES as u64 {
                    return Err(TransportError::OversizedFrame { claimed: parsed });
                }
                content_len = Some(parsed);
            }
        }
        let Some(len) = content_len else {
            return Err(TransportError::Malformed(
                "missing Content-Length".to_string(),
            ));
        };
        let len_usize = match usize::try_from(len) {
            Ok(v) => v,
            Err(_) => {
                return Err(TransportError::OversizedFrame { claimed: len });
            }
        };
        self.body.clear();
        self.body.reserve(len_usize);
        let got = AsyncReadExt::take(&mut self.inner, len)
            .read_to_end(&mut self.body)
            .await?;
        if got != len_usize {
            return Err(TransportError::Io("EOF inside frame body".to_string()));
        }
        Ok(Some(()))
    }
}

/// Appends a framed payload (header + body) to out. Reuses out's
/// existing capacity. Payload lengths above the cap are still
/// encodable by the caller only for tests; production callers send
/// request/notification payloads far below the cap.
pub fn encode_frame(payload: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(b"Content-Length: ");
    let mut num_buf = [0u8; 20];
    let mut n = payload.len();
    let mut pos = num_buf.len();
    if n == 0 {
        pos -= 1;
        num_buf[pos] = b'0';
    }
    while n > 0 {
        pos -= 1;
        num_buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    match num_buf.get(pos..) {
        Some(digits) => out.extend_from_slice(digits),
        None => out.extend_from_slice(b"0"),
    }
    out.extend_from_slice(b"\r\n\r\n");
    out.extend_from_slice(payload);
}

/// Writes one framed payload to an async writer and flushes.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    payload: &[u8],
) -> Result<(), TransportError> {
    let mut framed: Vec<u8> = Vec::with_capacity(payload.len().saturating_add(32));
    encode_frame(payload, &mut framed);
    writer.write_all(&framed).await?;
    writer.flush().await?;
    Ok(())
}

/// Internal JSON-RPC error object (never part of the public API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RpcError {
    pub(crate) code: i64,
    pub(crate) message: String,
}

/// Internal incoming message. serde_json::Value appears only here.
#[derive(Debug)]
#[allow(dead_code)]
pub(crate) enum IncomingMessage {
    Response {
        wire_id: i64,
        result: Result<Vec<u8>, RpcError>,
    },
    Notification {
        method: String,
        params: Option<serde_json::Value>,
    },
    Request {
        wire_id: RpcIdValue,
        method: String,
        params: Option<serde_json::Value>,
    },
}

/// Internal JSON-RPC id (number or string).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RpcIdValue {
    Number(i64),
    Text(String),
}

/// Parses one frame body as a JSON-RPC message. Wire numbers are
/// checked (i64 range) and ids of any other shape are malformed.
pub(crate) fn parse_message(body: &[u8]) -> Result<IncomingMessage, TransportError> {
    let value: serde_json::Value = serde_json::from_slice(body)
        .map_err(|e| TransportError::Malformed(format!("invalid JSON body: {e}")))?;
    let obj = value
        .as_object()
        .ok_or_else(|| TransportError::Malformed("frame body is not an object".to_string()))?;
    let method = obj.get("method").and_then(serde_json::Value::as_str);
    let id_value = obj.get("id");
    match (method, id_value) {
        (None, Some(id)) => {
            let wire_id = match id.as_i64() {
                Some(v) => v,
                None => {
                    return Err(TransportError::Malformed(
                        "response id is not an integer".to_string(),
                    ));
                }
            };
            if let Some(err) = obj.get("error") {
                if err.is_null() {
                    // fall through to result handling below
                } else {
                    let code = match err.get("code").and_then(serde_json::Value::as_i64) {
                        Some(c) => c,
                        None => -32603,
                    };
                    let message = match err.get("message").and_then(serde_json::Value::as_str) {
                        Some(s) => s.to_string(),
                        None => "server error".to_string(),
                    };
                    return Ok(IncomingMessage::Response {
                        wire_id,
                        result: Err(RpcError { code, message }),
                    });
                }
            }
            Ok(IncomingMessage::Response {
                wire_id,
                result: Ok(body.to_vec()),
            })
        }
        (Some(m), Some(id)) => {
            let wire_id = if let Some(n) = id.as_i64() {
                RpcIdValue::Number(n)
            } else if let Some(s) = id.as_str() {
                RpcIdValue::Text(s.to_string())
            } else {
                return Err(TransportError::Malformed(
                    "request id has unsupported shape".to_string(),
                ));
            };
            Ok(IncomingMessage::Request {
                wire_id,
                method: m.to_string(),
                params: obj.get("params").cloned(),
            })
        }
        (Some(m), None) => Ok(IncomingMessage::Notification {
            method: m.to_string(),
            params: obj.get("params").cloned(),
        }),
        (None, None) => Err(TransportError::Malformed(
            "frame has neither method nor id".to_string(),
        )),
    }
}

#[derive(serde::Deserialize)]
struct ResponseHeader {
    id: Option<i64>,
    method: Option<String>,
    error: Option<ResponseHeaderError>,
}

#[derive(serde::Deserialize)]
struct ResponseHeaderError {
    code: Option<i64>,
    message: Option<String>,
}

pub(crate) fn parse_response_fast(body: &[u8]) -> Option<(i64, Result<Vec<u8>, RpcError>)> {
    let header: ResponseHeader = serde_json::from_slice(body).ok()?;
    if header.method.is_some() {
        return None;
    }
    let wire_id = header.id?;
    if let Some(error) = header.error {
        return Some((
            wire_id,
            Err(RpcError {
                code: error.code.unwrap_or(-32603),
                message: error.message.unwrap_or_else(|| "server error".to_string()),
            }),
        ));
    }
    Some((wire_id, Ok(body.to_vec())))
}

/// Builds a JSON-RPC request payload. Params stay internal.
pub(crate) fn encode_request(wire_id: i64, method: &str, params: serde_json::Value) -> Vec<u8> {
    let value = serde_json::json!({
        "jsonrpc": "2.0",
        "id": wire_id,
        "method": method,
        "params": params,
    });
    match serde_json::to_vec(&value) {
        Ok(b) => b,
        Err(_) => Vec::new(),
    }
}

/// Builds a JSON-RPC notification payload. Params stay internal.
pub(crate) fn encode_notification(method: &str, params: serde_json::Value) -> Vec<u8> {
    let value = serde_json::json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    });
    match serde_json::to_vec(&value) {
        Ok(b) => b,
        Err(_) => Vec::new(),
    }
}

#[derive(serde::Serialize)]
struct NotificationEnvelope<'a, T: serde::Serialize> {
    jsonrpc: &'a str,
    method: &'a str,
    params: &'a T,
}

pub(crate) fn encode_notification_typed<T: serde::Serialize>(method: &str, params: &T) -> Vec<u8> {
    let value = NotificationEnvelope {
        jsonrpc: "2.0",
        method,
        params,
    };
    match serde_json::to_vec(&value) {
        Ok(b) => b,
        Err(_) => Vec::new(),
    }
}

/// Builds an outgoing $/cancelRequest notification payload (ours;
/// async-lsp cancellation is incoming-only).
pub(crate) fn encode_cancel(wire_id: i64) -> Vec<u8> {
    encode_notification("$/cancelRequest", serde_json::json!({ "id": wire_id }))
}

/// Bounded pending-request registry for one server connection.
/// Registration happens before enqueue; completion, cancellation
/// and clear-all are the only ways entries leave, each resolving
/// the waiter exactly once.
pub(crate) struct ReqQueue {
    inner: Mutex<ReqQueueInner>,
}

struct ReqQueueInner {
    next_id: i64,
    pending: HashMap<i64, tokio::sync::oneshot::Sender<ScodeResult<Vec<u8>>>>,
}

impl Default for ReqQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqQueue {
    /// Creates an empty queue; wire ids start at 1.
    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(ReqQueueInner {
                next_id: 1,
                pending: HashMap::new(),
            }),
        }
    }

    /// Reserves the next wire id and registers a waiter.
    /// Checked arithmetic: exhaustion is E_INTERNAL, never a wrap
    /// into a live id.
    pub(crate) fn register(
        &self,
    ) -> ScodeResult<(i64, tokio::sync::oneshot::Receiver<ScodeResult<Vec<u8>>>)> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut guard = self.inner.lock();
        let Some(next) = guard.next_id.checked_add(1) else {
            return Err(ScodeError::internal("JSON-RPC wire id space exhausted"));
        };
        let id = guard.next_id;
        guard.next_id = next;
        guard.pending.insert(id, tx);
        Ok((id, rx))
    }

    /// Completes a pending request. Returns false when the id is
    /// unknown (already cancelled or timed out): the late response
    /// is dropped by the caller.
    pub(crate) fn complete(&self, wire_id: i64, result: Result<Vec<u8>, RpcError>) -> bool {
        let sender = self.inner.lock().pending.remove(&wire_id);
        match sender {
            Some(tx) => {
                let mapped = match result {
                    Ok(v) => Ok(v),
                    Err(e) => Err(ScodeError::new(
                        ErrorCode::Lsp,
                        format!("server error {}: {}", e.code, e.message),
                    )),
                };
                let _ = tx.send(mapped);
                true
            }
            None => false,
        }
    }

    /// Cancels a pending request: removes it and drops its sender
    /// so the waiter resolves immediately as cancelled. Returns
    /// true when a pending entry existed.
    pub(crate) fn cancel(&self, wire_id: i64) -> bool {
        self.inner.lock().pending.remove(&wire_id).is_some()
    }

    /// Number of pending (unanswered) requests.
    #[allow(dead_code)]
    pub(crate) fn len(&self) -> usize {
        self.inner.lock().pending.len()
    }

    /// Fails every pending waiter with the given error (disconnect,
    /// shutdown, stop-server paths).
    pub(crate) fn clear_all(&self, error: ScodeError) {
        let drained: Vec<_> = {
            let mut guard = self.inner.lock();
            guard.pending.drain().map(|(_, tx)| tx).collect()
        };
        for tx in drained {
            let _ = tx.send(Err(error.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn roundtrip_frame() {
        let payload = br#"{"jsonrpc":"2.0","id":1,"result":{"x":1}}"#;
        let mut framed = Vec::new();
        encode_frame(payload, &mut framed);
        let cursor = std::io::Cursor::new(framed);
        let mut reader = CappedLspReader::new(BufReader::new(cursor));
        let got = reader.next_frame().await.unwrap();
        assert!(got.is_some());
        assert_eq!(reader.body(), payload);
        let again = reader.next_frame().await.unwrap();
        assert!(again.is_none());
    }

    #[tokio::test]
    async fn oversized_rejected_before_body_read() {
        let data = b"Content-Length: 73400320\r\n\r\n{\"jsonrpc\":";
        let cursor = std::io::Cursor::new(data.to_vec());
        let mut reader = CappedLspReader::new(BufReader::new(cursor));
        let err = reader.next_frame().await.unwrap_err();
        assert_eq!(
            err,
            TransportError::OversizedFrame {
                claimed: 73_400_320
            }
        );
        assert!(reader.body().is_empty());
    }

    #[tokio::test]
    async fn missing_length_is_malformed_and_bad_length_rejected() {
        let cursor = std::io::Cursor::new(b"Content-Type: x\r\n\r\n".to_vec());
        let mut reader = CappedLspReader::new(BufReader::new(cursor));
        assert!(matches!(
            reader.next_frame().await.unwrap_err(),
            TransportError::Malformed(_)
        ));
        let cursor = std::io::Cursor::new(b"Content-Length: -5\r\n\r\n".to_vec());
        let mut reader = CappedLspReader::new(BufReader::new(cursor));
        assert!(matches!(
            reader.next_frame().await.unwrap_err(),
            TransportError::Malformed(_)
        ));
        let cursor =
            std::io::Cursor::new(b"Content-Length: 99999999999999999999999\r\n\r\n".to_vec());
        let mut reader = CappedLspReader::new(BufReader::new(cursor));
        // u64 parse overflow surfaces as malformed, never a panic.
        assert!(reader.next_frame().await.is_err());
    }

    #[test]
    fn response_fast_path_shapes() {
        let body = br#"{"jsonrpc":"2.0","id":3,"result":[1]}"#;
        let (id, result) = parse_response_fast(body).unwrap();
        assert_eq!(id, 3);
        assert_eq!(result.unwrap(), body.to_vec());
        let null_error = br#"{"jsonrpc":"2.0","id":4,"error":null,"result":2}"#;
        let (id, result) = parse_response_fast(null_error).unwrap();
        assert_eq!(id, 4);
        assert_eq!(result.unwrap(), null_error.to_vec());
        let failure = br#"{"jsonrpc":"2.0","id":5,"error":{"code":-32000,"message":"boom"}}"#;
        let (id, result) = parse_response_fast(failure).unwrap();
        assert_eq!(id, 5);
        assert_eq!(
            result.unwrap_err(),
            RpcError {
                code: -32000,
                message: "boom".to_string()
            }
        );
        assert!(parse_response_fast(br#"{"jsonrpc":"2.0","method":"x/y","params":{}}"#).is_none());
        assert!(parse_response_fast(br#"{"jsonrpc":"2.0","id":1.5,"result":null}"#).is_none());
        assert!(parse_response_fast(br#"{"jsonrpc":"2.0","id":"s","result":null}"#).is_none());
        assert!(parse_response_fast(br#"{"jsonrpc":"2.0"}"#).is_none());
        assert!(parse_response_fast(b"not json").is_none());
    }

    #[test]
    fn typed_didchange_encode_matches_legacy_value_wire() {
        let range = lsp_types::Range {
            start: lsp_types::Position {
                line: 1,
                character: 2,
            },
            end: lsp_types::Position {
                line: 1,
                character: 5,
            },
        };
        let cases: Vec<Vec<(Option<lsp_types::Range>, &str)>> = vec![
            vec![(Some(range), "inserted")],
            vec![(None, "full text")],
            vec![(Some(range), "a"), (None, "b")],
        ];
        for changes in cases {
            let legacy_changes: Vec<serde_json::Value> = changes
                .iter()
                .map(|(r, t)| {
                    let mut obj = serde_json::json!({ "text": t });
                    if let Some(range) = r
                        && let Some(map) = obj.as_object_mut()
                    {
                        map.insert(
                            "range".to_string(),
                            serde_json::to_value(range).unwrap_or(serde_json::Value::Null),
                        );
                    }
                    obj
                })
                .collect();
            let legacy = serde_json::to_vec(&serde_json::json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didChange",
                "params": {
                    "textDocument": { "uri": "file:///x.rs", "version": 7 },
                    "contentChanges": legacy_changes
                }
            }))
            .unwrap();
            let params = lsp_types::DidChangeTextDocumentParams {
                text_document: lsp_types::VersionedTextDocumentIdentifier {
                    uri: "file:///x.rs".parse().unwrap(),
                    version: 7,
                },
                content_changes: changes
                    .iter()
                    .map(|(r, t)| lsp_types::TextDocumentContentChangeEvent {
                        range: *r,
                        range_length: None,
                        text: (*t).to_string(),
                    })
                    .collect(),
            };
            let typed = encode_notification_typed("textDocument/didChange", &params);
            let typed_value: serde_json::Value = serde_json::from_slice(&typed).unwrap();
            let legacy_value: serde_json::Value = serde_json::from_slice(&legacy).unwrap();
            assert_eq!(typed_value, legacy_value);
        }
    }

    #[test]
    fn req_queue_register_complete_cancel() {
        let q = ReqQueue::new();
        let (id, rx) = q.register().unwrap();
        assert_eq!(q.len(), 1);
        let frame = br#"{"jsonrpc":"2.0","id":1,"result":1}"#.to_vec();
        assert!(q.complete(id, Ok(frame.clone())));
        assert_eq!(rx.blocking_recv().unwrap().unwrap(), frame);
        assert_eq!(q.len(), 0);
        assert!(!q.complete(id, Ok(frame)));
        let (id2, rx2) = q.register().unwrap();
        assert!(q.cancel(id2));
        assert!(rx2.blocking_recv().is_err());
    }

    #[tokio::test]
    async fn h4_preamble_junk_is_bounded() {
        let mut data: Vec<u8> = Vec::new();
        for _ in 0..5000 {
            data.extend_from_slice(b"junk line\n");
        }
        data.extend_from_slice(b"Content-Length: 2\r\n\r\n{}");
        let cursor = std::io::Cursor::new(data);
        let mut reader = CappedLspReader::new(BufReader::new(cursor));
        let r = reader.next_frame().await;
        assert!(
            matches!(&r, Err(TransportError::Malformed(_))),
            "unbounded preamble junk must surface as Malformed (countable), got {r:?}"
        );
    }

    #[tokio::test]
    async fn h4_non_utf8_header_is_malformed_not_io() {
        let data = b"\xff\xfe Content-Length: 2\r\n\r\n{}";
        let cursor = std::io::Cursor::new(data.to_vec());
        let mut reader = CappedLspReader::new(BufReader::new(cursor));
        let r = reader.next_frame().await;
        assert!(
            matches!(&r, Err(TransportError::Malformed(_))),
            "non-UTF8 header must be Malformed, got {r:?}"
        );
    }

    #[test]
    fn parse_message_shapes() {
        let m = parse_message(br#"{"jsonrpc":"2.0","id":3,"result":[1]}"#).unwrap();
        assert!(matches!(m, IncomingMessage::Response { wire_id: 3, .. }));
        let m = parse_message(br#"{"jsonrpc":"2.0","method":"x/y","params":{}}"#).unwrap();
        assert!(matches!(m, IncomingMessage::Notification { .. }));
        assert!(parse_message(br#"{"jsonrpc":"2.0"}"#).is_err());
        assert!(parse_message(b"not json").is_err());
        assert!(parse_message(br#"{"id":1.5,"result":null}"#).is_err());
    }
}
