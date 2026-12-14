//! UTF-8 byte / char / UTF-16 / line-column coordinate mapping.
//!
//! Line semantics are the NSH Editor / LSP ones: lines are 0-based,
//! `LineCol` columns are 0-based UTF-16 code units, `LineColByte`
//! columns are 0-based UTF-8 bytes, and line breaks are `\n`,
//! `\r\n` and `\r` only. Exotic Unicode breaks (`\u{0B}`, `\u{0C}`,
//! `\u{85}`, `\u{2028}`, `\u{2029}`) are ordinary characters here:
//! they are counted (`exotic_breaks`) but never start a line, so line
//! indices never drift if another crate's `ropey` feature
//! unification turns on `unicode_lines`. That is why every
//! rope-based conversion consults an explicit line-start table built
//! from `\n` / `\r\n` / `\r` rather than `ropey`'s own line index.
//!
//! A position inside a `\r\n` pair (between the two bytes) lies on
//! the line the pair terminates, with a column that counts the
//! `\r`; this keeps `byte -> LineCol -> byte` an identity for every
//! char boundary. Columns may extend to the next line's start
//! (inclusive) as an alias for the next line's column 0.

use ropey::Rope;
use scode_proto::{EolKind, LineCol, LineColByte, ScodeError, ScodeResult};

use crate::hash::u32_saturating;

fn err_out_of_bounds(message: String) -> ScodeError {
    ScodeError::out_of_bounds(message)
}

fn err_invalid(message: String) -> ScodeError {
    ScodeError::invalid_range(message)
}

pub(crate) fn u32_from_usize(value: usize, what: &str) -> ScodeResult<u32> {
    u32::try_from(value)
        .map_err(|_| err_out_of_bounds(format!("{what} {value} exceeds the u32 coordinate range")))
}

/// Whether `bytes` are all ASCII (std's vectorised check).
#[must_use]
pub fn is_ascii_fast(bytes: &[u8]) -> bool {
    bytes.is_ascii()
}

/// Number of UTF-16 code units in `s`.
///
/// ASCII fast path first; otherwise a single pass counts every
/// non-continuation byte (one unit per char) plus one extra unit per
/// 4-byte lead byte (surrogate pair).
#[must_use]
pub fn utf16_len_str(s: &str) -> usize {
    let bytes = s.as_bytes();
    if is_ascii_fast(bytes) {
        return bytes.len();
    }
    let mut units = 0usize;
    for &b in bytes {
        units += usize::from((b & 0xC0) != 0x80) + usize::from(b >= 0xF0);
    }
    units
}

/// Converts a UTF-8 byte offset in `s` to a UTF-16 offset.
/// `E_PARSE` on out-of-bounds or non-char-boundary offsets.
pub fn byte_to_utf16_in_str(s: &str, byte_offset: usize) -> ScodeResult<usize> {
    if byte_offset > s.len() {
        return Err(err_out_of_bounds(format!(
            "byte offset {byte_offset} exceeds string length {}",
            s.len()
        )));
    }
    if !s.is_char_boundary(byte_offset) {
        return Err(err_invalid(format!(
            "byte offset {byte_offset} is not a char boundary"
        )));
    }
    Ok(utf16_len_str(&s[..byte_offset]))
}

/// Converts a UTF-16 offset in `s` to a UTF-8 byte offset.
/// `E_PARSE` when the offset is out of bounds or splits a surrogate
/// pair.
pub fn utf16_to_byte_in_str(s: &str, utf16_offset: usize) -> ScodeResult<usize> {
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if units == utf16_offset {
            return Ok(byte_idx);
        }
        let width = ch.len_utf16();
        if units + width > utf16_offset {
            return Err(err_invalid(format!(
                "utf16 offset {utf16_offset} splits a surrogate pair"
            )));
        }
        units += width;
    }
    if units == utf16_offset {
        Ok(s.len())
    } else {
        Err(err_out_of_bounds(format!(
            "utf16 offset {utf16_offset} exceeds string utf16 length {units}"
        )))
    }
}

/// Clamping form of [`utf16_to_byte_in_str`]: offsets past the end
/// clamp to the string length, and offsets inside a surrogate pair
/// clamp down to the start of that char.
#[must_use]
pub fn utf16_to_byte_clamped(s: &str, utf16_offset: usize) -> usize {
    let target = utf16_offset.min(utf16_len_str(s));
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if units == target {
            return byte_idx;
        }
        let width = ch.len_utf16();
        if units + width > target {
            return byte_idx;
        }
        units += width;
    }
    s.len()
}

