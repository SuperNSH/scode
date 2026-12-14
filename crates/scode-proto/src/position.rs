//! Text coordinates: byte offsets, UTF-16 offsets, ranges and lines.
//!
//! Ranges are half-open `[start, end)` in their coordinate space,
//! matching Rust ranges and LSP positions. Validation never panics,
//! including on `u32::MAX`, inverted ranges and out-of-bounds ends;
//! failures are reported as `E_PARSE` (see [`crate::ScodeError`]).

use crate::error::{ErrorCode, ScodeError, ScodeResult};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// `{what} start {start} > end {end}` as `E_PARSE` (cold error path).
#[cold]
fn inverted_range_err(what: &str, start: u32, end: u32) -> ScodeError {
    ScodeError::invalid_range(format!("{what} start {start} > end {end}"))
}

/// `{what} end {end} exceeds document length {doc_len}` (cold).
#[cold]
fn out_of_bounds_range_err(what: &str, end: u32, doc_len: u32) -> ScodeError {
    ScodeError::out_of_bounds(format!(
        "{what} end {end} exceeds document length {doc_len}"
    ))
}

/// Inverted line/column range as `E_PARSE` (cold error path).
#[cold]
fn linecol_range_err(start: LineCol, end: LineCol) -> ScodeError {
    ScodeError::invalid_range(format!("linecol range end {end:?} < start {start:?}"))
}

/// A byte offset into a document's UTF-8 encoding.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct ByteOffset(
    /// Underlying byte offset.
    pub u32,
);

impl ByteOffset {
    /// Creates a byte offset from its underlying value.
    #[must_use]
    #[inline]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// Returns the underlying byte offset.
    #[must_use]
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

impl From<u32> for ByteOffset {
    fn from(value: u32) -> Self {
        Self(value)
    }
}

/// A UTF-16 code-unit offset into a document (LSP/`Editor` coordinates).
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Utf16Offset(
    /// Underlying UTF-16 code-unit offset.
    pub u32,
);

impl Utf16Offset {
    /// Creates a UTF-16 offset from its underlying value.
    #[must_use]
    #[inline]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// Returns the underlying UTF-16 offset.
    #[must_use]
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

impl From<u32> for Utf16Offset {
    fn from(value: u32) -> Self {
        Self(value)
    }
}

/// Half-open byte range `[start, end)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ByteRange {
    /// Start byte offset (inclusive).
    pub start: u32,
    /// End byte offset (exclusive).
    pub end: u32,
}

impl ByteRange {
    /// Creates a range, rejecting `start > end` with `E_PARSE`.
    pub fn new(start: u32, end: u32) -> ScodeResult<Self> {
        if start > end {
            return Err(inverted_range_err("byte range", start, end));
        }
        Ok(Self { start, end })
    }

    /// Creates a range without checking the order.
    ///
    /// The caller must guarantee `start <= end` (debug-checked).
    /// Prefer [`from_unordered`](Self::from_unordered) when the
    /// order is not already known.
    #[must_use]
    #[inline]
    pub const fn new_unchecked_ordered(start: u32, end: u32) -> Self {
        debug_assert!(
            start <= end,
            "ByteRange::new_unchecked_ordered requires start <= end"
        );
        Self { start, end }
    }

    /// Creates a range from two offsets in either order.
    #[must_use]
    #[inline]
    pub const fn from_unordered(a: u32, b: u32) -> Self {
        if a <= b {
            Self { start: a, end: b }
        } else {
            Self { start: b, end: a }
        }
    }

    /// Number of bytes covered; `0` for an inverted range.
    #[must_use]
    #[inline]
    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// Whether the range covers nothing (`len() == 0`).
    #[must_use]
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Whether `offset` is in `[start, end)`.
    #[must_use]
    #[inline]
    pub const fn contains(self, offset: u32) -> bool {
        offset >= self.start && offset < self.end
    }

    /// Whether the two half-open ranges share at least one offset.
    /// Adjacent ranges (`a.end == b.start`) do not overlap, and an
    /// empty or inverted range overlaps nothing.
    #[must_use]
    #[inline]
    pub const fn overlaps(self, other: Self) -> bool {
        self.start < self.end
            && other.start < other.end
            && self.start < other.end
            && other.start < self.end
    }

