//! `scode-ipc/v1` wire types carried in the frame header.
//!
//! Every header is one JSON object. Requests are [`Request`]; replies are [`Reply`]
//! (`{"ok":true,"result":…,"pixels":…}` or `{"error":{…}}`), both tagged with the
//! request `id` and the service generation `generation` they were issued under.

use scode_proto::ErrorCode;
use serde::{Deserialize, Serialize};

/// Operation names of `scode-ipc/v1`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    /// Open the document handed over as fd 0.
    Open,
    /// Close the current document (service may keep running).
    Close,
    /// Render a page/tile into straight RGBA8.
    Render,
    /// Cancel in-flight work of the current generation.
    Cancel,
    /// Search.
    Find,
    /// Extract text geometry.
    Text,
    /// Document outline / table of contents.
    Outline,
    /// Export (e.g. PDF → Markdown).
    Export,
    /// List entries (archives, tree, …).
    List,
    /// Extract an entry.
    Extract,
    /// Status / progress probe.
    Status,
    /// Service-specific operation name.
    Custom(String),
}

/// A request from the host to a service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// Request id, unique per service instance; replies echo it.
    pub id: u64,
    /// Service generation the request was issued under (wire key `generation`; `generation` is a Rust keyword).
    #[serde(rename = "gen")]
    pub generation: u32,
    /// Operation.
    pub op: Op,
    /// Operation parameters.
    pub params: serde_json::Value,
    /// Cancellation scope, if any: a `cancel` carrying the same `scope` cancels this request
    /// while it is queued or running without a generation bump (`child::CancelHook::cancel_scope`);
    /// absent, only a generation bump cancels it. Absent from the wire when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl Request {
    /// Builds a request without a scope.
    pub fn new(id: u64, generation: u32, op: Op, params: serde_json::Value) -> Self {
        Self {
            id,
            generation,
            op,
            params,
            scope: None,
        }
    }

    /// Builds a request under the cancellation `scope`.
    pub fn scoped(
        id: u64,
        generation: u32,
        op: Op,
        params: serde_json::Value,
        scope: impl Into<String>,
    ) -> Self {
        Self {
            scope: Some(scope.into()),
            ..Self::new(id, generation, op, params)
        }
    }
}

/// Wire error: the stable `E_*` code plus message and optional detail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireError {
    /// Stable error code (`E_IO`, `E_PARSE`, …).
    pub code: ErrorCode,
    /// Human-readable summary.
    pub message: String,
    /// Optional longer detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Longest error message a reply carries, in bytes; a longer one is cut to this length.
pub const MAX_ERROR_MESSAGE: usize = 4096;
/// Longest error detail a reply carries, in bytes; a longer one is cut to this length.
pub const MAX_ERROR_DETAIL: usize = 16 * 1024;

impl WireError {
    /// Cuts `message` to [`MAX_ERROR_MESSAGE`] and `detail` to [`MAX_ERROR_DETAIL`] bytes
    /// (on character boundaries), keeping the code: an unbounded error text could never fit
    /// the 64 KiB header.
    #[must_use]
    pub fn capped(self) -> Self {
        Self {
            message: cut(self.message, MAX_ERROR_MESSAGE),
            detail: self.detail.map(|detail| cut(detail, MAX_ERROR_DETAIL)),
            ..self
        }
    }
}

fn cut(mut text: String, max: usize) -> String {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

impl WireError {
    /// Builds a wire error from a [`scode_proto::ScodeError`].
    #[must_use]
    pub fn from_scode(error: &scode_proto::ScodeError) -> Self {
        Self {
            code: error.code,
            message: error.message.clone(),
            detail: error.detail.clone(),
        }
    }

    /// Builds a wire error from parts.
    pub fn new(code: ErrorCode, message: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail,
        }
    }

    /// Converts back to a [`scode_proto::ScodeError`].
    #[must_use]
    pub fn to_scode(&self) -> scode_proto::ScodeError {
        let mut error = scode_proto::ScodeError::new(self.code, self.message.clone());
        error.detail = self.detail.clone();
        error
    }
}

impl From<scode_proto::ScodeError> for WireError {
    fn from(error: scode_proto::ScodeError) -> Self {
        Self::from_scode(&error)
    }
}