/// Whether `ch` is an exotic Unicode line break that ropey may count
/// as a line break under feature unification (`unicode_lines`).
#[must_use]
pub fn is_exotic_line_break(ch: char) -> bool {
    matches!(ch, '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// Result of scanning text for line starts and exotic breaks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextScan {
    /// Byte offset of the start of every line (`[0]` for empty text).
    pub line_starts: Vec<u32>,
    /// Number of exotic Unicode line-break chars in the text.
    pub exotic_breaks: usize,
}

fn scan_chunks<'a>(chunks: impl Iterator<Item = &'a str>) -> TextScan {
    let mut line_starts = vec![0u32];
    let mut exotic_breaks = 0usize;
    let mut pos = 0usize;
    let mut pending_cr = false;
    for chunk in chunks {
        let bytes = chunk.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if pending_cr {
                if bytes[i] == b'\n' {
                    line_starts.push(u32_saturating(pos + 1));
                    i += 1;
                    pos += 1;
                    pending_cr = false;
                    continue;
                }
                line_starts.push(u32_saturating(pos));
                pending_cr = false;
            }
            let b = bytes[i];
            // Exotic breaks. Chunks are &str slices, so a multi-byte
            // char never straddles a chunk boundary.
            if b == 0x0B
                || b == 0x0C
                || (b == 0xC2 && i + 1 < bytes.len() && bytes[i + 1] == 0x85)
                || (b == 0xE2
                    && i + 2 < bytes.len()
                    && bytes[i + 1] == 0x80
                    && (bytes[i + 2] == 0xA8 || bytes[i + 2] == 0xA9))
            {
                exotic_breaks += 1;
            }
            if b == b'\r' {
                if i + 1 < bytes.len() {
                    if bytes[i + 1] == b'\n' {
                        line_starts.push(u32_saturating(pos + 2));
                        i += 2;
                        pos += 2;
                    } else {
                        line_starts.push(u32_saturating(pos + 1));
                        i += 1;
                        pos += 1;
                    }
                } else {
                    pending_cr = true;
                    i += 1;
                    pos += 1;
                }
            } else if b == b'\n' {
                line_starts.push(u32_saturating(pos + 1));
                i += 1;
                pos += 1;
            } else {
                i += 1;
                pos += 1;
            }
        }
    }
    if pending_cr {
        line_starts.push(u32_saturating(pos));
    }
    TextScan {
        line_starts,
        exotic_breaks,
    }
}

/// Scans a string for its `\n` / `\r\n` / `\r` line-start table and
/// exotic-break count.
#[must_use]
pub fn scan_str(s: &str) -> TextScan {
    scan_chunks(std::iter::once(s))
}

/// Scans a rope for its line-start table and exotic-break count.
#[must_use]
pub fn scan_rope(rope: &Rope) -> TextScan {
    scan_chunks(rope.chunks())
}

/// Line-start table (`\n`, `\r\n`, `\r` breaks only) for a string.
#[must_use]
pub fn line_starts_for_str(s: &str) -> Vec<u32> {
    scan_str(s).line_starts
}

/// Line-start table (`\n`, `\r\n`, `\r` breaks only) for a rope.
#[must_use]
pub fn line_starts_for_rope(rope: &Rope) -> Vec<u32> {
    scan_rope(rope).line_starts
}

/// Count of exotic Unicode line-break chars in a string.
#[must_use]
pub fn count_exotic_breaks_str(s: &str) -> usize {
    scan_str(s).exotic_breaks
}

/// Count of exotic Unicode line-break chars in a rope.
#[must_use]
pub fn count_exotic_breaks_rope(rope: &Rope) -> usize {
    scan_rope(rope).exotic_breaks
}

fn detect_eol_chunks<'a>(chunks: impl Iterator<Item = &'a str>) -> EolKind {
    let (mut seen_lf, mut seen_crlf, mut seen_cr) = (false, false, false);
    let mut pending_cr = false;
    for chunk in chunks {
        for &b in chunk.as_bytes() {
            if pending_cr {
                pending_cr = false;
                if b == b'\n' {
                    seen_crlf = true;
                    continue;
                }
                seen_cr = true;
            }
            match b {
                b'\r' => pending_cr = true,
                b'\n' => seen_lf = true,
                _ => {}
            }
        }
    }
    if pending_cr {
        seen_cr = true;
    }
    match (seen_lf, seen_crlf, seen_cr) {
        (true, false, false) => EolKind::Lf,
        (false, true, false) => EolKind::CrLf,
        (false, false, true) => EolKind::Cr,
        (false, false, false) => EolKind::Lf,
        _ => EolKind::Mixed,
    }
}

/// Detects the dominant line ending of a string (`Lf` when there is
/// no line break at all).
#[must_use]
pub fn detect_eol_str(s: &str) -> EolKind {
    detect_eol_chunks(std::iter::once(s))
}

/// Detects the dominant line ending of a rope.
#[must_use]
pub fn detect_eol_rope(rope: &Rope) -> EolKind {
    detect_eol_chunks(rope.chunks())
}

/// Whether `byte_offset` is a char boundary in `rope`.
#[must_use]
pub fn is_byte_char_boundary(rope: &Rope, byte_offset: usize) -> bool {
    if byte_offset > rope.len_bytes() {
        return false;
    }
    match rope.try_byte_to_char(byte_offset) {
        Ok(chars) => rope.try_char_to_byte(chars).ok() == Some(byte_offset),
        Err(_) => false,
    }
}

/// Whether the whole rope is ASCII, answered from ropey's O(1)
/// aggregate counts.
#[must_use]
pub fn rope_is_ascii(rope: &Rope) -> bool {
    rope.len_chars() == rope.len_bytes()
}

