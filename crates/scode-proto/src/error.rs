//! Stable error codes and the `ScodeError` type returned by core APIs.
//!
//! Codes are the 11 stable codes of `docs/prd/030-architecture.md` §7
//! **plus `E_TIMEOUT`**, owner decision D10e 2026-12-23; PRD amendment
//! pending. They serialize to exactly those strings (`E_IO`, `E_PARSE`, …)
//! so the wire/JSON form matches the PRD table verbatim.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Stable, machine-readable error code (`docs/prd/030-architecture.md` §7).
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum ErrorCode {
    /// `E_IO` — underlying I/O failure (read, write, watcher, …).
    #[serde(rename = "E_IO")]
    Io,
    /// `E_NOT_FOUND` — the requested file/document/resource does not exist.
    #[serde(rename = "E_NOT_FOUND")]
    NotFound,
    /// `E_CONFLICT` — stale revision, conflicting edit, or concurrent change.
    #[serde(rename = "E_CONFLICT")]
    Conflict,
    /// `E_ENCODING` — text could not be decoded/encoded as required.
    #[serde(rename = "E_ENCODING")]
    Encoding,
    /// `E_LSP` — language-server failure (transport, protocol, server error).
    #[serde(rename = "E_LSP")]
    Lsp,
    /// `E_LSP_TIMEOUT` — a language-server request exceeded its deadline.
    #[serde(rename = "E_LSP_TIMEOUT")]
    LspTimeout,
    /// `E_PARSE` — malformed input, invalid range/config, or parse failure.
    #[serde(rename = "E_PARSE")]
    Parse,
    /// `E_CANCELLED` — the operation was cancelled by its caller.
    #[serde(rename = "E_CANCELLED")]
    Cancelled,
    /// `E_PERMISSION` — the operation is not permitted (read-only, ACL, trust).
    #[serde(rename = "E_PERMISSION")]
    Permission,
    /// `E_UNSUPPORTED` — the operation/feature is not supported here.
    #[serde(rename = "E_UNSUPPORTED")]
    Unsupported,
    /// `E_INTERNAL` — internal invariant failure or caught panic.
    #[default]
    #[serde(rename = "E_INTERNAL")]
    Internal,
    /// `E_TIMEOUT` — a wall-clock deadline elapsed (service request, agent
    /// handshake, extension epoch); distinct from `E_CANCELLED` (caller
    /// cancelled) and `E_LSP_TIMEOUT`.
    #[serde(rename = "E_TIMEOUT")]
    Timeout,
}

impl ErrorCode {
    /// All 12 stable error codes: the 11 of PRD 030 §7 in order, then `E_TIMEOUT`.
    pub const ALL: [Self; 12] = [
        Self::Io,
        Self::NotFound,
        Self::Conflict,
        Self::Encoding,
        Self::Lsp,
        Self::LspTimeout,
        Self::Parse,
        Self::Cancelled,
        Self::Permission,
        Self::Unsupported,
        Self::Internal,
        Self::Timeout,
    ];

    /// Returns the stable wire string, e.g. `E_PARSE`.
    #[must_use]
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Io => "E_IO",
            Self::NotFound => "E_NOT_FOUND",
            Self::Conflict => "E_CONFLICT",
            Self::Encoding => "E_ENCODING",
            Self::Lsp => "E_LSP",
            Self::LspTimeout => "E_LSP_TIMEOUT",
            Self::Parse => "E_PARSE",
            Self::Cancelled => "E_CANCELLED",
            Self::Permission => "E_PERMISSION",
            Self::Unsupported => "E_UNSUPPORTED",
            Self::Internal => "E_INTERNAL",
            Self::Timeout => "E_TIMEOUT",
        }
    }

    /// Parses a stable code (`E_IO`) or a variant name (`Io`, `io`,
    /// `not_found`, …). Returns `None` for anything else.
    #[must_use]
    pub fn from_code_str(value: &str) -> Option<Self> {
        // Fast path: exact stable codes.
        for code in Self::ALL {
            if code.as_str() == value {
                return Some(code);
            }
        }
        // Lenient path: case-insensitive variant names, with or
        // without the `E_` prefix / underscores. Allocation-free:
        // `eq_ignore_ascii_case` compares in place.
        let normalized = value
            .strip_prefix("e_")
            .or_else(|| value.strip_prefix("E_"))
            .unwrap_or(value);
        if normalized.eq_ignore_ascii_case("io") {
            Some(Self::Io)
        } else if normalized.eq_ignore_ascii_case("notfound")
            || normalized.eq_ignore_ascii_case("not_found")
        {
            Some(Self::NotFound)
        } else if normalized.eq_ignore_ascii_case("conflict") {
            Some(Self::Conflict)
        } else if normalized.eq_ignore_ascii_case("encoding") {
            Some(Self::Encoding)
        } else if normalized.eq_ignore_ascii_case("lsp") {
            Some(Self::Lsp)
        } else if normalized.eq_ignore_ascii_case("lsptimeout")
            || normalized.eq_ignore_ascii_case("lsp_timeout")
        {
            Some(Self::LspTimeout)
        } else if normalized.eq_ignore_ascii_case("parse") {
            Some(Self::Parse)
        } else if normalized.eq_ignore_ascii_case("cancelled") {
            Some(Self::Cancelled)
        } else if normalized.eq_ignore_ascii_case("permission") {
            Some(Self::Permission)
        } else if normalized.eq_ignore_ascii_case("unsupported") {
            Some(Self::Unsupported)
        } else if normalized.eq_ignore_ascii_case("internal") {
            Some(Self::Internal)
        } else if normalized.eq_ignore_ascii_case("timeout") {
            Some(Self::Timeout)
        } else {
            None
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ErrorCode {
    type Err = ScodeError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::from_code_str(value).ok_or_else(|| {
            ScodeError::new(ErrorCode::Parse, format!("unknown error code: {value:?}"))
        })
    }
}

/// Error returned by scode core APIs (`docs/prd/030-architecture.md` §7).
///
/// Every error has a stable `code`, a human-readable `message`, an
/// optional `detail`, a `retryable` flag and an optional `source_id`
/// (server id, path, …). The field serializes as `"source"` in JSON
/// to match §7 without colliding with `std::error::Error::source`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ScodeError {
    /// Stable machine-readable error code.
    pub code: ErrorCode,
    /// Human-readable summary of what went wrong.
    pub message: String,
    /// Optional longer detail (path, server response, offsets, …).
    pub detail: Option<String>,
    /// Whether retrying the same operation may succeed.
    #[serde(default)]
    pub retryable: bool,
    /// Optional origin identifier (LSP server id, path, crate, …).
    #[serde(rename = "source", default)]
    pub source_id: Option<String>,
}