/// Dimensions of an inline pixel payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PixelHeader {
    /// Width in pixels (`> 0`).
    pub w: u32,
    /// Height in pixels (`> 0`).
    pub h: u32,
}

/// Reference to a sealed shared-memory slot passed as an fd over the same socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShmSlot {
    /// Slot number (service-defined, monotonic per service).
    pub slot: u64,
    /// Byte length of the slot (`w * h * 4`).
    pub len: u64,
}

/// Where the pixels of an `ok` reply live.
///
/// Alpha contract for both variants: **straight (non-premultiplied) RGBA8** rendered onto an
/// opaque page background, 4 bytes per pixel, row-major, top-down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PixelSource {
    /// Raw straight-RGBA8 bytes are the frame payload; the codec enforces
    /// `w > 0 && h > 0 && w * h * 4 == payload_len` on write and read.
    Inline(PixelHeader),
    /// Payload is empty; the pixels are in a sealed memfd whose fd arrives with this frame
    /// via `SCM_RIGHTS`.
    Shm(ShmSlot),
}

/// Successful reply body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyOk {
    /// Operation result as JSON.
    pub result: serde_json::Value,
    /// Pixel source, if the operation produced pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixels: Option<PixelSource>,
}

/// Successful reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyOkFrame {
    /// Echoed request id.
    pub id: u64,
    /// Generation the service answered under (wire key `generation`).
    #[serde(rename = "gen")]
    pub generation: u32,
    /// Always `true`.
    pub ok: bool,
    /// Result JSON.
    pub result: serde_json::Value,
    /// Pixel source, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixels: Option<PixelSource>,
}

/// Error reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyErrFrame {
    /// Echoed request id.
    pub id: u64,
    /// Generation the service answered under (wire key `generation`).
    #[serde(rename = "gen")]
    pub generation: u32,
    /// Always `false`.
    pub ok: bool,
    /// Structured error.
    pub error: WireError,
}

/// A reply from a service. Parsing is strict about `ok`: `true` means an ok reply without an
/// `error` object, `false` an error reply; anything else is refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Reply {
    /// Success.
    Ok(ReplyOkFrame),
    /// Failure.
    Err(ReplyErrFrame),
}

impl<'de> Deserialize<'de> for Reply {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let header = serde_json::Value::deserialize(deserializer)?;
        Self::from_header(&header).map_err(serde::de::Error::custom)
    }
}

/// Reply plus the raw pixel bytes and any fds that arrived with the frame.
#[derive(Debug)]
pub struct Delivered {
    /// Decoded reply header.
    pub reply: Reply,
    /// Inline RGBA8 payload (empty for non-pixel and `shm` replies).
    pub pixels: Vec<u8>,
    /// fds passed with the frame (the sealed memfd for `shm` replies).
    pub fds: Vec<std::os::fd::OwnedFd>,
    /// Wall time the service took for this reply.
    pub elapsed: std::time::Duration,
}

impl Delivered {
    /// Inline pixel header, if this is an inline pixel reply.
    #[must_use]
    pub fn pixel_header(&self) -> Option<PixelHeader> {
        match &self.reply {
            Reply::Ok(ReplyOkFrame {
                pixels: Some(PixelSource::Inline(header)),
                ..
            }) => Some(*header),
            _ => None,
        }
    }
}

impl Reply {
    /// Request id the reply answers.
    #[must_use]
    pub const fn id(&self) -> u64 {
        match self {
            Reply::Ok(frame) => frame.id,
            Reply::Err(frame) => frame.id,
        }
    }

    /// Generation the reply was produced under.
    #[must_use]
    pub const fn generation(&self) -> u32 {
        match self {
            Reply::Ok(frame) => frame.generation,
            Reply::Err(frame) => frame.generation,
        }
    }

    /// Builds a success reply.
    pub fn ok(
        id: u64,
        generation: u32,
        result: serde_json::Value,
        pixels: Option<PixelSource>,
    ) -> Self {
        Self::Ok(ReplyOkFrame {
            id,
            generation,
            ok: true,
            result,
            pixels,
        })
    }