/// Exact chunk-by-chunk equality of a rope against a string.
#[must_use]
pub fn rope_equals_str(rope: &Rope, text: &str) -> bool {
    if rope.len_bytes() != text.len() {
        return false;
    }
    let bytes = text.as_bytes();
    let mut offset = 0usize;
    for chunk in rope.chunks() {
        let chunk_bytes = chunk.as_bytes();
        if &bytes[offset..offset + chunk_bytes.len()] != chunk_bytes {
            return false;
        }
        offset += chunk_bytes.len();
    }
    offset == bytes.len()
}

pub(crate) fn validate_byte(rope: &Rope, byte_offset: usize) -> ScodeResult<usize> {
    if byte_offset > rope.len_bytes() {
        return Err(err_out_of_bounds(format!(
            "byte offset {byte_offset} exceeds document length {}",
            rope.len_bytes()
        )));
    }
    let chars = rope.try_byte_to_char(byte_offset).map_err(|_| {
        err_out_of_bounds(format!(
            "byte offset {byte_offset} exceeds document length {}",
            rope.len_bytes()
        ))
    })?;
    if rope.try_char_to_byte(chars).ok() != Some(byte_offset) {
        return Err(err_invalid(format!(
            "byte offset {byte_offset} is not a char boundary"
        )));
    }
    Ok(chars)
}

pub(crate) fn validate_utf16(
    rope: &Rope,
    is_ascii: bool,
    utf16_offset: usize,
) -> ScodeResult<usize> {
    if is_ascii {
        if utf16_offset > rope.len_bytes() {
            return Err(err_out_of_bounds(format!(
                "utf16 offset {utf16_offset} exceeds document length {}",
                rope.len_bytes()
            )));
        }
        return Ok(utf16_offset);
    }
    let chars = rope.try_utf16_cu_to_char(utf16_offset).map_err(|_| {
        err_out_of_bounds(format!(
            "utf16 offset {utf16_offset} exceeds document utf16 length {}",
            rope.len_utf16_cu()
        ))
    })?;
    let back = rope.try_char_to_utf16_cu(chars).map_err(|_| {
        err_out_of_bounds(format!(
            "utf16 offset {utf16_offset} exceeds document utf16 length {}",
            rope.len_utf16_cu()
        ))
    })?;
    if back != utf16_offset {
        return Err(err_invalid(format!(
            "utf16 offset {utf16_offset} splits a surrogate pair"
        )));
    }
    Ok(chars)
}

pub(crate) fn byte_to_utf16_usize(
    rope: &Rope,
    is_ascii: bool,
    byte_offset: usize,
) -> ScodeResult<usize> {
    if is_ascii {
        validate_byte(rope, byte_offset)?;
        return Ok(byte_offset);
    }
    let chars = validate_byte(rope, byte_offset)?;
    rope.try_char_to_utf16_cu(chars).map_err(|_| {
        err_out_of_bounds(format!(
            "byte offset {byte_offset} exceeds document length {}",
            rope.len_bytes()
        ))
    })
}

pub(crate) fn utf16_to_byte_usize(
    rope: &Rope,
    is_ascii: bool,
    utf16_offset: usize,
) -> ScodeResult<usize> {
    if is_ascii {
        validate_utf16(rope, true, utf16_offset)?;
        return Ok(utf16_offset);
    }
    let chars = validate_utf16(rope, false, utf16_offset)?;
    rope.try_char_to_byte(chars).map_err(|_| {
        err_out_of_bounds(format!(
            "utf16 offset {utf16_offset} exceeds document utf16 length {}",
            rope.len_utf16_cu()
        ))
    })
}

pub(crate) fn byte_to_utf16_with(
    rope: &Rope,
    is_ascii: bool,
    byte_offset: u32,
) -> ScodeResult<u32> {
    let units = byte_to_utf16_usize(rope, is_ascii, byte_offset as usize)?;
    u32_from_usize(units, "utf16 offset")
}

pub(crate) fn utf16_to_byte_with(
    rope: &Rope,
    is_ascii: bool,
    utf16_offset: u32,
) -> ScodeResult<u32> {
    let byte = utf16_to_byte_usize(rope, is_ascii, utf16_offset as usize)?;
    u32_from_usize(byte, "byte offset")
}

/// Converts a rope byte offset to a UTF-16 offset. The caller
/// supplies the document ASCII flag for the O(1) fast path.
pub fn byte_to_utf16(rope: &Rope, is_ascii: bool, byte_offset: u32) -> ScodeResult<u32> {
    byte_to_utf16_with(rope, is_ascii, byte_offset)
}

/// Converts a rope UTF-16 offset to a byte offset, rejecting
/// surrogate splits with `E_PARSE`.
pub fn utf16_to_byte(rope: &Rope, is_ascii: bool, utf16_offset: u32) -> ScodeResult<u32> {
    utf16_to_byte_with(rope, is_ascii, utf16_offset)
}