    /// Start as a [`ByteOffset`].
    #[must_use]
    #[inline]
    pub const fn start_offset(self) -> ByteOffset {
        ByteOffset(self.start)
    }

    /// End as a [`ByteOffset`].
    #[must_use]
    #[inline]
    pub const fn end_offset(self) -> ByteOffset {
        ByteOffset(self.end)
    }

    /// Validates order and bounds against a document length in bytes.
    /// Never panics; inverted and out-of-bounds ranges are `E_PARSE`.
    pub fn validate(self, doc_len_bytes: u32) -> ScodeResult<Self> {
        if self.start > self.end {
            return Err(inverted_range_err("byte range", self.start, self.end));
        }
        if self.end > doc_len_bytes {
            return Err(out_of_bounds_range_err(
                "byte range",
                self.end,
                doc_len_bytes,
            ));
        }
        Ok(self)
    }
}

/// Half-open UTF-16 range `[start, end)` (LSP/`Editor` coordinates).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Utf16Range {
    /// Start UTF-16 offset (inclusive).
    pub start: u32,
    /// End UTF-16 offset (exclusive).
    pub end: u32,
}

impl Utf16Range {
    /// Creates a range, rejecting `start > end` with `E_PARSE`.
    pub fn new(start: u32, end: u32) -> ScodeResult<Self> {
        if start > end {
            return Err(inverted_range_err("utf16 range", start, end));
        }
        Ok(Self { start, end })
    }

    /// Creates a range without checking the order.
    ///
    /// The caller must guarantee `start <= end` (debug-checked).
    /// Prefer [`from_unordered`](Self::from_unordered) when the
    /// order is not already known.
    #[must_use]
    #[inline]
    pub const fn new_unchecked_ordered(start: u32, end: u32) -> Self {
        debug_assert!(
            start <= end,
            "Utf16Range::new_unchecked_ordered requires start <= end"
        );
        Self { start, end }
    }

    /// Creates a range from two offsets in either order.
    #[must_use]
    #[inline]
    pub const fn from_unordered(a: u32, b: u32) -> Self {
        if a <= b {
            Self { start: a, end: b }
        } else {
            Self { start: b, end: a }
        }
    }

    /// Number of UTF-16 code units covered; `0` for an inverted range.
    #[must_use]
    #[inline]
    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// Whether the range covers nothing (`len() == 0`).
    #[must_use]
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Whether `offset` is in `[start, end)`.
    #[must_use]
    #[inline]
    pub const fn contains(self, offset: u32) -> bool {
        offset >= self.start && offset < self.end
    }

    /// Whether the two half-open ranges share at least one offset.
    /// Adjacent ranges (`a.end == b.start`) do not overlap, and an
    /// empty or inverted range overlaps nothing.
    #[must_use]
    #[inline]
    pub const fn overlaps(self, other: Self) -> bool {
        self.start < self.end
            && other.start < other.end
            && self.start < other.end
            && other.start < self.end
    }

    /// Start as a [`Utf16Offset`].
    #[must_use]
    #[inline]
    pub const fn start_offset(self) -> Utf16Offset {
        Utf16Offset(self.start)
    }

    /// End as a [`Utf16Offset`].
    #[must_use]
    #[inline]
    pub const fn end_offset(self) -> Utf16Offset {
        Utf16Offset(self.end)
    }

    /// Validates order and bounds against a document length in UTF-16
    /// code units. Never panics; failures are `E_PARSE`.
    pub fn validate(self, doc_len_utf16: u32) -> ScodeResult<Self> {
        if self.start > self.end {
            return Err(inverted_range_err("utf16 range", self.start, self.end));
        }
        if self.end > doc_len_utf16 {
            return Err(out_of_bounds_range_err(
                "utf16 range",
                self.end,
                doc_len_utf16,
            ));
        }
        Ok(self)
    }
}

/// A 0-based line and 0-based UTF-16 column within that line.
///
/// Ordering is lexicographic (line first), which is document order.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct LineCol {
    /// 0-based line number.
    pub line: u32,
    /// 0-based column in UTF-16 code units.
    pub column_utf16: u32,
}