    /// Builds an error reply.
    pub fn error(id: u64, generation: u32, error: impl Into<WireError>) -> Self {
        Self::Err(ReplyErrFrame {
            id,
            generation,
            ok: false,
            error: error.into(),
        })
    }

    /// Serializes the reply into a header value.
    #[must_use]
    pub fn to_header(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or_else(|error| {
            serde_json::json!({
                "id": self.id(),
                "gen": self.generation(),
                "ok": false,
                "error": WireError::new(ErrorCode::Internal, format!("reply not serializable: {error}"), None),
            })
        })
    }

    /// Parses a header value as a reply: `ok: true` must carry a `result` and no `error`,
    /// `ok: false` must carry an `error` (a stray `result` is ignored, the error wins).
    pub fn from_header(header: &serde_json::Value) -> Result<Self, String> {
        let ok = header
            .get("ok")
            .and_then(serde_json::Value::as_bool)
            .ok_or("reply must carry ok: true or false")?;
        match ok {
            true if header.get("error").is_none() => {
                serde_json::from_value::<ReplyOkFrame>(header.clone())
                    .map(Self::Ok)
                    .map_err(|error| format!("reply header: {error}"))
            }
            false => serde_json::from_value::<ReplyErrFrame>(header.clone())
                .map(Self::Err)
                .map_err(|error| format!("reply header: {error}")),
            true => Err("ok: true with an error object".into()),
        }
    }
}

/// Header of the notice a service writes just before it starts a request: `{"id", "gen",
/// "started": true}`. The host starts the request deadline when it arrives, so time spent
/// queued behind earlier requests of the same service is not counted; without the notice the
/// deadline counts from the write.
#[must_use]
pub fn started_notice(id: u64, generation: u32) -> serde_json::Value {
    serde_json::json!({ "id": id, "gen": generation, "started": true })
}

/// `Some((id, generation))` when `header` is a [`started_notice`].
#[must_use]
pub fn as_started_notice(header: &serde_json::Value) -> Option<(u64, u32)> {
    if header.get("started").and_then(serde_json::Value::as_bool) != Some(true) {
        return None;
    }
    let id = header.get("id").and_then(serde_json::Value::as_u64)?;
    let generation = header.get("gen").and_then(serde_json::Value::as_u64)?;
    Some((id, generation as u32))
}

/// A frame of the reply stream that is not a reply to any request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    /// The service started the request `id` of `generation` ([`started_notice`]).
    Started {
        /// Request about to be dispatched.
        id: u64,
        /// Generation it was issued under.
        generation: u32,
    },
    /// The service spawned the process group `pgid` (its leader's pid): the host kills it
    /// wherever it kills the service ([`pgid_notice`]).
    Pgid(u32),
    /// The process group `pgid` is gone; the host forgets it ([`pgid_clear_notice`]).
    PgidClear(u32),
}

/// Header of the notice that hands process group `pgid` to the host:
/// `{"notice":"pgid","pgid":<u32>}`.
#[must_use]
pub fn pgid_notice(pgid: u32) -> serde_json::Value {
    serde_json::json!({ "notice": "pgid", "pgid": pgid })
}

/// Header of the notice that retires process group `pgid`:
/// `{"notice":"pgid_clear","pgid":<u32>}`.
#[must_use]
pub fn pgid_clear_notice(pgid: u32) -> serde_json::Value {
    serde_json::json!({ "notice": "pgid_clear", "pgid": pgid })
}

/// Classifies a frame of the reply stream that is a [`Notice`] rather than a reply: a
/// `started` notice, or a `pgid`/`pgid_clear` notice whose `pgid` is a `u32`. Anything else
/// is left to the reply parser.
#[must_use]
pub fn as_notice(header: &serde_json::Value) -> Option<Notice> {
    if let Some((id, generation)) = as_started_notice(header) {
        return Some(Notice::Started { id, generation });
    }
    let pgid = u32::try_from(header.get("pgid").and_then(serde_json::Value::as_u64)?).ok()?;
    match header.get("notice").and_then(serde_json::Value::as_str)? {
        "pgid" => Some(Notice::Pgid(pgid)),
        "pgid_clear" => Some(Notice::PgidClear(pgid)),
        _ => None,
    }
}