fn line_index_for_byte(line_starts: &[u32], byte_offset: usize) -> usize {
    if line_starts.is_empty() {
        return 0;
    }
    // Starts are u32 saturations of real offsets; for documents
    // under 4 GiB this is exact.
    let line = line_starts.partition_point(|&start| (start as usize) <= byte_offset);
    line.saturating_sub(1)
}

fn line_start_byte(line_starts: &[u32], line: u32) -> ScodeResult<usize> {
    line_starts
        .get(line as usize)
        .map(|&start| start as usize)
        .ok_or_else(|| {
            err_out_of_bounds(format!(
                "line {line} exceeds document line count {}",
                line_starts.len()
            ))
        })
}

fn line_bound_byte(line_starts: &[u32], line: u32, total_len: usize) -> usize {
    line_starts
        .get(line as usize + 1)
        .map_or(total_len, |&start| start as usize)
}

pub(crate) fn byte_to_line_col_with(
    rope: &Rope,
    is_ascii: bool,
    line_starts: &[u32],
    byte_offset: u32,
) -> ScodeResult<LineCol> {
    let byte = byte_offset as usize;
    validate_byte(rope, byte)?;
    let line = line_index_for_byte(line_starts, byte);
    let start = line_starts.get(line).map_or(0, |&s| s as usize);
    let col_at_byte = byte_to_utf16_usize(rope, is_ascii, byte)?;
    let col_at_start = byte_to_utf16_usize(rope, is_ascii, start)?;
    Ok(LineCol {
        line: u32_from_usize(line, "line")?,
        column_utf16: u32_from_usize(col_at_byte - col_at_start, "column")?,
    })
}

pub(crate) fn byte_to_line_col_byte_with(
    rope: &Rope,
    line_starts: &[u32],
    byte_offset: u32,
) -> ScodeResult<LineColByte> {
    let byte = byte_offset as usize;
    validate_byte(rope, byte)?;
    let line = line_index_for_byte(line_starts, byte);
    let start = line_starts.get(line).map_or(0, |&s| s as usize);
    Ok(LineColByte {
        line: u32_from_usize(line, "line")?,
        column_byte: u32_from_usize(byte - start, "column")?,
    })
}

pub(crate) fn line_col_to_byte_with(
    rope: &Rope,
    is_ascii: bool,
    line_starts: &[u32],
    pos: LineCol,
) -> ScodeResult<u32> {
    let start_byte = line_start_byte(line_starts, pos.line)?;
    let bound = line_bound_byte(line_starts, pos.line, rope.len_bytes());
    let start_utf16 = byte_to_utf16_usize(rope, is_ascii, start_byte)?;
    let bound_utf16 = byte_to_utf16_usize(rope, is_ascii, bound)?;
    let target = start_utf16
        .checked_add(pos.column_utf16 as usize)
        .ok_or_else(|| err_invalid("line column overflow".to_string()))?;
    if target > bound_utf16 {
        return Err(err_out_of_bounds(format!(
            "column {} exceeds length of line {}",
            pos.column_utf16, pos.line
        )));
    }
    let byte = utf16_to_byte_usize(rope, is_ascii, target)?;
    if byte > bound {
        return Err(err_out_of_bounds(format!(
            "column {} exceeds length of line {}",
            pos.column_utf16, pos.line
        )));
    }
    u32_from_usize(byte, "byte offset")
}

pub(crate) fn line_col_byte_to_byte_with(
    rope: &Rope,
    line_starts: &[u32],
    pos: LineColByte,
) -> ScodeResult<u32> {
    let start_byte = line_start_byte(line_starts, pos.line)?;
    let bound = line_bound_byte(line_starts, pos.line, rope.len_bytes());
    let byte = start_byte
        .checked_add(pos.column_byte as usize)
        .ok_or_else(|| err_invalid("line column overflow".to_string()))?;
    if byte > bound {
        return Err(err_out_of_bounds(format!(
            "byte column {} exceeds length of line {}",
            pos.column_byte, pos.line
        )));
    }
    validate_byte(rope, byte)?;
    u32_from_usize(byte, "byte offset")
}

pub(crate) fn utf16_to_line_col_with(
    rope: &Rope,
    is_ascii: bool,
    line_starts: &[u32],
    utf16_offset: u32,
) -> ScodeResult<LineCol> {
    let byte = utf16_to_byte_with(rope, is_ascii, utf16_offset)?;
    byte_to_line_col_with(rope, is_ascii, line_starts, byte)
}

pub(crate) fn line_col_to_utf16_with(
    rope: &Rope,
    is_ascii: bool,
    line_starts: &[u32],
    pos: LineCol,
) -> ScodeResult<u32> {
    let byte = line_col_to_byte_with(rope, is_ascii, line_starts, pos)?;
    byte_to_utf16_with(rope, is_ascii, byte)
}

/// Converts a rope byte offset to `(line, column_utf16)`, building
/// the line-start table for this call.
pub fn byte_to_line_col(rope: &Rope, is_ascii: bool, byte_offset: u32) -> ScodeResult<LineCol> {
    let starts = line_starts_for_rope(rope);
    byte_to_line_col_with(rope, is_ascii, &starts, byte_offset)
}