impl LineCol {
    /// Creates a line/column from its parts.
    #[must_use]
    #[inline]
    pub const fn new(line: u32, column_utf16: u32) -> Self {
        Self { line, column_utf16 }
    }
}

/// A 0-based line and 0-based byte column within that line.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct LineColByte {
    /// 0-based line number.
    pub line: u32,
    /// 0-based column in bytes.
    pub column_byte: u32,
}

impl LineColByte {
    /// Creates a line/byte-column from its parts.
    #[must_use]
    #[inline]
    pub const fn new(line: u32, column_byte: u32) -> Self {
        Self { line, column_byte }
    }
}

/// Half-open range between two [`LineCol`] positions: `[start, end)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LineColRange {
    /// Inclusive start position.
    pub start: LineCol,
    /// Exclusive end position.
    pub end: LineCol,
}

/// Lexicographic `<` on `(line, column_utf16)`, usable in `const fn`
/// (the derived `Ord` impl is not `const`).
const fn line_col_lt(a: LineCol, b: LineCol) -> bool {
    a.line < b.line || (a.line == b.line && a.column_utf16 < b.column_utf16)
}

/// Lexicographic `<=` on `(line, column_utf16)`, usable in `const fn`.
const fn line_col_le(a: LineCol, b: LineCol) -> bool {
    a.line < b.line || (a.line == b.line && a.column_utf16 <= b.column_utf16)
}

impl LineColRange {
    /// Creates a range, rejecting `end < start` with `E_PARSE`.
    pub fn new(start: LineCol, end: LineCol) -> ScodeResult<Self> {
        if end < start {
            return Err(linecol_range_err(start, end));
        }
        Ok(Self { start, end })
    }

    /// Creates a range without checking the order.
    ///
    /// The caller must guarantee `start <= end` (debug-checked).
    #[must_use]
    #[inline]
    pub const fn new_unchecked_ordered(start: LineCol, end: LineCol) -> Self {
        debug_assert!(
            line_col_le(start, end),
            "LineColRange::new_unchecked_ordered requires start <= end"
        );
        Self { start, end }
    }

    /// Creates a range from two positions in either order.
    #[must_use]
    #[inline]
    pub const fn from_unordered(a: LineCol, b: LineCol) -> Self {
        if line_col_le(a, b) {
            Self { start: a, end: b }
        } else {
            Self { start: b, end: a }
        }
    }

    /// Whether the range covers nothing (`start == end`).
    #[must_use]
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.start.line == self.end.line && self.start.column_utf16 == self.end.column_utf16
    }

    /// Whether `point` is in `[start, end)`.
    #[must_use]
    #[inline]
    pub const fn contains(self, point: LineCol) -> bool {
        line_col_le(self.start, point) && line_col_lt(point, self.end)
    }

    /// Whether the two half-open ranges share at least one position.
    /// Adjacent ranges do not overlap, and an empty range overlaps
    /// nothing.
    #[must_use]
    #[inline]
    pub const fn overlaps(self, other: Self) -> bool {
        line_col_lt(self.start, self.end)
            && line_col_lt(other.start, other.end)
            && line_col_lt(self.start, other.end)
            && line_col_lt(other.start, self.end)
    }

    /// Validates that `start <= end`. Never panics.
    pub fn validate(self) -> ScodeResult<Self> {
        if self.end < self.start {
            return Err(linecol_range_err(self.start, self.end));
        }
        Ok(self)
    }
}

/// Line-ending kind detected in, or chosen for, a document.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EolKind {
    /// Line feeds (`\n`) only; the scode default.
    #[default]
    Lf,
    /// Carriage return + line feed (`\r\n`).
    CrLf,
    /// Carriage returns (`\r`) only.
    Cr,
    /// Mixed line endings were detected; no single sequence applies.
    Mixed,
}

impl EolKind {
    /// Returns the actual line-ending sequence for a concrete kind:
    /// `Lf` → `"\n"`, `CrLf` → `"\r\n"`, `Cr` → `"\r"`.
    ///
    /// `Mixed` has no single sequence; it falls back to `"\n"`
    /// (the scode default). Use [`name`](Self::name) when a stable
    /// textual label is needed instead of a writable sequence.
    #[must_use]
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf | Self::Mixed => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }

    /// Returns the stable lowercase name: `lf`, `crlf`, `cr`, `mixed`.
    #[must_use]
    #[inline]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Lf => "lf",
            Self::CrLf => "crlf",
            Self::Cr => "cr",
            Self::Mixed => "mixed",
        }
    }
}