impl ScodeError {
    /// Creates an error with no detail, not retryable, and no source.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
            retryable: false,
            source_id: None,
        }
    }

    /// Replaces the message, keeping the code and other fields.
    #[must_use]
    #[inline]
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = message.into();
        self
    }

    /// Attaches optional detail text.
    #[must_use]
    #[inline]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Sets whether the failed operation may be retried.
    #[must_use]
    #[inline]
    pub const fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    /// Attaches the origin identifier (serialized as `"source"`).
    #[must_use]
    #[inline]
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source_id = Some(source.into());
        self
    }

    /// Builds an `E_PARSE` error for a malformed/inverted range.
    #[cold]
    pub fn invalid_range(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Parse, message)
    }

    /// Builds an `E_PARSE` error for a range outside its document.
    ///
    /// There is no dedicated out-of-bounds code among the stable
    /// codes; range validation failures are `E_PARSE`.
    #[cold]
    pub fn out_of_bounds(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Parse, message)
    }

    /// Builds an `E_CONFLICT` error (stale revision, conflicting edit).
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Conflict, message)
    }

    /// Builds the standard `E_CANCELLED` error.
    #[must_use]
    pub fn cancelled() -> Self {
        Self::new(ErrorCode::Cancelled, "cancelled")
    }

    /// Builds an `E_INTERNAL` error from a diagnostic message.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }
}

impl From<std::io::Error> for ScodeError {
    fn from(error: std::io::Error) -> Self {
        use std::io::ErrorKind;
        let (code, retryable) = match error.kind() {
            ErrorKind::NotFound => (ErrorCode::NotFound, false),
            ErrorKind::PermissionDenied => (ErrorCode::Permission, false),
            ErrorKind::InvalidInput | ErrorKind::InvalidData => (ErrorCode::Encoding, false),
            ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted => {
                (ErrorCode::Io, true)
            }
            _ => (ErrorCode::Io, false),
        };
        Self::new(code, error.to_string()).with_retryable(retryable)
    }
}