/// Converts `(line, column_utf16)` to a rope byte offset, building
/// the line-start table for this call.
pub fn line_col_to_byte(rope: &Rope, is_ascii: bool, pos: LineCol) -> ScodeResult<u32> {
    let starts = line_starts_for_rope(rope);
    line_col_to_byte_with(rope, is_ascii, &starts, pos)
}

/// Converts `(line, column_byte)` to a rope byte offset.
pub fn line_col_byte_to_byte(rope: &Rope, pos: LineColByte) -> ScodeResult<u32> {
    let starts = line_starts_for_rope(rope);
    line_col_byte_to_byte_with(rope, &starts, pos)
}

/// Converts a rope byte offset to `(line, column_byte)`.
pub fn byte_to_line_col_byte(rope: &Rope, byte_offset: u32) -> ScodeResult<LineColByte> {
    let starts = line_starts_for_rope(rope);
    byte_to_line_col_byte_with(rope, &starts, byte_offset)
}

fn is_sorted_bytes(offsets: &[u32]) -> bool {
    offsets.windows(2).all(|w| w[0] <= w[1])
}

fn is_sorted_line_cols(positions: &[LineCol]) -> bool {
    positions.windows(2).all(|w| w[0] <= w[1])
}

/// Single-pass forward cursor used by the sorted batch conversions.
/// Walks the rope's chars once, in document order, so a sorted batch
/// costs one pass over the covered prefix instead of a tree search
/// per item.
struct ForwardCursor<'a> {
    chars: ropey::iter::Chars<'a>,
    byte_pos: usize,
    utf16_pos: usize,
    line_starts: &'a [u32],
    line_idx: usize,
    line_start_utf16: usize,
}

impl<'a> ForwardCursor<'a> {
    fn new(rope: &'a Rope, line_starts: &'a [u32]) -> Self {
        Self {
            chars: rope.chars(),
            byte_pos: 0,
            utf16_pos: 0,
            line_starts,
            line_idx: 0,
            line_start_utf16: 0,
        }
    }

    fn sync_line(&mut self) {
        while self.line_idx + 1 < self.line_starts.len() {
            let next = self.line_starts[self.line_idx + 1] as usize;
            if next > self.byte_pos {
                break;
            }
            self.line_idx += 1;
            // Line starts are char boundaries and the cursor only
            // ever sits on char boundaries, so byte_pos == next
            // exactly when a start is crossed.
            self.line_start_utf16 = self.utf16_pos;
        }
    }

    fn advance_to_byte(&mut self, target: usize) -> ScodeResult<()> {
        while self.byte_pos < target {
            let ch = self.chars.next().ok_or_else(|| {
                err_out_of_bounds(format!("byte offset {target} exceeds document length"))
            })?;
            if self.byte_pos + ch.len_utf8() > target {
                return Err(err_invalid(format!(
                    "byte offset {target} is not a char boundary"
                )));
            }
            self.byte_pos += ch.len_utf8();
            self.utf16_pos += ch.len_utf16();
            self.sync_line();
        }
        Ok(())
    }

    fn advance_to_utf16(&mut self, target: usize) -> ScodeResult<()> {
        while self.utf16_pos < target {
            let ch = self.chars.next().ok_or_else(|| {
                err_out_of_bounds(format!(
                    "utf16 offset {target} exceeds document utf16 length"
                ))
            })?;
            if self.utf16_pos + ch.len_utf16() > target {
                return Err(err_invalid(format!(
                    "utf16 offset {target} splits a surrogate pair"
                )));
            }
            self.byte_pos += ch.len_utf8();
            self.utf16_pos += ch.len_utf16();
            self.sync_line();
        }
        Ok(())
    }
}

pub(crate) fn batch_byte_to_line_col_with(
    rope: &Rope,
    is_ascii: bool,
    line_starts: &[u32],
    sorted_byte_offsets: &[u32],
    out: &mut Vec<LineCol>,
) -> ScodeResult<()> {
    out.clear();
    if !is_sorted_bytes(sorted_byte_offsets) {
        for &byte in sorted_byte_offsets {
            out.push(byte_to_line_col_with(rope, is_ascii, line_starts, byte)?);
        }
        return Ok(());
    }
    if is_ascii {
        // byte == utf16 == char index; the line-start table alone
        // answers every item, no rope walk needed.
        for &byte in sorted_byte_offsets {
            validate_byte(rope, byte as usize)?;
            let line = line_index_for_byte(line_starts, byte as usize);
            let start = line_starts.get(line).map_or(0, |&s| s as usize);
            out.push(LineCol {
                line: u32_from_usize(line, "line")?,
                column_utf16: byte.saturating_sub(u32_saturating(start)),
            });
        }
        return Ok(());
    }
    let mut cursor = ForwardCursor::new(rope, line_starts);
    for &byte in sorted_byte_offsets {
        cursor.advance_to_byte(byte as usize)?;
        out.push(LineCol {
            line: u32_from_usize(cursor.line_idx, "line")?,
            column_utf16: u32_from_usize(cursor.utf16_pos - cursor.line_start_utf16, "column")?,
        });
    }
    Ok(())
}