/// Checks the pixel contract of a header against the payload length.
///
/// For any header whose `pixels` is `inline`: `w > 0 && h > 0 && (w as u64) * (h as u64) * 4 ==
/// payload_len as u64` (checked u64 math). For `shm`: `payload_len == 0`. The message on
/// mismatch is exactly `pixel length mismatch`.
pub fn check_pixel_contract(header: &serde_json::Value, payload_len: u32) -> Result<(), String> {
    let Some(pixels) = header.get("pixels") else {
        return Ok(());
    };
    if pixels.is_null() {
        return Ok(());
    }
    let Some(pixels) = pixels.as_object() else {
        return Err("pixel length mismatch".into());
    };
    if let Some(shm) = pixels.get("shm") {
        let len = shm.get("len").and_then(serde_json::Value::as_u64);
        if payload_len != 0 || len == Some(0) {
            return Err("pixel length mismatch".into());
        }
        return Ok(());
    }
    let Some(inline) = pixels.get("inline").and_then(serde_json::Value::as_object) else {
        return Err("pixel length mismatch".into());
    };
    let w = inline.get("w").and_then(serde_json::Value::as_u64);
    let h = inline.get("h").and_then(serde_json::Value::as_u64);
    let (Some(w), Some(h)) = (w, h) else {
        return Err("pixel length mismatch".into());
    };
    if w == 0
        || h == 0
        || w.checked_mul(h).and_then(|px| px.checked_mul(4)) != Some(u64::from(payload_len))
    {
        return Err("pixel length mismatch".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_serializes_to_lower_case_names() {
        assert_eq!(serde_json::to_value(Op::Open).unwrap(), "open");
        assert_eq!(
            serde_json::to_value(Op::Custom("pdf.exportMarkdown".into())).unwrap(),
            serde_json::json!({"custom": "pdf.exportMarkdown"})
        );
        assert_eq!(
            serde_json::from_value::<Op>(serde_json::json!({"custom": "x"})).unwrap(),
            Op::Custom("x".into())
        );
    }

    #[test]
    fn request_round_trip() {
        let request = Request::new(3, 1, Op::Render, serde_json::json!({"page": 2}));
        let text = serde_json::to_string(&request).unwrap();
        assert_eq!(
            text,
            r#"{"id":3,"gen":1,"op":"render","params":{"page":2}}"#
        );
        assert_eq!(serde_json::from_str::<Request>(&text).unwrap(), request);
    }

    #[test]
    fn scoped_request_carries_its_scope_and_the_plain_one_stays_as_before() {
        let plain = Request::new(3, 1, Op::Render, serde_json::json!({"page": 2}));
        assert_eq!(plain.scope, None);
        assert!(!serde_json::to_string(&plain).unwrap().contains("scope"));
        let scoped = Request::scoped(4, 1, Op::Find, serde_json::json!({"q": "x"}), "search");
        let scoped_json =
            serde_json::json!({"id":4,"gen":1,"op":"find","params":{"q":"x"},"scope":"search"});
        assert_eq!(serde_json::to_value(&scoped).unwrap(), scoped_json);
        assert_eq!(
            serde_json::from_value::<Request>(scoped_json).unwrap(),
            scoped
        );
        assert!(
            serde_json::from_value::<Request>(
                serde_json::json!({"id":4,"gen":1,"op":"find","params":{},"scope":7})
            )
            .is_err(),
            "a non-string scope must be refused"
        );
    }

    #[test]
    fn reply_shapes() {
        let ok = Reply::ok(1, 0, serde_json::json!({"pageCount": 3}), None);
        assert_eq!(
            serde_json::to_value(&ok).unwrap(),
            serde_json::json!({"id":1,"gen":0,"ok":true,"result":{"pageCount":3}})
        );
        let err = Reply::error(
            2,
            0,
            WireError::new(
                ErrorCode::Cancelled,
                "deadline",
                Some("deadline:300".into()),
            ),
        );
        assert_eq!(
            serde_json::to_value(&err).unwrap(),
            serde_json::json!({"id":2,"gen":0,"ok":false,"error":{"code":"E_CANCELLED","message":"deadline","detail":"deadline:300"}})
        );
        assert_eq!(Reply::from_header(&ok.to_header()).unwrap(), ok);
        assert_eq!(Reply::from_header(&err.to_header()).unwrap(), err);
    }

    #[test]
    fn ok_false_with_a_result_is_an_error_reply() {
        let header = serde_json::json!({
            "id": 1, "gen": 0, "ok": false,
            "result": {"pages": 1},
            "error": {"code": "E_PARSE", "message": "m"}
        });
        let reply = Reply::from_header(&header).unwrap();
        assert!(
            matches!(&reply, Reply::Err(frame) if frame.error.code == ErrorCode::Parse),
            "ok:false parsed as success: {reply:?}"
        );
        assert!(
            Reply::from_header(&serde_json::json!({"id": 1, "gen": 0, "ok": true, "result": {}, "error": {"code": "E_IO", "message": "m"}}))
                .is_err(),
            "ok:true with an error must not parse"
        );
        assert!(
            Reply::from_header(&serde_json::json!({"id": 1, "gen": 0, "ok": "yes"})).is_err(),
            "a non-boolean ok must not parse"
        );
    }

    #[test]
    fn capped_cuts_on_character_boundaries() {
        let error = WireError::new(
            ErrorCode::Io,
            "é".repeat(3000),
            Some("x".repeat(16 * 1024 + 3)),
        )
        .capped();
        assert_eq!(error.message.len(), 4096);
        assert_eq!(error.message.chars().count(), 2048);
        assert_eq!(error.detail.as_deref().map(str::len), Some(16 * 1024));
        let short = WireError::new(ErrorCode::Io, "m", None);
        assert_eq!(short.clone().capped(), short);
    }

    #[test]
    fn notices_are_classified_and_other_frames_are_not() {
        assert_eq!(
            as_notice(&started_notice(7, 2)),
            Some(Notice::Started {
                id: 7,
                generation: 2
            })
        );
        assert_eq!(
            pgid_notice(4242),
            serde_json::json!({"notice":"pgid","pgid":4242})
        );
        assert_eq!(as_notice(&pgid_notice(4242)), Some(Notice::Pgid(4242)));
        assert_eq!(
            pgid_clear_notice(4242),
            serde_json::json!({"notice":"pgid_clear","pgid":4242})
        );
        assert_eq!(
            as_notice(&pgid_clear_notice(4242)),
            Some(Notice::PgidClear(4242))
        );
        for other in [
            serde_json::json!({"notice":"pgid"}),
            serde_json::json!({"notice":"pgid","pgid":"4"}),
            serde_json::json!({"notice":"pgid","pgid":-1}),
            serde_json::json!({"notice":"pgid","pgid":u64::from(u32::MAX) + 1}),
            serde_json::json!({"notice":"other","pgid":4}),
            serde_json::json!({"pgid":4}),
            Reply::ok(1, 0, serde_json::json!({}), None).to_header(),
        ] {
            assert_eq!(as_notice(&other), None, "{other}");
        }
    }

    #[test]
    fn pixel_contract_enforced_both_directions() {
        let inline =
            |w, h| serde_json::json!({"id": 1, "ok": true, "pixels": {"inline": {"w": w, "h": h}}});
        assert_eq!(check_pixel_contract(&inline(2, 2), 16), Ok(()));
        assert_eq!(
            check_pixel_contract(&inline(2, 2), 15),
            Err("pixel length mismatch".into())
        );
        assert_eq!(
            check_pixel_contract(&inline(0, 2), 0),
            Err("pixel length mismatch".into())
        );
        assert_eq!(
            check_pixel_contract(&inline(u32::MAX as u64, u32::MAX as u64), u32::MAX),
            Err("pixel length mismatch".into())
        );
        let shm =
            serde_json::json!({"id": 1, "ok": true, "pixels": {"shm": {"slot": 1, "len": 16}}});
        assert_eq!(check_pixel_contract(&shm, 0), Ok(()));
        assert_eq!(
            check_pixel_contract(&shm, 16),
            Err("pixel length mismatch".into())
        );
        let plain = serde_json::json!({"id": 1, "ok": true, "pixels": null});
        assert_eq!(check_pixel_contract(&plain, 0), Ok(()));
    }
}