/// Result alias for operations that fail with [`ScodeError`].
pub type ScodeResult<T> = Result<T, ScodeError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_code_as_str_matches_all_12_stable_codes() {
        let expected = [
            (ErrorCode::Io, "E_IO"),
            (ErrorCode::NotFound, "E_NOT_FOUND"),
            (ErrorCode::Conflict, "E_CONFLICT"),
            (ErrorCode::Encoding, "E_ENCODING"),
            (ErrorCode::Lsp, "E_LSP"),
            (ErrorCode::LspTimeout, "E_LSP_TIMEOUT"),
            (ErrorCode::Parse, "E_PARSE"),
            (ErrorCode::Cancelled, "E_CANCELLED"),
            (ErrorCode::Permission, "E_PERMISSION"),
            (ErrorCode::Unsupported, "E_UNSUPPORTED"),
            (ErrorCode::Internal, "E_INTERNAL"),
            (ErrorCode::Timeout, "E_TIMEOUT"),
        ];
        assert_eq!(ErrorCode::ALL.len(), 12);
        for (code, text) in expected {
            assert_eq!(code.as_str(), text);
            assert_eq!(code.to_string(), text);
            assert_eq!(ErrorCode::from_code_str(text), Some(code));
        }
    }

    #[test]
    fn error_code_from_str_lenient_names_and_rejects_unknown() {
        assert_eq!(
            "E_LSP_TIMEOUT".parse::<ErrorCode>().unwrap(),
            ErrorCode::LspTimeout
        );
        assert_eq!("Io".parse::<ErrorCode>().unwrap(), ErrorCode::Io);
        assert_eq!("timeout".parse::<ErrorCode>().unwrap(), ErrorCode::Timeout);
        assert_eq!(
            "E_TIMEOUT".parse::<ErrorCode>().unwrap(),
            ErrorCode::Timeout
        );
        assert_eq!(
            ErrorCode::from_code_str("Timeout"),
            Some(ErrorCode::Timeout)
        );
        assert_eq!(
            "not_found".parse::<ErrorCode>().unwrap(),
            ErrorCode::NotFound
        );
        let err = "E_BOGUS".parse::<ErrorCode>().unwrap_err();
        assert_eq!(err.code, ErrorCode::Parse);
        assert_eq!(ErrorCode::from_code_str(""), None);
    }

    #[test]
    fn error_code_serializes_to_stable_string() {
        assert_eq!(
            serde_json::to_string(&ErrorCode::Parse).unwrap(),
            "\"E_PARSE\""
        );
        assert_eq!(
            serde_json::from_str::<ErrorCode>("\"E_NOT_FOUND\"").unwrap(),
            ErrorCode::NotFound
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::Timeout).unwrap(),
            "\"E_TIMEOUT\""
        );
        assert_eq!(
            serde_json::from_str::<ErrorCode>("\"E_TIMEOUT\"").unwrap(),
            ErrorCode::Timeout
        );
    }

    #[test]
    fn constructors_and_builders() {
        let err = ScodeError::new(ErrorCode::Io, "disk full")
            .with_detail("/tmp/x.rs: enospc")
            .with_retryable(true)
            .with_source("workspace");
        assert_eq!(err.code, ErrorCode::Io);
        assert_eq!(err.message, "disk full");
        assert_eq!(err.detail.as_deref(), Some("/tmp/x.rs: enospc"));
        assert!(err.retryable);
        assert_eq!(err.source_id.as_deref(), Some("workspace"));

        assert_eq!(ScodeError::invalid_range("bad").code, ErrorCode::Parse);
        assert_eq!(ScodeError::out_of_bounds("bad").code, ErrorCode::Parse);
        assert_eq!(ScodeError::conflict("stale").code, ErrorCode::Conflict);
        assert_eq!(ScodeError::internal("bug").code, ErrorCode::Internal);
        let cancelled = ScodeError::cancelled();
        assert_eq!(cancelled.code, ErrorCode::Cancelled);
        assert_eq!(cancelled.message, "cancelled");
        assert!(!cancelled.retryable);
    }

    #[test]
    fn display_includes_code_and_message() {
        let err = ScodeError::invalid_range("start > end");
        assert_eq!(err.to_string(), "E_PARSE: start > end");
        // Usable as a std error.
        let dyn_err: &dyn std::error::Error = &err;
        assert_eq!(dyn_err.to_string(), "E_PARSE: start > end");
    }

    #[test]
    fn json_round_trip_uses_source_key() {
        let err = ScodeError::new(ErrorCode::LspTimeout, "slow")
            .with_detail("rust-analyzer did not answer")
            .with_retryable(true)
            .with_source("rust-analyzer");
        let json = serde_json::to_string(&err).unwrap();
        assert!(json.contains("\"E_LSP_TIMEOUT\""), "{json}");
        assert!(json.contains("\"source\":\"rust-analyzer\""), "{json}");
        assert!(!json.contains("source_id"), "{json}");
        let back: ScodeError = serde_json::from_str(&json).unwrap();
        assert_eq!(back, err);
        // Minimal JSON (no optional detail/source keys) also parses.
        let minimal: ScodeError = serde_json::from_str(r#"{"code":"E_IO","message":"x"}"#).unwrap();
        assert_eq!(minimal.detail, None);
        assert_eq!(minimal.source_id, None);
        assert!(!minimal.retryable);
    }

    #[test]
    fn io_error_maps_to_stable_codes() {
        let not_found = ScodeError::from(std::io::Error::new(std::io::ErrorKind::NotFound, "gone"));
        assert_eq!(not_found.code, ErrorCode::NotFound);
        let denied = ScodeError::from(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "no",
        ));
        assert_eq!(denied.code, ErrorCode::Permission);
        let timeout = ScodeError::from(std::io::Error::new(std::io::ErrorKind::TimedOut, "slow"));
        assert_eq!(timeout.code, ErrorCode::Io);
        assert!(timeout.retryable);
    }
}