pub(crate) fn batch_line_col_to_byte_with(
    rope: &Rope,
    is_ascii: bool,
    line_starts: &[u32],
    sorted_positions: &[LineCol],
    out: &mut Vec<u32>,
) -> ScodeResult<()> {
    out.clear();
    if !is_sorted_line_cols(sorted_positions) {
        for &pos in sorted_positions {
            out.push(line_col_to_byte_with(rope, is_ascii, line_starts, pos)?);
        }
        return Ok(());
    }
    let mut cursor = ForwardCursor::new(rope, line_starts);
    for &pos in sorted_positions {
        let start_byte = line_start_byte(line_starts, pos.line)?;
        let bound = line_bound_byte(line_starts, pos.line, rope.len_bytes());
        if start_byte > cursor.byte_pos {
            // Moving to a later line: walk to its start (sync_line
            // fixes line_start_utf16 on the way).
            cursor.advance_to_byte(start_byte)?;
        } else if cursor.line_idx != pos.line as usize {
            // Same-line repeats leave the cursor inside the line
            // (start_byte < byte_pos is expected there); anything
            // else is not document order. The column-alias case
            // (previous position reaching exactly this start) has
            // start_byte == byte_pos and lands here with matching
            // line_idx after sync_line.
            return Err(err_invalid(
                "line positions are not in document order".to_string(),
            ));
        }
        let target_utf16 = cursor
            .line_start_utf16
            .checked_add(pos.column_utf16 as usize)
            .ok_or_else(|| err_invalid("line column overflow".to_string()))?;
        cursor.advance_to_utf16(target_utf16)?;
        if cursor.byte_pos > bound {
            return Err(err_out_of_bounds(format!(
                "column {} exceeds length of line {}",
                pos.column_utf16, pos.line
            )));
        }
        out.push(u32_from_usize(cursor.byte_pos, "byte offset")?);
    }
    Ok(())
}

pub(crate) fn batch_byte_to_utf16_with(
    rope: &Rope,
    is_ascii: bool,
    line_starts: &[u32],
    sorted_byte_offsets: &[u32],
    out: &mut Vec<u32>,
) -> ScodeResult<()> {
    out.clear();
    if !is_sorted_bytes(sorted_byte_offsets) {
        for &byte in sorted_byte_offsets {
            out.push(byte_to_utf16_with(rope, is_ascii, byte)?);
        }
        return Ok(());
    }
    if is_ascii {
        for &byte in sorted_byte_offsets {
            validate_byte(rope, byte as usize)?;
            out.push(byte);
        }
        return Ok(());
    }
    let mut cursor = ForwardCursor::new(rope, line_starts);
    for &byte in sorted_byte_offsets {
        cursor.advance_to_byte(byte as usize)?;
        out.push(u32_from_usize(cursor.utf16_pos, "utf16 offset")?);
    }
    Ok(())
}

pub(crate) fn batch_utf16_to_byte_with(
    rope: &Rope,
    is_ascii: bool,
    line_starts: &[u32],
    sorted_utf16_offsets: &[u32],
    out: &mut Vec<u32>,
) -> ScodeResult<()> {
    out.clear();
    if !is_sorted_bytes(sorted_utf16_offsets) {
        for &unit in sorted_utf16_offsets {
            out.push(utf16_to_byte_with(rope, is_ascii, unit)?);
        }
        return Ok(());
    }
    if is_ascii {
        for &unit in sorted_utf16_offsets {
            validate_utf16(rope, true, unit as usize)?;
            out.push(unit);
        }
        return Ok(());
    }
    let mut cursor = ForwardCursor::new(rope, line_starts);
    for &unit in sorted_utf16_offsets {
        cursor.advance_to_utf16(unit as usize)?;
        out.push(u32_from_usize(cursor.byte_pos, "byte offset")?);
    }
    Ok(())
}

/// Coordinate helper over one rope snapshot: owns the rope plus its
/// ASCII flag, exotic-break count and explicit line-start table,
/// and answers every byte/char/UTF-16/line conversion. `ShadowDoc`
/// and `DocSnapshot` expose the same conversions directly.
#[derive(Clone, Debug)]
pub struct DocCoords {
    rope: Rope,
    is_ascii: bool,
    exotic_breaks: usize,
    line_starts: Vec<u32>,
}