impl fmt::Display for EolKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EolKind {
    type Err = ScodeError;

    /// Parses a sequence (`"\n"`, `"\r\n"`, `"\r"`) or a name
    /// (`lf`, `crlf`, `cr`, `mixed`, case-insensitive).
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let parsed = if value == "\n" || value.eq_ignore_ascii_case("lf") {
            Some(Self::Lf)
        } else if value == "\r\n" || value.eq_ignore_ascii_case("crlf") {
            Some(Self::CrLf)
        } else if value == "\r" || value.eq_ignore_ascii_case("cr") {
            Some(Self::Cr)
        } else if value.eq_ignore_ascii_case("mixed") {
            Some(Self::Mixed)
        } else {
            None
        };
        parsed.ok_or_else(|| {
            ScodeError::new(ErrorCode::Parse, format!("unknown line ending: {value:?}"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_range_new_accepts_ordered_rejects_inverted() {
        assert_eq!(
            ByteRange::new(2, 5).unwrap(),
            ByteRange { start: 2, end: 5 }
        );
        assert_eq!(ByteRange::new(5, 5).unwrap().len(), 0);
        let err = ByteRange::new(5, 2).unwrap_err();
        assert_eq!(err.code, ErrorCode::Parse);
        let err = ByteRange::new(u32::MAX, 0).unwrap_err();
        assert_eq!(err.code, ErrorCode::Parse);
    }

    #[test]
    fn byte_range_len_empty_contains_overlaps_half_open() {
        let r = ByteRange::new_unchecked_ordered(10, 20);
        assert_eq!(r.len(), 10);
        assert!(!r.is_empty());
        assert!(r.contains(10));
        assert!(r.contains(19));
        assert!(!r.contains(20));
        assert!(!r.contains(9));
        assert!(ByteRange::new_unchecked_ordered(5, 5).is_empty());
        assert!(!ByteRange::new_unchecked_ordered(5, 5).contains(5));
        assert!(r.overlaps(ByteRange::new_unchecked_ordered(19, 30)));
        assert!(r.overlaps(ByteRange::new_unchecked_ordered(0, 11)));
        assert!(!r.overlaps(ByteRange::new_unchecked_ordered(20, 30)));
        assert!(!r.overlaps(ByteRange::new_unchecked_ordered(0, 10)));
        assert!(!r.overlaps(ByteRange::new_unchecked_ordered(15, 15)));
    }

    #[test]
    fn byte_range_from_unordered_swaps() {
        assert_eq!(
            ByteRange::from_unordered(9, 3),
            ByteRange { start: 3, end: 9 }
        );
        assert_eq!(
            ByteRange::from_unordered(3, 9),
            ByteRange { start: 3, end: 9 }
        );
        assert_eq!(
            ByteRange::from_unordered(4, 4),
            ByteRange { start: 4, end: 4 }
        );
    }

    #[test]
    fn byte_range_validate_never_panics() {
        let max = u32::MAX;
        assert!(
            ByteRange::new_unchecked_ordered(0, max)
                .validate(max)
                .is_ok()
        );
        assert!(
            ByteRange::new_unchecked_ordered(0, max)
                .validate(max - 1)
                .is_err()
        );
        assert!(ByteRange { start: max, end: 0 }.validate(max).is_err());
        assert!(
            ByteRange::new_unchecked_ordered(max, max)
                .validate(max)
                .is_ok()
        );
        assert!(ByteRange::new_unchecked_ordered(0, 0).validate(0).is_ok());
        let err = ByteRange::new_unchecked_ordered(0, 11)
            .validate(10)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Parse);
        // Inverted range built directly: len saturates, queries safe.
        let inv = ByteRange { start: 7, end: 3 };
        assert_eq!(inv.len(), 0);
        assert!(!inv.contains(5));
        assert!(!inv.overlaps(ByteRange::new_unchecked_ordered(0, 100)));
    }

    #[test]
    fn utf16_range_mirrors_byte_range() {
        let r = Utf16Range::new(3, 8).unwrap();
        assert_eq!(r.len(), 5);
        assert!(r.contains(3) && r.contains(7) && !r.contains(8));
        assert!(r.overlaps(Utf16Range::from_unordered(20, 7)));
        assert!(!r.overlaps(Utf16Range::new_unchecked_ordered(8, 9)));
        assert_eq!(Utf16Range::new(8, 3).unwrap_err().code, ErrorCode::Parse);
        assert!(
            Utf16Range::new_unchecked_ordered(0, u32::MAX)
                .validate(u32::MAX)
                .is_ok()
        );
        assert!(
            Utf16Range {
                start: u32::MAX,
                end: 0
            }
            .validate(0)
            .is_err()
        );
        assert_eq!(r.start_offset(), Utf16Offset(3));
        assert_eq!(r.end_offset(), Utf16Offset(8));
    }

    #[test]
    fn offsets_wrap_and_convert() {
        assert_eq!(ByteOffset(4).as_u32(), 4);
        assert_eq!(ByteOffset::from(4), ByteOffset(4));
        assert_eq!(Utf16Offset::new(6).as_u32(), 6);
    }

    #[test]
    fn linecol_ordering_is_document_order() {
        assert!(LineCol::new(1, 99) < LineCol::new(2, 0));
        assert!(LineCol::new(2, 0) < LineCol::new(2, 1));
        assert_eq!(
            LineColByte::new(3, 4),
            LineColByte {
                line: 3,
                column_byte: 4
            }
        );
    }

    #[test]
    fn linecol_range_new_contains_overlaps() {
        let r = LineColRange::new(LineCol::new(1, 2), LineCol::new(3, 4)).unwrap();
        assert!(!r.is_empty());
        assert!(r.contains(LineCol::new(1, 2)));
        assert!(r.contains(LineCol::new(2, 0)));
        assert!(r.contains(LineCol::new(3, 3)));
        assert!(!r.contains(LineCol::new(3, 4)));
        assert!(!r.contains(LineCol::new(1, 1)));
        let empty = LineColRange::new(LineCol::new(2, 2), LineCol::new(2, 2)).unwrap();
        assert!(empty.is_empty());
        assert!(!empty.contains(LineCol::new(2, 2)));
        let adjacent = LineColRange::new_unchecked_ordered(LineCol::new(3, 4), LineCol::new(4, 0));
        assert!(!r.overlaps(adjacent));
        assert!(r.overlaps(LineColRange::from_unordered(
            LineCol::new(9, 0),
            LineCol::new(3, 0)
        )));
        let err = LineColRange::new(LineCol::new(3, 0), LineCol::new(2, 9)).unwrap_err();
        assert_eq!(err.code, ErrorCode::Parse);
        assert!(
            LineColRange {
                start: LineCol::new(3, 0),
                end: LineCol::new(2, 9)
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn eol_kind_sequences_names_and_parse() {
        assert_eq!(EolKind::Lf.as_str(), "\n");
        assert_eq!(EolKind::CrLf.as_str(), "\r\n");
        assert_eq!(EolKind::Cr.as_str(), "\r");
        assert_eq!(EolKind::Mixed.as_str(), "\n"); // documented fallback
        assert_eq!(EolKind::default(), EolKind::Lf);
        assert_eq!(EolKind::CrLf.name(), "crlf");
        assert_eq!("\r\n".parse::<EolKind>().unwrap(), EolKind::CrLf);
        assert_eq!("LF".parse::<EolKind>().unwrap(), EolKind::Lf);
        assert_eq!("mixed".parse::<EolKind>().unwrap(), EolKind::Mixed);
        assert!("bogus".parse::<EolKind>().is_err());
        assert_eq!(EolKind::Lf.to_string(), "\n");
    }

    #[test]
    fn ranges_round_trip_through_json() {
        let r = ByteRange::new(1, 4).unwrap();
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(json, r#"{"start":1,"end":4}"#);
        assert_eq!(serde_json::from_str::<ByteRange>(&json).unwrap(), r);
        let lc = LineColRange::new(LineCol::new(0, 1), LineCol::new(2, 3)).unwrap();
        let back: LineColRange =
            serde_json::from_str(&serde_json::to_string(&lc).unwrap()).unwrap();
        assert_eq!(back, lc);
    }
}