impl DocCoords {
    /// Builds coordinates for a string.
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self::from_rope(Rope::from_str(text))
    }

    /// Builds coordinates for a string (alias for [`new`](Self::new)).
    #[must_use]
    pub fn from_text(text: &str) -> Self {
        Self::new(text)
    }

    /// Builds coordinates for a rope, scanning it once for the
    /// line-start table and exotic-break count.
    #[must_use]
    pub fn from_rope(rope: Rope) -> Self {
        let scan = scan_rope(&rope);
        Self {
            is_ascii: rope_is_ascii(&rope),
            rope,
            exotic_breaks: scan.exotic_breaks,
            line_starts: scan.line_starts,
        }
    }

    /// The underlying rope.
    #[must_use]
    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    /// Whether the text is all ASCII.
    #[must_use]
    pub fn is_ascii(&self) -> bool {
        self.is_ascii
    }

    /// Number of exotic Unicode line-break chars in the text.
    #[must_use]
    pub fn exotic_breaks(&self) -> usize {
        self.exotic_breaks
    }

    /// The explicit `\n` / `\r\n` / `\r` line-start table.
    #[must_use]
    pub fn line_starts(&self) -> &[u32] {
        &self.line_starts
    }

    /// Length in UTF-8 bytes.
    #[must_use]
    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    /// Length in chars.
    #[must_use]
    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    /// Length in UTF-16 code units.
    #[must_use]
    pub fn len_utf16(&self) -> u32 {
        u32_saturating(self.rope.len_utf16_cu())
    }

    /// Number of lines (`\n` / `\r\n` / `\r` semantics; at least 1).
    #[must_use]
    pub fn len_lines(&self) -> usize {
        self.line_starts.len()
    }

    /// Whether the text is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rope.len_bytes() == 0
    }

    /// Detects the dominant line ending.
    #[must_use]
    pub fn detect_eol(&self) -> EolKind {
        detect_eol_rope(&self.rope)
    }

    /// Converts a byte offset to a UTF-16 offset (O(1) if ASCII).
    pub fn byte_to_utf16(&self, byte_offset: u32) -> ScodeResult<u32> {
        byte_to_utf16_with(&self.rope, self.is_ascii, byte_offset)
    }

    /// Converts a UTF-16 offset to a byte offset (O(1) if ASCII).
    pub fn utf16_to_byte(&self, utf16_offset: u32) -> ScodeResult<u32> {
        utf16_to_byte_with(&self.rope, self.is_ascii, utf16_offset)
    }

    /// Converts a byte offset to `(line, column_utf16)`.
    pub fn byte_to_line_col(&self, byte_offset: u32) -> ScodeResult<LineCol> {
        byte_to_line_col_with(&self.rope, self.is_ascii, &self.line_starts, byte_offset)
    }

    /// Converts `(line, column_utf16)` to a byte offset.
    pub fn line_col_to_byte(&self, pos: LineCol) -> ScodeResult<u32> {
        line_col_to_byte_with(&self.rope, self.is_ascii, &self.line_starts, pos)
    }

    /// Converts a UTF-16 offset to `(line, column_utf16)`.
    pub fn utf16_to_line_col(&self, utf16_offset: u32) -> ScodeResult<LineCol> {
        utf16_to_line_col_with(&self.rope, self.is_ascii, &self.line_starts, utf16_offset)
    }

    /// Converts `(line, column_utf16)` to a UTF-16 offset.
    pub fn line_col_to_utf16(&self, pos: LineCol) -> ScodeResult<u32> {
        line_col_to_utf16_with(&self.rope, self.is_ascii, &self.line_starts, pos)
    }

    /// Converts a byte offset to `(line, column_byte)`.
    pub fn byte_to_line_col_byte(&self, byte_offset: u32) -> ScodeResult<LineColByte> {
        byte_to_line_col_byte_with(&self.rope, &self.line_starts, byte_offset)
    }

    /// Converts `(line, column_byte)` to a byte offset.
    pub fn line_col_byte_to_byte(&self, pos: LineColByte) -> ScodeResult<u32> {
        line_col_byte_to_byte_with(&self.rope, &self.line_starts, pos)
    }

    /// Batch byte -> `(line, column_utf16)`. `out` is cleared and
    /// refilled; sorted inputs take one forward pass, unsorted
    /// inputs fall back to per-item lookup. On error `out` holds
    /// the results before the failing item.
    pub fn batch_byte_to_line_col(
        &self,
        sorted_byte_offsets: &[u32],
        out: &mut Vec<LineCol>,
    ) -> ScodeResult<()> {
        batch_byte_to_line_col_with(
            &self.rope,
            self.is_ascii,
            &self.line_starts,
            sorted_byte_offsets,
            out,
        )
    }

    /// Batch `(line, column_utf16)` -> byte. See
    /// [`batch_byte_to_line_col`](Self::batch_byte_to_line_col) for
    /// `out` and ordering semantics.
    pub fn batch_line_col_to_byte(
        &self,
        sorted_positions: &[LineCol],
        out: &mut Vec<u32>,
    ) -> ScodeResult<()> {
        batch_line_col_to_byte_with(
            &self.rope,
            self.is_ascii,
            &self.line_starts,
            sorted_positions,
            out,
        )
    }

    /// Batch byte -> UTF-16. See
    /// [`batch_byte_to_line_col`](Self::batch_byte_to_line_col).
    pub fn batch_byte_to_utf16(
        &self,
        sorted_byte_offsets: &[u32],
        out: &mut Vec<u32>,
    ) -> ScodeResult<()> {
        batch_byte_to_utf16_with(
            &self.rope,
            self.is_ascii,
            &self.line_starts,
            sorted_byte_offsets,
            out,
        )
    }

    /// Batch UTF-16 -> byte. See
    /// [`batch_byte_to_line_col`](Self::batch_byte_to_line_col).
    pub fn batch_utf16_to_byte(
        &self,
        sorted_utf16_offsets: &[u32],
        out: &mut Vec<u32>,
    ) -> ScodeResult<()> {
        batch_utf16_to_byte_with(
            &self.rope,
            self.is_ascii,
            &self.line_starts,
            sorted_utf16_offsets,
            out,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn naive_line_starts(s: &str) -> Vec<u32> {
        let mut starts = vec![0u32];
        let mut chars = s.chars().peekable();
        let mut pos = 0usize;
        while let Some(ch) = chars.next() {
            pos += ch.len_utf8();
            if ch == '\r' {
                if chars.peek() == Some(&'\n') {
                    pos += 1;
                    chars.next();
                }
                starts.push(pos as u32);
            } else if ch == '\n' {
                starts.push(pos as u32);
            }
        }
        starts
    }

    #[test]
    fn utf16_len_str_counts() {
        assert_eq!(utf16_len_str(""), 0);
        assert_eq!(utf16_len_str("hello"), 5);
        assert_eq!(utf16_len_str("\u{4e2d}\u{6587}"), 2);
        assert_eq!(utf16_len_str("\u{1f980}"), 2);
        assert_eq!(utf16_len_str("a\u{4e2d}\u{1f980}\u{e9}"), 5);
        assert_eq!(utf16_len_str("e\u{301}"), 2);
    }

    #[test]
    fn str_conversions_reject_splits_and_oob() {
        let s = "a\u{1f980}b";
        assert_eq!(byte_to_utf16_in_str(s, 5).unwrap(), 3);
        assert!(byte_to_utf16_in_str(s, 2).is_err()); // inside crab
        assert!(byte_to_utf16_in_str(s, 99).is_err());
        assert_eq!(utf16_to_byte_in_str(s, 3).unwrap(), 5);
        assert!(utf16_to_byte_in_str(s, 2).is_err()); // inside surrogate pair
        assert!(utf16_to_byte_in_str(s, 99).is_err());
        assert_eq!(utf16_to_byte_clamped(s, 2), 1);
        assert_eq!(utf16_to_byte_clamped(s, 99), s.len());
    }

    #[test]
    fn line_starts_match_naive_including_exotic() {
        for text in [
            "",
            "abc",
            "a\nb\r\nc\rd\n",
            "a\u{b}b\u{85}c\u{2028}d\u{2029}e\u{c}f",
            "\n\n\n",
            "trailing\r\n",
            "trailing\r",
        ] {
            assert_eq!(
                line_starts_for_str(text),
                naive_line_starts(text),
                "{text:?}"
            );
        }
        assert_eq!(count_exotic_breaks_str("a\u{b}\u{85}\u{2028}"), 3);
        assert_eq!(count_exotic_breaks_str("a\nb"), 0);
    }

    #[test]
    fn eol_detection() {
        assert_eq!(detect_eol_str(""), EolKind::Lf);
        assert_eq!(detect_eol_str("a\nb\n"), EolKind::Lf);
        assert_eq!(detect_eol_str("a\r\nb\r\n"), EolKind::CrLf);
        assert_eq!(detect_eol_str("a\rb\r"), EolKind::Cr);
        assert_eq!(detect_eol_str("a\nb\r\nc\rd"), EolKind::Mixed);
        assert_eq!(detect_eol_str("no breaks"), EolKind::Lf);
    }

    #[test]
    fn rope_roundtrips_all_boundaries() {
        let text = "ab\u{4e2d}\u{1f980}\r\ncd\re\nfg\u{2028}h";
        let coords = DocCoords::new(text);
        assert_eq!(coords.exotic_breaks(), 1);
        assert_eq!(coords.len_lines(), 4);
        let mut byte = 0u32;
        for ch in text.chars() {
            let lc = coords.byte_to_line_col(byte).unwrap();
            assert_eq!(coords.line_col_to_byte(lc).unwrap(), byte, "byte {byte}");
            let lcb = coords.byte_to_line_col_byte(byte).unwrap();
            assert_eq!(coords.line_col_byte_to_byte(lcb).unwrap(), byte);
            let u = coords.byte_to_utf16(byte).unwrap();
            assert_eq!(coords.utf16_to_byte(u).unwrap(), byte);
            byte += ch.len_utf8() as u32;
        }
        let lc = coords.byte_to_line_col(byte).unwrap();
        assert_eq!(coords.line_col_to_byte(lc).unwrap(), byte);
        // Non-boundary and surrogate-split inputs are errors, not panics.
        assert!(coords.byte_to_utf16(4).is_err()); // inside CJK char (bytes 2..5)
        assert!(coords.utf16_to_byte(4).is_err()); // inside crab pair (units 3..5)
        assert!(coords.byte_to_utf16(u32::MAX).is_err());
        assert!(coords.line_col_to_byte(LineCol::new(99, 0)).is_err());
        assert!(coords.line_col_to_byte(LineCol::new(0, 999)).is_err());
    }
}
