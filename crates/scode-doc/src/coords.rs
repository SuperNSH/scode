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

use std::cell::RefCell;
use std::sync::{Arc, OnceLock};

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

#[inline]
fn swar_hsum(x: u64) -> usize {
    let x = (x & 0x00FF_00FF_00FF_00FF).wrapping_add((x >> 8) & 0x00FF_00FF_00FF_00FF);
    let x = (x & 0x0000_FFFF_0000_FFFF).wrapping_add((x >> 16) & 0x0000_FFFF_0000_FFFF);
    let x = (x & 0x0000_0000_FFFF_FFFF).wrapping_add(x >> 32);
    (x & 0xFF) as usize
}

#[inline]
fn swar_cont_ones(x: u64) -> u64 {
    let z = (x & 0xC0C0_C0C0_C0C0_C0C0) ^ 0x8080_8080_8080_8080;
    ((z.wrapping_sub(0x0101_0101_0101_0101)) & !z & 0x8080_8080_8080_8080) >> 7
}

#[inline]
fn swar_leads_ones(x: u64) -> u64 {
    let z = (x & 0xF0F0_F0F0_F0F0_F0F0) ^ 0xF0F0_F0F0_F0F0_F0F0;
    ((z.wrapping_sub(0x0101_0101_0101_0101)) & !z & 0x8080_8080_8080_8080) >> 7
}

#[inline]
fn swar_cont_leads(x: u64) -> (usize, usize) {
    (
        swar_cont_ones(x).count_ones() as usize,
        swar_leads_ones(x).count_ones() as usize,
    )
}

/// UTF-16 code-unit length of valid UTF-8 `bytes` via SWAR counting
/// of continuation bytes and 4-byte lead bytes.
fn utf16_len_bytes(bytes: &[u8]) -> usize {
    if bytes.is_ascii() {
        return bytes.len();
    }
    let mut cont = 0usize;
    let mut leads = 0usize;
    let (blocks, remainder32) = bytes.as_chunks::<32>();
    for block in blocks {
        let mut acc_c = 0u64;
        let mut acc_l = 0u64;
        for part in block.as_chunks::<8>().0 {
            let x = u64::from_le_bytes(*part);
            acc_c += swar_cont_ones(x);
            acc_l += swar_leads_ones(x);
        }
        cont += swar_hsum(acc_c);
        leads += swar_hsum(acc_l);
    }
    let (chunks, remainder) = remainder32.as_chunks::<8>();
    for chunk in chunks {
        let x = u64::from_le_bytes(*chunk);
        let (c, l) = swar_cont_leads(x);
        cont += c;
        leads += l;
    }
    for &b in remainder {
        cont += usize::from((b & 0xC0) == 0x80);
        leads += usize::from(b >= 0xF0);
    }
    bytes.len() - cont + leads
}

fn count_continuation_bytes(bytes: &[u8]) -> usize {
    let mut cont = 0usize;
    let (chunks, remainder) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let x = u64::from_le_bytes(*chunk);
        cont += swar_cont_ones(x).count_ones() as usize;
    }
    for &b in remainder {
        cont += usize::from((b & 0xC0) == 0x80);
    }
    cont
}
#[inline]
fn utf8_len_from_lead(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >= 0xF0 {
        4
    } else if b >= 0xE0 {
        3
    } else {
        2
    }
}

/// Consumes exactly `needed` UTF-16 code units from the start of
/// valid UTF-8 `bytes` (which begins and ends on char boundaries),
/// returning the byte count consumed. `target_for_error` is the
/// absolute UTF-16 offset used in the surrogate-split message.
fn consume_utf16_prefix(
    bytes: &[u8],
    needed: usize,
    target_for_error: usize,
) -> ScodeResult<usize> {
    let mut units = 0usize;
    let mut idx = 0usize;
    while units < needed {
        if idx >= bytes.len() {
            return Err(err_out_of_bounds(format!(
                "utf16 offset {target_for_error} exceeds document utf16 length"
            )));
        }
        let remaining = &bytes[idx..];
        let mut block_len = remaining.len().min(32);
        if block_len < remaining.len() {
            while block_len > 0 && (bytes[idx + block_len] & 0xC0) == 0x80 {
                block_len -= 1;
            }
        }
        let block = &bytes[idx..idx + block_len];
        let block_units = utf16_len_bytes(block);
        if units + block_units <= needed {
            units += block_units;
            idx += block_len;
            continue;
        }
        while units < needed {
            let b = bytes[idx];
            let char_len = utf8_len_from_lead(b);
            let width = if char_len == 4 { 2 } else { 1 };
            if units + width > needed {
                return Err(err_invalid(format!(
                    "utf16 offset {target_for_error} splits a surrogate pair"
                )));
            }
            units += width;
            idx += char_len;
        }
    }
    Ok(idx)
}

/// Returns `(byte_offset, utf16_offset)` of local char `local_char`
/// within valid UTF-8 `chunk` bytes; `local_char` may equal the
/// chunk's char count (one past its end).
fn local_byte_and_utf16(chunk: &[u8], local_char: usize) -> (usize, usize) {
    let mut chars = 0usize;
    let mut units = 0usize;
    let mut pos = 0usize;
    let (blocks, remainder32) = chunk.as_chunks::<32>();
    for block in blocks {
        let mut acc_c = 0u64;
        let mut acc_l = 0u64;
        for part in block.as_chunks::<8>().0 {
            let x = u64::from_le_bytes(*part);
            acc_c += swar_cont_ones(x);
            acc_l += swar_leads_ones(x);
        }
        let block_chars = 32 - swar_hsum(acc_c);
        let block_units = block_chars + swar_hsum(acc_l);
        if chars + block_chars <= local_char {
            chars += block_chars;
            units += block_units;
            pos += 32;
            continue;
        }
        for &b in block.iter() {
            if (b & 0xC0) != 0x80 {
                if chars == local_char {
                    return (pos, units);
                }
                chars += 1;
                units += 1;
                if b >= 0xF0 {
                    units += 1;
                }
            }
            pos += 1;
        }
        return (pos, units);
    }
    for &b in remainder32 {
        if (b & 0xC0) != 0x80 {
            if chars == local_char {
                return (pos, units);
            }
            chars += 1;
            units += 1;
            if b >= 0xF0 {
                units += 1;
            }
        }
        pos += 1;
    }
    (pos, units)
}
/// Number of UTF-16 code units in `s`.
///
/// ASCII fast path first; otherwise SWAR counting (32-byte blocks)
/// of continuation bytes and 4-byte lead bytes, so
/// `utf16_len = len - continuations + 4-byte leads`.
#[must_use]
pub fn utf16_len_str(s: &str) -> usize {
    utf16_len_bytes(s.as_bytes())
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
    let bytes = s.as_bytes();
    if s.is_ascii() {
        if utf16_offset <= bytes.len() {
            return Ok(utf16_offset);
        }
        return Err(err_out_of_bounds(format!(
            "utf16 offset {utf16_offset} exceeds string utf16 length {}",
            bytes.len()
        )));
    }
    let mut units = 0usize;
    let mut idx = 0usize;
    while units < utf16_offset {
        if idx >= bytes.len() {
            return Err(err_out_of_bounds(format!(
                "utf16 offset {utf16_offset} exceeds string utf16 length {}",
                utf16_len_str(s)
            )));
        }
        let remaining = &bytes[idx..];
        let mut block_len = remaining.len().min(32);
        if block_len < remaining.len() {
            while block_len > 0 && (bytes[idx + block_len] & 0xC0) == 0x80 {
                block_len -= 1;
            }
        }
        let block = &bytes[idx..idx + block_len];
        let block_units = utf16_len_bytes(block);
        if units + block_units <= utf16_offset {
            units += block_units;
            idx += block_len;
            continue;
        }
        while units < utf16_offset {
            let b = bytes[idx];
            let char_len = utf8_len_from_lead(b);
            let width = if char_len == 4 { 2 } else { 1 };
            if units + width > utf16_offset {
                return Err(err_invalid(format!(
                    "utf16 offset {utf16_offset} splits a surrogate pair"
                )));
            }
            units += width;
            idx += char_len;
        }
    }
    Ok(idx)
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

fn count_exotic_in_bytes(bytes: &[u8]) -> usize {
    // One-shot `memchr2` loops rather than `memchr2_iter`: in this
    // crate's codegen the iterator's `next()` does not inline the
    // SIMD dispatch (measured ~50x slower than the one-shot form
    // on 1 MiB, 1.35 ms vs 29 us for the 0x0B/0x0C count).
    let mut count = 0usize;
    let mut rest = bytes;
    while let Some(i) = memchr::memchr2(0x0B, 0x0C, rest) {
        count += 1;
        rest = &rest[i + 1..];
    }
    if !bytes.is_ascii() {
        let mut rest = bytes;
        while let Some(i) = memchr::memchr2(0xC2, 0xE2, rest) {
            if rest[i] == 0xC2 {
                if i + 1 < rest.len() && rest[i + 1] == 0x85 {
                    count += 1;
                }
            } else if i + 2 < rest.len()
                && rest[i + 1] == 0x80
                && (rest[i + 2] == 0xA8 || rest[i + 2] == 0xA9)
            {
                count += 1;
            }
            rest = &rest[i + 1..];
        }
    }
    count
}
fn scan_chunks_impl<'a>(chunks: impl Iterator<Item = &'a str>, count_exotic: bool) -> TextScan {
    let mut line_starts = vec![0u32];
    let mut exotic_breaks = 0usize;
    let mut pos = 0usize;
    let mut pending_cr = false;
    for chunk in chunks {
        let bytes = chunk.as_bytes();
        if count_exotic {
            exotic_breaks += count_exotic_in_bytes(bytes);
        }
        let mut rest_start = 0usize;
        if pending_cr {
            if bytes.is_empty() {
                continue;
            }
            if bytes[0] == b'\n' {
                line_starts.push((pos + 1).min(u32::MAX as usize) as u32);
                rest_start = 1;
            } else {
                line_starts.push(pos.min(u32::MAX as usize) as u32);
            }
            pending_cr = false;
        }
        while let Some(hit_rel) = memchr::memchr2(b'\n', b'\r', &bytes[rest_start..]) {
            let hit = rest_start + hit_rel;
            if bytes[hit] == b'\r' {
                if hit + 1 < bytes.len() {
                    if bytes[hit + 1] == b'\n' {
                        line_starts.push((pos + hit + 2).min(u32::MAX as usize) as u32);
                        rest_start = hit + 2;
                    } else {
                        line_starts.push((pos + hit + 1).min(u32::MAX as usize) as u32);
                        rest_start = hit + 1;
                    }
                } else {
                    pending_cr = true;
                    rest_start = hit + 1;
                }
            } else {
                line_starts.push((pos + hit + 1).min(u32::MAX as usize) as u32);
                rest_start = hit + 1;
            }
        }
        pos += bytes.len();
    }
    if pending_cr {
        line_starts.push(pos.min(u32::MAX as usize) as u32);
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
    scan_chunks_impl(std::iter::once(s), true)
}

/// Scans a rope for its line-start table and exotic-break count.
#[must_use]
pub fn scan_rope(rope: &Rope) -> TextScan {
    scan_chunks_impl(rope.chunks(), true)
}

/// Line-start table (`\n`, `\r\n`, `\r` breaks only) for a string.
#[must_use]
pub fn line_starts_for_str(s: &str) -> Vec<u32> {
    scan_chunks_impl(std::iter::once(s), false).line_starts
}

/// Line-start table (`\n`, `\r\n`, `\r` breaks only) for a rope.
#[must_use]
pub fn line_starts_for_rope(rope: &Rope) -> Vec<u32> {
    scan_chunks_impl(rope.chunks(), false).line_starts
}

/// Count of exotic Unicode line-break chars in a string.
#[must_use]
pub fn count_exotic_breaks_str(s: &str) -> usize {
    count_exotic_in_bytes(s.as_bytes())
}

/// Count of exotic Unicode line-break chars in a rope.
#[must_use]
pub fn count_exotic_breaks_rope(rope: &Rope) -> usize {
    rope.chunks()
        .map(|c| count_exotic_in_bytes(c.as_bytes()))
        .sum()
}

/// Count of exotic Unicode line-break chars in a rope slice.
/// For O(changed_bytes) incremental updates by `shadow.rs`.
#[allow(dead_code)]
pub(crate) fn count_exotic_breaks_slice(slice: ropey::RopeSlice<'_>) -> usize {
    slice
        .chunks()
        .map(|c| count_exotic_in_bytes(c.as_bytes()))
        .sum()
}

fn detect_eol_chunks<'a>(chunks: impl Iterator<Item = &'a str>) -> EolKind {
    let (mut seen_lf, mut seen_crlf, mut seen_cr) = (false, false, false);
    let mut pending_cr = false;
    for chunk in chunks {
        let bytes = chunk.as_bytes();
        let mut rest_start = 0usize;
        if pending_cr {
            if bytes.is_empty() {
                continue;
            }
            pending_cr = false;
            if bytes[0] == b'\n' {
                seen_crlf = true;
                rest_start = 1;
            } else {
                seen_cr = true;
            }
            if seen_lf && seen_crlf && seen_cr {
                return EolKind::Mixed;
            }
        }
        while let Some(hit_rel) = memchr::memchr2(b'\n', b'\r', &bytes[rest_start..]) {
            let hit = rest_start + hit_rel;
            if bytes[hit] == b'\r' {
                if hit + 1 < bytes.len() {
                    if bytes[hit + 1] == b'\n' {
                        seen_crlf = true;
                        rest_start = hit + 2;
                    } else {
                        seen_cr = true;
                        rest_start = hit + 1;
                    }
                } else {
                    pending_cr = true;
                    rest_start = hit + 1;
                }
            } else {
                seen_lf = true;
                rest_start = hit + 1;
            }
            if seen_lf && seen_crlf && seen_cr {
                return EolKind::Mixed;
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
    if rope_is_ascii(rope) {
        return true;
    }
    if byte_offset == rope.len_bytes() {
        return true;
    }
    let (chunk, chunk_byte_start, _, _) = rope.chunk_at_byte(byte_offset);
    let local = byte_offset - chunk_byte_start;
    local >= chunk.len() || (chunk.as_bytes()[local] & 0xC0) != 0x80
}

/// Whether the whole rope is ASCII, answered from ropey's O(1)
/// aggregate counts.
#[inline]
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
    let len = rope.len_bytes();
    if byte_offset > len {
        return Err(err_out_of_bounds(format!(
            "byte offset {byte_offset} exceeds document length {len}"
        )));
    }
    if rope_is_ascii(rope) {
        return Ok(byte_offset);
    }
    if byte_offset == 0 {
        return Ok(0);
    }
    if byte_offset == len {
        return Ok(rope.len_chars());
    }
    let (chunk, chunk_byte_start, chunk_char_start, _) = rope.chunk_at_byte(byte_offset);
    let local = byte_offset - chunk_byte_start;
    if local < chunk.len() && (chunk.as_bytes()[local] & 0xC0) == 0x80 {
        return Err(err_invalid(format!(
            "byte offset {byte_offset} is not a char boundary"
        )));
    }
    let prefix = &chunk.as_bytes()[..local.min(chunk.len())];
    Ok(chunk_char_start + prefix.len() - count_continuation_bytes(prefix))
}

fn char_boundary_info(rope: &Rope, chars: usize) -> ScodeResult<(usize, usize)> {
    if chars == 0 {
        return Ok((0, 0));
    }
    if chars == rope.len_chars() {
        return Ok((rope.len_bytes(), rope.len_utf16_cu()));
    }
    let (chunk, byte_start, char_start, _) = rope.chunk_at_char(chars);
    let (local_byte, local_utf16) = local_byte_and_utf16(chunk.as_bytes(), chars - char_start);
    let base = if char_start == 0 {
        0
    } else {
        rope.try_char_to_utf16_cu(char_start).map_err(|_| {
            err_out_of_bounds(format!(
                "char offset {chars} exceeds document length {}",
                rope.len_chars()
            ))
        })?
    };
    Ok((byte_start + local_byte, base + local_utf16))
}

#[allow(dead_code)]
pub(crate) fn validate_utf16(
    rope: &Rope,
    _is_ascii: bool,
    utf16_offset: usize,
) -> ScodeResult<usize> {
    let len_bytes = rope.len_bytes();
    if rope.len_chars() == len_bytes {
        if utf16_offset > len_bytes {
            return Err(err_out_of_bounds(format!(
                "utf16 offset {utf16_offset} exceeds document length {len_bytes}"
            )));
        }
        return Ok(utf16_offset);
    }
    let len_utf16 = rope.len_utf16_cu();
    if utf16_offset > len_utf16 {
        return Err(err_out_of_bounds(format!(
            "utf16 offset {utf16_offset} exceeds document utf16 length {len_utf16}"
        )));
    }
    let chars = rope.try_utf16_cu_to_char(utf16_offset).map_err(|_| {
        err_out_of_bounds(format!(
            "utf16 offset {utf16_offset} exceeds document utf16 length {len_utf16}"
        ))
    })?;
    let (_, back) = char_boundary_info(rope, chars)?;
    if back != utf16_offset {
        return Err(err_invalid(format!(
            "utf16 offset {utf16_offset} splits a surrogate pair"
        )));
    }
    Ok(chars)
}

/// Number of text bytes covered by one Utf16Index block. Blocks
/// start on char boundaries, so a block spans at most this many
/// bytes plus a partial char trimmed from its end.
const UTF16_INDEX_BLOCK_BYTES: usize = 32;
/// Largest rope (in bytes) eligible for the implicit thread-local
/// index cache. Larger ropes fall back to the ropey walk
/// implementations, bounding the cache to one copied text of at
/// most this size per thread.
const UTF16_INDEX_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Cumulative UTF-16 index over one immutable rope snapshot.
///
/// Built in one pass over the rope chunks: the text is copied once
/// and split into blocks of at most 32 bytes starting on char
/// boundaries, each recording its byte and UTF-16 start offsets.
/// A conversion is then a branchless binary search over the block
/// table plus SWAR counting over at most one block, with no ropey
/// tree walk. (Measured in a scratch crate: branchless search and
/// the small block size beat partition_point over 64-byte blocks
/// by roughly a third, mostly branch mispredicts avoided.)
/// The index keeps a clone of its source rope, and matches_rope
/// uses ropey instance identity (shared root Arc), so an edit that
/// produces a new root invalidates the index in O(1) and callers
/// fall back to the walk implementations. Owners of a mutable rope
/// must rebuild or drop the index after edits, exactly like the
/// line-start table contract.
#[derive(Clone)]
pub(crate) struct Utf16Index {
    source: Rope,
    text: Arc<str>,
    /// Parallel (block byte start, block UTF-16 start) tables.
    /// Empty iff the source exceeds the u32 coordinate range, in
    /// which case conversions fall back to the walk paths (the
    /// thread-local cache never builds such indexes: it is capped
    /// at 8 MiB).
    block_bytes: Arc<[u32]>,
    block_utf16: Arc<[u32]>,
    /// Highest power of two not exceeding the block count; the
    /// starting step for the branchless block search.
    block_search_step: usize,
    len_bytes: usize,
    len_chars: usize,
    len_utf16: usize,
}

impl std::fmt::Debug for Utf16Index {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Utf16Index")
            .field("len_bytes", &self.len_bytes)
            .field("len_chars", &self.len_chars)
            .field("len_utf16", &self.len_utf16)
            .field("blocks", &self.block_bytes.len())
            .finish()
    }
}

impl Utf16Index {
    /// Builds the index for rope in one pass over its chunks.
    pub(crate) fn build(rope: &Rope) -> Self {
        let mut text = String::with_capacity(rope.len_bytes());
        for chunk in rope.chunks() {
            text.push_str(chunk);
        }
        debug_assert_eq!(text.len(), rope.len_bytes());
        let bytes = text.as_bytes();
        let wide = bytes.len() > u32::MAX as usize;
        let mut block_bytes: Vec<u32> = Vec::new();
        let mut block_utf16: Vec<u32> = Vec::new();
        if !wide {
            let mut pos = 0usize;
            let mut units = 0usize;
            if bytes.is_empty() {
                block_bytes.push(0);
                block_utf16.push(0);
            }
            while pos < bytes.len() {
                block_bytes.push(pos as u32);
                block_utf16.push(units as u32);
                let mut end = (pos + UTF16_INDEX_BLOCK_BYTES).min(bytes.len());
                while end < bytes.len() && end > pos && (bytes[end] & 0xC0) == 0x80 {
                    end -= 1;
                }
                units += utf16_len_bytes(&bytes[pos..end]);
                pos = end;
            }
        }
        let block_search_step = if block_bytes.is_empty() {
            0
        } else {
            1usize << block_bytes.len().ilog2()
        };
        Self {
            source: rope.clone(),
            text: Arc::from(text.into_boxed_str()),
            block_bytes: Arc::from(block_bytes),
            block_utf16: Arc::from(block_utf16),
            block_search_step,
            len_bytes: rope.len_bytes(),
            len_chars: rope.len_chars(),
            len_utf16: rope.len_utf16_cu(),
        }
    }

    /// Whether this index was built from exactly this rope
    /// instance (same shared root). A cloned-and-edited rope is
    /// not an instance, so stale indexes never match after edits.
    #[must_use]
    pub(crate) fn matches_rope(&self, rope: &Rope) -> bool {
        self.source.is_instance(rope)
    }

    /// Byte offset to UTF-16 offset via this index when it
    /// matches rope; otherwise the ropey walk fallback.
    pub(crate) fn byte_to_utf16(&self, rope: &Rope, byte_offset: usize) -> ScodeResult<usize> {
        if self.matches_rope(rope) && !self.block_bytes.is_empty() {
            self.byte_to_utf16_indexed(byte_offset)
        } else {
            byte_to_utf16_walk(rope, false, byte_offset)
        }
    }

    /// UTF-16 offset to byte offset via this index when it
    /// matches rope; otherwise the ropey walk fallback.
    pub(crate) fn utf16_to_byte(&self, rope: &Rope, utf16_offset: usize) -> ScodeResult<usize> {
        if self.matches_rope(rope) && !self.block_bytes.is_empty() {
            self.utf16_to_byte_indexed(utf16_offset)
        } else {
            utf16_to_byte_walk(rope, false, utf16_offset)
        }
    }

    fn is_char_boundary(&self, byte_offset: usize) -> bool {
        byte_offset >= self.len_bytes || (self.text.as_bytes()[byte_offset] & 0xC0) != 0x80
    }

    fn validate_byte_indexed(&self, byte_offset: usize) -> ScodeResult<()> {
        if byte_offset > self.len_bytes {
            return Err(err_out_of_bounds(format!(
                "byte offset {byte_offset} exceeds document length {}",
                self.len_bytes
            )));
        }
        if byte_offset == 0 || byte_offset == self.len_bytes {
            return Ok(());
        }
        if !self.is_char_boundary(byte_offset) {
            return Err(err_invalid(format!(
                "byte offset {byte_offset} is not a char boundary"
            )));
        }
        Ok(())
    }

    #[inline]
    fn byte_to_utf16_indexed(&self, byte_offset: usize) -> ScodeResult<usize> {
        if byte_offset > self.len_bytes {
            return Err(err_out_of_bounds(format!(
                "byte offset {byte_offset} exceeds document length {}",
                self.len_bytes
            )));
        }
        if byte_offset == 0 {
            return Ok(0);
        }
        if byte_offset == self.len_bytes {
            return Ok(self.len_utf16);
        }
        if !self.is_char_boundary(byte_offset) {
            return Err(err_invalid(format!(
                "byte offset {byte_offset} is not a char boundary"
            )));
        }
        let i = block_index_at_or_before(&self.block_bytes, byte_offset, self.block_search_step);
        let block_byte = self.block_bytes[i] as usize;
        let block_utf16 = self.block_utf16[i] as usize;
        Ok(block_utf16 + utf16_len_small(&self.text.as_bytes()[block_byte..byte_offset]))
    }

    #[inline]
    fn utf16_to_byte_indexed(&self, utf16_offset: usize) -> ScodeResult<usize> {
        if utf16_offset > self.len_utf16 {
            return Err(err_out_of_bounds(format!(
                "utf16 offset {utf16_offset} exceeds document utf16 length {}",
                self.len_utf16
            )));
        }
        if utf16_offset == 0 {
            return Ok(0);
        }
        if utf16_offset == self.len_utf16 {
            return Ok(self.len_bytes);
        }
        let i = block_index_at_or_before(&self.block_utf16, utf16_offset, self.block_search_step);
        let block_byte = self.block_bytes[i] as usize;
        let block_utf16 = self.block_utf16[i] as usize;
        let consumed = consume_utf16_prefix(
            &self.text.as_bytes()[block_byte..],
            utf16_offset - block_utf16,
            utf16_offset,
        )?;
        Ok(block_byte + consumed)
    }
}

/// UTF-16 length of a short valid UTF-8 slice (at most one index
/// block) in a single SWAR pass, without the is_ascii pre-scan the
/// general utf16_len_bytes does first.
#[inline]
fn utf16_len_small(bytes: &[u8]) -> usize {
    let mut cont = 0u64;
    let mut leads = 0u64;
    let (chunks, remainder) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let x = u64::from_le_bytes(*chunk);
        cont += swar_cont_ones(x);
        leads += swar_leads_ones(x);
    }
    let mut cont = swar_hsum(cont);
    let mut leads = swar_hsum(leads);
    for &b in remainder {
        cont += usize::from((b & 0xC0) == 0x80);
        leads += usize::from(b >= 0xF0);
    }
    bytes.len() - cont + leads
}

/// Index of the last entry in table (ascending, first entry 0) at
/// or before target. Branchless descent from the largest power of
/// two step: the next < len guard is the only data-dependent
/// branch, and it is predictable except near the tail.
#[inline]
fn block_index_at_or_before(table: &[u32], target: usize, mut step: usize) -> usize {
    let mut idx = 0usize;
    while step > 0 {
        let next = idx + step;
        if next < table.len() && (table[next] as usize) <= target {
            idx = next;
        }
        step >>= 1;
    }
    idx
}

/// One thread-local cache entry: a rope snapshot's lengths plus,
/// for non-ASCII ropes at or under the size cap, its Utf16Index.
/// ASCII ropes cache lengths only (index None), so their
/// conversions are bounds checks against stored lengths with no
/// text copy and no per-call ropey length queries (each len_*
/// call re-sums the root's child aggregates in combined_info).
struct Utf16CacheEntry {
    source: Rope,
    len_bytes: usize,
    index: Option<Utf16Index>,
}

thread_local! {
    static UTF16_INDEX_CACHE: RefCell<Option<Utf16CacheEntry>> = const { RefCell::new(None) };
}

/// Index-backed byte-to-UTF-16 through the thread-local cache.
/// The cache holds at most one index, keyed by rope instance
/// identity; a miss builds the index (bounded by
/// UTF16_INDEX_CACHE_MAX_BYTES) and returns None above the bound
/// so the caller takes the walk fallback. Sound against edits:
/// the cached index keeps a clone of its source rope, so any
/// edit to a live rope goes through copy-on-write and yields a
/// new root that fails the instance check.
#[inline]
fn cached_byte_to_utf16(rope: &Rope, byte_offset: usize) -> Option<ScodeResult<usize>> {
    UTF16_INDEX_CACHE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if let Some(entry) = slot.as_ref()
            && entry.source.is_instance(rope)
        {
            // The cache only builds indexes at or under the cap,
            // so their block tables are never the wide empty form.
            return Some(match entry.index.as_ref() {
                Some(ix) => ix.byte_to_utf16_indexed(byte_offset),
                None => {
                    if byte_offset > entry.len_bytes {
                        Err(err_out_of_bounds(format!(
                            "byte offset {byte_offset} exceeds document length {}",
                            entry.len_bytes
                        )))
                    } else {
                        Ok(byte_offset)
                    }
                }
            });
        }
        let len_bytes = rope.len_bytes();
        let len_chars = rope.len_chars();
        if len_chars == len_bytes {
            let result = if byte_offset > len_bytes {
                Err(err_out_of_bounds(format!(
                    "byte offset {byte_offset} exceeds document length {len_bytes}"
                )))
            } else {
                Ok(byte_offset)
            };
            *slot = Some(Utf16CacheEntry {
                source: rope.clone(),
                len_bytes,
                index: None,
            });
            return Some(result);
        }
        if len_bytes > UTF16_INDEX_CACHE_MAX_BYTES {
            return None;
        }
        let ix = Utf16Index::build(rope);
        let result = ix.byte_to_utf16_indexed(byte_offset);
        *slot = Some(Utf16CacheEntry {
            source: rope.clone(),
            len_bytes,
            index: Some(ix),
        });
        Some(result)
    })
}

#[inline]
fn cached_utf16_to_byte(rope: &Rope, utf16_offset: usize) -> Option<ScodeResult<usize>> {
    UTF16_INDEX_CACHE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if let Some(entry) = slot.as_ref()
            && entry.source.is_instance(rope)
        {
            return Some(match entry.index.as_ref() {
                Some(ix) => ix.utf16_to_byte_indexed(utf16_offset),
                None => {
                    if utf16_offset > entry.len_bytes {
                        Err(err_out_of_bounds(format!(
                            "utf16 offset {utf16_offset} exceeds document length {}",
                            entry.len_bytes
                        )))
                    } else {
                        Ok(utf16_offset)
                    }
                }
            });
        }
        let len_bytes = rope.len_bytes();
        let len_chars = rope.len_chars();
        if len_chars == len_bytes {
            let result = if utf16_offset > len_bytes {
                Err(err_out_of_bounds(format!(
                    "utf16 offset {utf16_offset} exceeds document length {len_bytes}"
                )))
            } else {
                Ok(utf16_offset)
            };
            *slot = Some(Utf16CacheEntry {
                source: rope.clone(),
                len_bytes,
                index: None,
            });
            return Some(result);
        }
        if len_bytes > UTF16_INDEX_CACHE_MAX_BYTES {
            return None;
        }
        let ix = Utf16Index::build(rope);
        let result = ix.utf16_to_byte_indexed(utf16_offset);
        *slot = Some(Utf16CacheEntry {
            source: rope.clone(),
            len_bytes,
            index: Some(ix),
        });
        Some(result)
    })
}

#[inline]
pub(crate) fn byte_to_utf16_usize_with_index(
    rope: &Rope,
    byte_offset: usize,
    index: Option<&Utf16Index>,
) -> ScodeResult<usize> {
    // ASCII is two O(1) length reads on every rope: answer before the
    // thread-local cache is touched, so the common case pays no TLS borrow.
    if index.is_none() && rope.len_chars() == rope.len_bytes() {
        let len = rope.len_bytes();
        return if byte_offset > len {
            Err(err_out_of_bounds(format!(
                "byte offset {byte_offset} exceeds document length {len}"
            )))
        } else {
            Ok(byte_offset)
        };
    }
    match index {
        Some(ix) if ix.matches_rope(rope) => {
            if ix.len_chars == ix.len_bytes {
                if byte_offset > ix.len_bytes {
                    Err(err_out_of_bounds(format!(
                        "byte offset {byte_offset} exceeds document length {}",
                        ix.len_bytes
                    )))
                } else {
                    Ok(byte_offset)
                }
            } else {
                ix.byte_to_utf16(rope, byte_offset)
            }
        }
        Some(_) => byte_to_utf16_walk(rope, false, byte_offset),
        None => cached_byte_to_utf16(rope, byte_offset)
            .unwrap_or_else(|| byte_to_utf16_walk(rope, false, byte_offset)),
    }
}

#[inline]
pub(crate) fn byte_to_utf16_usize(
    rope: &Rope,
    _is_ascii: bool,
    byte_offset: usize,
) -> ScodeResult<usize> {
    byte_to_utf16_usize_with_index(rope, byte_offset, None)
}

#[inline]
pub(crate) fn utf16_to_byte_usize_with_index(
    rope: &Rope,
    utf16_offset: usize,
    index: Option<&Utf16Index>,
) -> ScodeResult<usize> {
    // ASCII is two O(1) length reads on every rope: answer before the
    // thread-local cache is touched, so the common case pays no TLS borrow.
    if index.is_none() && rope.len_chars() == rope.len_bytes() {
        let len = rope.len_bytes();
        return if utf16_offset > len {
            Err(err_out_of_bounds(format!(
                "utf16 offset {utf16_offset} exceeds document length {len}"
            )))
        } else {
            Ok(utf16_offset)
        };
    }
    match index {
        Some(ix) if ix.matches_rope(rope) => {
            if ix.len_chars == ix.len_bytes {
                if utf16_offset > ix.len_bytes {
                    Err(err_out_of_bounds(format!(
                        "utf16 offset {utf16_offset} exceeds document length {}",
                        ix.len_bytes
                    )))
                } else {
                    Ok(utf16_offset)
                }
            } else {
                ix.utf16_to_byte(rope, utf16_offset)
            }
        }
        Some(_) => utf16_to_byte_walk(rope, false, utf16_offset),
        None => cached_utf16_to_byte(rope, utf16_offset)
            .unwrap_or_else(|| utf16_to_byte_walk(rope, false, utf16_offset)),
    }
}

#[inline]
pub(crate) fn utf16_to_byte_usize(
    rope: &Rope,
    _is_ascii: bool,
    utf16_offset: usize,
) -> ScodeResult<usize> {
    utf16_to_byte_usize_with_index(rope, utf16_offset, None)
}

#[inline]
pub(crate) fn byte_to_utf16_with_index(
    rope: &Rope,
    byte_offset: u32,
    index: Option<&Utf16Index>,
) -> ScodeResult<u32> {
    let units = byte_to_utf16_usize_with_index(rope, byte_offset as usize, index)?;
    u32_from_usize(units, "utf16 offset")
}

#[inline]
pub(crate) fn utf16_to_byte_with_index(
    rope: &Rope,
    utf16_offset: u32,
    index: Option<&Utf16Index>,
) -> ScodeResult<u32> {
    let byte = utf16_to_byte_usize_with_index(rope, utf16_offset as usize, index)?;
    u32_from_usize(byte, "byte offset")
}

#[inline]
fn byte_to_utf16_walk(rope: &Rope, _is_ascii: bool, byte_offset: usize) -> ScodeResult<usize> {
    let len = rope.len_bytes();
    if rope.len_chars() == len {
        if byte_offset > len {
            return Err(err_out_of_bounds(format!(
                "byte offset {byte_offset} exceeds document length {len}"
            )));
        }
        return Ok(byte_offset);
    }
    if byte_offset > len {
        return Err(err_out_of_bounds(format!(
            "byte offset {byte_offset} exceeds document length {len}"
        )));
    }
    if byte_offset == 0 {
        return Ok(0);
    }
    if byte_offset == len {
        return Ok(rope.len_utf16_cu());
    }
    let (chunk, chunk_byte_start, chunk_char_start, _) = rope.chunk_at_byte(byte_offset);
    let local = byte_offset - chunk_byte_start;
    if local < chunk.len() && (chunk.as_bytes()[local] & 0xC0) == 0x80 {
        return Err(err_invalid(format!(
            "byte offset {byte_offset} is not a char boundary"
        )));
    }
    let prefix = &chunk.as_bytes()[..local.min(chunk.len())];
    let base = if chunk_char_start == 0 {
        0
    } else {
        rope.try_char_to_utf16_cu(chunk_char_start).map_err(|_| {
            err_out_of_bounds(format!(
                "byte offset {byte_offset} exceeds document length {len}"
            ))
        })?
    };
    Ok(base + utf16_len_bytes(prefix))
}

#[inline]
fn utf16_to_byte_walk(rope: &Rope, _is_ascii: bool, utf16_offset: usize) -> ScodeResult<usize> {
    let len_bytes = rope.len_bytes();
    if rope.len_chars() == len_bytes {
        if utf16_offset > len_bytes {
            return Err(err_out_of_bounds(format!(
                "utf16 offset {utf16_offset} exceeds document length {len_bytes}"
            )));
        }
        return Ok(utf16_offset);
    }
    let len_utf16 = rope.len_utf16_cu();
    if utf16_offset > len_utf16 {
        return Err(err_out_of_bounds(format!(
            "utf16 offset {utf16_offset} exceeds document utf16 length {len_utf16}"
        )));
    }
    if utf16_offset == 0 {
        return Ok(0);
    }
    if utf16_offset == len_utf16 {
        return Ok(rope.len_bytes());
    }
    let chars = rope.try_utf16_cu_to_char(utf16_offset).map_err(|_| {
        err_out_of_bounds(format!(
            "utf16 offset {utf16_offset} exceeds document utf16 length {len_utf16}"
        ))
    })?;
    let (byte, back) = char_boundary_info(rope, chars)?;
    if back != utf16_offset {
        return Err(err_invalid(format!(
            "utf16 offset {utf16_offset} splits a surrogate pair"
        )));
    }
    Ok(byte)
}

#[inline]
pub(crate) fn byte_to_utf16_with(
    rope: &Rope,
    is_ascii: bool,
    byte_offset: u32,
) -> ScodeResult<u32> {
    let _ = is_ascii;
    // ASCII fast path inline: a leaf function for the common case, with no
    // hop through the usize core (which exists for the index/walk paths).
    let len = rope.len_bytes();
    if rope.len_chars() == len {
        return if byte_offset as usize > len {
            Err(err_out_of_bounds(format!(
                "byte offset {byte_offset} exceeds document length {len}"
            )))
        } else {
            Ok(byte_offset)
        };
    }
    let units = byte_to_utf16_usize_with_index(rope, byte_offset as usize, None)?;
    u32_from_usize(units, "utf16 offset")
}

#[inline]
pub(crate) fn utf16_to_byte_with(
    rope: &Rope,
    is_ascii: bool,
    utf16_offset: u32,
) -> ScodeResult<u32> {
    let _ = is_ascii;
    // ASCII fast path inline: a leaf function for the common case, with no
    // hop through the usize core (which exists for the index/walk paths).
    let len = rope.len_bytes();
    if rope.len_chars() == len {
        return if utf16_offset as usize > len {
            Err(err_out_of_bounds(format!(
                "utf16 offset {utf16_offset} exceeds document length {len}"
            )))
        } else {
            Ok(utf16_offset)
        };
    }
    let byte = utf16_to_byte_usize_with_index(rope, utf16_offset as usize, None)?;
    u32_from_usize(byte, "byte offset")
}

/// Converts a rope byte offset to a UTF-16 offset. The
/// `is_ascii` argument is retained for compatibility but never
/// trusted: the ASCII flag is verified against the rope in O(1),
/// so a stale `true` on a Unicode rope still yields exact offsets.
pub fn byte_to_utf16(rope: &Rope, is_ascii: bool, byte_offset: u32) -> ScodeResult<u32> {
    byte_to_utf16_with(rope, is_ascii, byte_offset)
}

/// Converts a rope UTF-16 offset to a byte offset, rejecting
/// surrogate splits with `E_PARSE`. As in [`byte_to_utf16`], the
/// ASCII flag is verified against the rope, never trusted.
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
    _is_ascii: bool,
    line_starts: &[u32],
    byte_offset: u32,
) -> ScodeResult<LineCol> {
    byte_to_line_col_with_index(rope, line_starts, byte_offset, None)
}

pub(crate) fn byte_to_line_col_with_index(
    rope: &Rope,
    line_starts: &[u32],
    byte_offset: u32,
    index: Option<&Utf16Index>,
) -> ScodeResult<LineCol> {
    let ascii = rope_is_ascii(rope);
    let byte = byte_offset as usize;
    if let Some(ix) = index.filter(|ix| ix.matches_rope(rope)) {
        ix.validate_byte_indexed(byte)?;
    } else {
        validate_byte(rope, byte)?;
    }
    let line = line_index_for_byte(line_starts, byte);
    let start = line_starts.get(line).map_or(0, |&s| s as usize);
    let column = if ascii {
        byte.saturating_sub(start)
    } else {
        byte_to_utf16_usize_with_index(rope, byte, index)?
            .saturating_sub(byte_to_utf16_usize_with_index(rope, start, index)?)
    };
    Ok(LineCol {
        line: u32_from_usize(line, "line")?,
        column_utf16: u32_from_usize(column, "column")?,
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
    _is_ascii: bool,
    line_starts: &[u32],
    pos: LineCol,
) -> ScodeResult<u32> {
    line_col_to_byte_with_index(rope, line_starts, pos, None)
}

pub(crate) fn line_col_to_byte_with_index(
    rope: &Rope,
    line_starts: &[u32],
    pos: LineCol,
    index: Option<&Utf16Index>,
) -> ScodeResult<u32> {
    let ascii = rope_is_ascii(rope);
    let start_byte = line_start_byte(line_starts, pos.line)?;
    let bound = line_bound_byte(line_starts, pos.line, rope.len_bytes());
    if ascii {
        let byte = start_byte
            .checked_add(pos.column_utf16 as usize)
            .ok_or_else(|| err_invalid("line column overflow".to_string()))?;
        if byte > bound {
            return Err(err_out_of_bounds(format!(
                "column {} exceeds length of line {}",
                pos.column_utf16, pos.line
            )));
        }
        return u32_from_usize(byte, "byte offset");
    }
    let start_utf16 = byte_to_utf16_usize_with_index(rope, start_byte, index)?;
    let bound_utf16 = byte_to_utf16_usize_with_index(rope, bound, index)?;
    let target = start_utf16
        .checked_add(pos.column_utf16 as usize)
        .ok_or_else(|| err_invalid("line column overflow".to_string()))?;
    if target > bound_utf16 {
        return Err(err_out_of_bounds(format!(
            "column {} exceeds length of line {}",
            pos.column_utf16, pos.line
        )));
    }
    let byte = utf16_to_byte_usize_with_index(rope, target, index)?;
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
/// Walks rope chunks once in document order, counting UTF-16 units
/// per chunk segment with SWAR instead of decoding char by char.
struct ForwardCursor<'a> {
    chunks: ropey::iter::Chunks<'a>,
    cur: Option<&'a str>,
    chunk_start_byte: usize,
    byte_pos: usize,
    utf16_pos: usize,
    line_starts: &'a [u32],
    line_idx: usize,
    line_start_utf16: usize,
    track_lines: bool,
}

impl<'a> ForwardCursor<'a> {
    fn new(rope: &'a Rope, line_starts: &'a [u32], track_lines: bool) -> Self {
        let mut chunks = rope.chunks();
        let cur = chunks.next();
        Self {
            chunks,
            cur,
            chunk_start_byte: 0,
            byte_pos: 0,
            utf16_pos: 0,
            line_starts,
            line_idx: 0,
            line_start_utf16: 0,
            track_lines,
        }
    }

    fn next_line_start(&self) -> usize {
        if self.track_lines {
            self.line_starts
                .get(self.line_idx + 1)
                .map_or(usize::MAX, |&s| s as usize)
        } else {
            usize::MAX
        }
    }

    fn sync_line(&mut self) {
        if !self.track_lines {
            return;
        }
        while self.line_idx + 1 < self.line_starts.len() {
            let next = self.line_starts[self.line_idx + 1] as usize;
            if next > self.byte_pos {
                break;
            }
            self.line_idx += 1;
            self.line_start_utf16 = self.utf16_pos;
        }
    }

    fn advance_to_byte(&mut self, target: usize) -> ScodeResult<()> {
        while self.byte_pos < target {
            if self.track_lines {
                self.sync_line();
            }
            let Some(chunk) = self.cur else {
                return Err(err_out_of_bounds(format!(
                    "byte offset {target} exceeds document length"
                )));
            };
            let chunk_end = self.chunk_start_byte + chunk.len();
            if self.byte_pos >= chunk_end {
                self.chunk_start_byte = chunk_end;
                self.cur = self.chunks.next();
                continue;
            }
            let mut seg_end = target.min(chunk_end);
            if self.track_lines {
                seg_end = seg_end.min(self.next_line_start());
            }
            if seg_end <= self.byte_pos {
                self.sync_line();
                continue;
            }
            if seg_end == target && seg_end < chunk_end {
                let b = chunk.as_bytes()[seg_end - self.chunk_start_byte];
                if (b & 0xC0) == 0x80 {
                    return Err(err_invalid(format!(
                        "byte offset {target} is not a char boundary"
                    )));
                }
            }
            let local_start = self.byte_pos - self.chunk_start_byte;
            let local_end = seg_end - self.chunk_start_byte;
            self.utf16_pos += utf16_len_bytes(&chunk.as_bytes()[local_start..local_end]);
            self.byte_pos = seg_end;
            if self.track_lines {
                self.sync_line();
            }
        }
        Ok(())
    }

    fn advance_to_utf16(&mut self, target: usize) -> ScodeResult<()> {
        while self.utf16_pos < target {
            if self.track_lines {
                self.sync_line();
            }
            let Some(chunk) = self.cur else {
                return Err(err_out_of_bounds(format!(
                    "utf16 offset {target} exceeds document utf16 length"
                )));
            };
            let chunk_end = self.chunk_start_byte + chunk.len();
            if self.byte_pos >= chunk_end {
                self.chunk_start_byte = chunk_end;
                self.cur = self.chunks.next();
                continue;
            }
            let mut seg_end = chunk_end;
            if self.track_lines {
                seg_end = seg_end.min(self.next_line_start());
            }
            if seg_end <= self.byte_pos {
                self.sync_line();
                continue;
            }
            let local_start = self.byte_pos - self.chunk_start_byte;
            let local_end = seg_end - self.chunk_start_byte;
            let segment = &chunk.as_bytes()[local_start..local_end];
            let seg_units = utf16_len_bytes(segment);
            let needed = target - self.utf16_pos;
            if seg_units <= needed {
                self.utf16_pos += seg_units;
                self.byte_pos = seg_end;
                if self.track_lines {
                    self.sync_line();
                }
            } else {
                let consumed = consume_utf16_prefix(segment, needed, target)?;
                self.byte_pos += consumed;
                self.utf16_pos = target;
                if self.track_lines {
                    self.sync_line();
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn batch_byte_to_line_col_with(
    rope: &Rope,
    _is_ascii: bool,
    line_starts: &[u32],
    sorted_byte_offsets: &[u32],
    out: &mut Vec<LineCol>,
) -> ScodeResult<()> {
    out.clear();
    let ascii = rope_is_ascii(rope);
    if !is_sorted_bytes(sorted_byte_offsets) {
        for &byte in sorted_byte_offsets {
            out.push(byte_to_line_col_with(rope, ascii, line_starts, byte)?);
        }
        return Ok(());
    }
    if ascii {
        if let Some(&last) = sorted_byte_offsets.last()
            && (last as usize) > rope.len_bytes()
        {
            for &byte in sorted_byte_offsets {
                out.push(byte_to_line_col_with(rope, ascii, line_starts, byte)?);
            }
            return Ok(());
        }
        let n = line_starts.len();
        let mut line = 0usize;
        for &byte in sorted_byte_offsets {
            let off = byte as usize;
            if line + 1 < n && (line_starts[line + 1] as usize) <= off {
                if line + 32 < n && (line_starts[line + 24] as usize) <= off {
                    let idx = line
                        + 1
                        + line_starts[line + 1..].partition_point(|&s| (s as usize) <= off);
                    line = idx.saturating_sub(1);
                } else {
                    while line + 1 < n && (line_starts[line + 1] as usize) <= off {
                        line += 1;
                    }
                }
            }
            let start = line_starts.get(line).map_or(0, |&s| s as usize);
            out.push(LineCol {
                line: u32_from_usize(line, "line")?,
                column_utf16: u32_from_usize(off.saturating_sub(start), "column")?,
            });
        }
        return Ok(());
    }
    let mut cursor = ForwardCursor::new(rope, line_starts, true);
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
    _is_ascii: bool,
    line_starts: &[u32],
    sorted_positions: &[LineCol],
    out: &mut Vec<u32>,
) -> ScodeResult<()> {
    out.clear();
    let ascii = rope_is_ascii(rope);
    if !is_sorted_line_cols(sorted_positions) {
        for &pos in sorted_positions {
            out.push(line_col_to_byte_with(rope, ascii, line_starts, pos)?);
        }
        return Ok(());
    }
    if ascii {
        for &pos in sorted_positions {
            let start_byte = line_start_byte(line_starts, pos.line)?;
            let bound = line_bound_byte(line_starts, pos.line, rope.len_bytes());
            let byte = start_byte
                .checked_add(pos.column_utf16 as usize)
                .ok_or_else(|| err_invalid("line column overflow".to_string()))?;
            if byte > bound {
                return Err(err_out_of_bounds(format!(
                    "column {} exceeds length of line {}",
                    pos.column_utf16, pos.line
                )));
            }
            out.push(u32_from_usize(byte, "byte offset")?);
        }
        return Ok(());
    }
    let mut cursor = ForwardCursor::new(rope, line_starts, true);
    for &pos in sorted_positions {
        let start_byte = line_start_byte(line_starts, pos.line)?;
        let bound = line_bound_byte(line_starts, pos.line, rope.len_bytes());
        if start_byte > cursor.byte_pos {
            cursor.advance_to_byte(start_byte)?;
        } else if cursor.line_idx != pos.line as usize {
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
    _is_ascii: bool,
    line_starts: &[u32],
    sorted_byte_offsets: &[u32],
    out: &mut Vec<u32>,
) -> ScodeResult<()> {
    out.clear();
    let ascii = rope_is_ascii(rope);
    if !is_sorted_bytes(sorted_byte_offsets) {
        for &byte in sorted_byte_offsets {
            out.push(byte_to_utf16_with(rope, ascii, byte)?);
        }
        return Ok(());
    }
    if ascii {
        if let Some(&last) = sorted_byte_offsets.last()
            && (last as usize) > rope.len_bytes()
        {
            for &byte in sorted_byte_offsets {
                out.push(byte_to_utf16_with(rope, ascii, byte)?);
            }
            return Ok(());
        }
        out.extend_from_slice(sorted_byte_offsets);
        return Ok(());
    }
    let mut cursor = ForwardCursor::new(rope, line_starts, false);
    for &byte in sorted_byte_offsets {
        cursor.advance_to_byte(byte as usize)?;
        out.push(u32_from_usize(cursor.utf16_pos, "utf16 offset")?);
    }
    Ok(())
}

pub(crate) fn batch_utf16_to_byte_with(
    rope: &Rope,
    _is_ascii: bool,
    line_starts: &[u32],
    sorted_utf16_offsets: &[u32],
    out: &mut Vec<u32>,
) -> ScodeResult<()> {
    out.clear();
    let ascii = rope_is_ascii(rope);
    if !is_sorted_bytes(sorted_utf16_offsets) {
        for &unit in sorted_utf16_offsets {
            out.push(utf16_to_byte_with(rope, ascii, unit)?);
        }
        return Ok(());
    }
    if ascii {
        if let Some(&last) = sorted_utf16_offsets.last()
            && (last as usize) > rope.len_bytes()
        {
            for &unit in sorted_utf16_offsets {
                out.push(utf16_to_byte_with(rope, ascii, unit)?);
            }
            return Ok(());
        }
        out.extend_from_slice(sorted_utf16_offsets);
        return Ok(());
    }
    let mut cursor = ForwardCursor::new(rope, line_starts, false);
    for &unit in sorted_utf16_offsets {
        cursor.advance_to_utf16(unit as usize)?;
        out.push(u32_from_usize(cursor.byte_pos, "byte offset")?);
    }
    Ok(())
}
fn rope_line_start_byte(rope: &Rope, line: u32) -> ScodeResult<usize> {
    let n = rope.len_lines();
    if (line as usize) >= n {
        return Err(err_out_of_bounds(format!(
            "line {line} exceeds document line count {n}"
        )));
    }
    rope.try_line_to_byte(line as usize)
        .map_err(|_| err_out_of_bounds(format!("line {line} exceeds document line count {n}")))
}

fn rope_line_bound_byte(rope: &Rope, line: u32) -> usize {
    let n = rope.len_lines();
    if (line as usize) + 1 < n {
        rope.try_line_to_byte(line as usize + 1)
            .unwrap_or_else(|_| rope.len_bytes())
    } else {
        rope.len_bytes()
    }
}

/// Rope-native byte -> `(line, column_utf16)`. Equivalent to
/// [`byte_to_line_col_with`] when `exotic_breaks == 0` (ropey's
/// line index then matches the explicit `\n`/`\r\n`/`\r` table).
/// The ASCII flag is verified against the rope, never trusted.
#[allow(dead_code)]
pub(crate) fn byte_to_line_col_rope(
    rope: &Rope,
    _is_ascii: bool,
    byte_offset: u32,
) -> ScodeResult<LineCol> {
    let ascii = rope_is_ascii(rope);
    let byte = byte_offset as usize;
    validate_byte(rope, byte)?;
    let line = rope.try_byte_to_line(byte).map_err(|_| {
        err_out_of_bounds(format!(
            "byte offset {byte} exceeds document length {}",
            rope.len_bytes()
        ))
    })?;
    let start = rope_line_start_byte(rope, u32_from_usize(line, "line")?)?;
    let column = if ascii {
        byte.saturating_sub(start)
    } else {
        byte_to_utf16_usize(rope, ascii, byte)?
            .saturating_sub(byte_to_utf16_usize(rope, ascii, start)?)
    };
    Ok(LineCol {
        line: u32_from_usize(line, "line")?,
        column_utf16: u32_from_usize(column, "column")?,
    })
}

/// Rope-native `(line, column_utf16)` -> byte. See
/// [`byte_to_line_col_rope`] for the equivalence precondition.
#[allow(dead_code)]
pub(crate) fn line_col_to_byte_rope(
    rope: &Rope,
    _is_ascii: bool,
    pos: LineCol,
) -> ScodeResult<u32> {
    let ascii = rope_is_ascii(rope);
    let start_byte = rope_line_start_byte(rope, pos.line)?;
    let bound = rope_line_bound_byte(rope, pos.line);
    if ascii {
        let byte = start_byte
            .checked_add(pos.column_utf16 as usize)
            .ok_or_else(|| err_invalid("line column overflow".to_string()))?;
        if byte > bound {
            return Err(err_out_of_bounds(format!(
                "column {} exceeds length of line {}",
                pos.column_utf16, pos.line
            )));
        }
        return u32_from_usize(byte, "byte offset");
    }
    let start_utf16 = byte_to_utf16_usize(rope, ascii, start_byte)?;
    let bound_utf16 = byte_to_utf16_usize(rope, ascii, bound)?;
    let target = start_utf16
        .checked_add(pos.column_utf16 as usize)
        .ok_or_else(|| err_invalid("line column overflow".to_string()))?;
    if target > bound_utf16 {
        return Err(err_out_of_bounds(format!(
            "column {} exceeds length of line {}",
            pos.column_utf16, pos.line
        )));
    }
    let byte = utf16_to_byte_usize(rope, ascii, target)?;
    if byte > bound {
        return Err(err_out_of_bounds(format!(
            "column {} exceeds length of line {}",
            pos.column_utf16, pos.line
        )));
    }
    u32_from_usize(byte, "byte offset")
}

/// Rope-native UTF-16 offset -> `(line, column_utf16)`.
#[allow(dead_code)]
pub(crate) fn utf16_to_line_col_rope(
    rope: &Rope,
    is_ascii: bool,
    utf16_offset: u32,
) -> ScodeResult<LineCol> {
    let byte = utf16_to_byte_with(rope, is_ascii, utf16_offset)?;
    byte_to_line_col_rope(rope, is_ascii, byte)
}

/// Rope-native `(line, column_utf16)` -> UTF-16 offset.
#[allow(dead_code)]
pub(crate) fn line_col_to_utf16_rope(
    rope: &Rope,
    is_ascii: bool,
    pos: LineCol,
) -> ScodeResult<u32> {
    let byte = line_col_to_byte_rope(rope, is_ascii, pos)?;
    byte_to_utf16_with(rope, is_ascii, byte)
}

/// Rope-native byte -> `(line, column_byte)`.
#[allow(dead_code)]
pub(crate) fn byte_to_line_col_byte_rope(
    rope: &Rope,
    byte_offset: u32,
) -> ScodeResult<LineColByte> {
    let byte = byte_offset as usize;
    validate_byte(rope, byte)?;
    let line = rope.try_byte_to_line(byte).map_err(|_| {
        err_out_of_bounds(format!(
            "byte offset {byte} exceeds document length {}",
            rope.len_bytes()
        ))
    })?;
    let line_u32 = u32_from_usize(line, "line")?;
    let start = rope_line_start_byte(rope, line_u32)?;
    Ok(LineColByte {
        line: line_u32,
        column_byte: u32_from_usize(byte.saturating_sub(start), "column")?,
    })
}

/// Rope-native `(line, column_byte)` -> byte.
#[allow(dead_code)]
pub(crate) fn line_col_byte_to_byte_rope(rope: &Rope, pos: LineColByte) -> ScodeResult<u32> {
    let start_byte = rope_line_start_byte(rope, pos.line)?;
    let bound = rope_line_bound_byte(rope, pos.line);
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

fn batch_byte_to_line_col_rope_ascii_dense(
    rope: &Rope,
    offsets: &[u32],
    out: &mut Vec<LineCol>,
) -> ScodeResult<()> {
    let len = rope.len_bytes();
    let mut idx = 0usize;
    let mut line = 0usize;
    let mut line_start = 0usize;
    let mut pos = 0usize;
    let mut pending_cr = false;
    macro_rules! resolve_before {
        ($bound:expr) => {
            while idx < offsets.len() && (offsets[idx] as usize) < $bound {
                let off = offsets[idx] as usize;
                out.push(LineCol {
                    line: u32_from_usize(line, "line")?,
                    column_utf16: u32_from_usize(off - line_start, "column")?,
                });
                idx += 1;
            }
        };
    }
    for chunk in rope.chunks() {
        let bytes = chunk.as_bytes();
        if bytes.is_empty() {
            continue;
        }
        let mut rest_start = 0usize;
        if pending_cr {
            if bytes[0] == b'\n' {
                let ns = pos + 1;
                resolve_before!(ns);
                line += 1;
                line_start = ns;
                rest_start = 1;
            } else {
                let ns = pos;
                resolve_before!(ns);
                line += 1;
                line_start = ns;
            }
            pending_cr = false;
        }
        while let Some(hit_rel) = memchr::memchr2(b'\n', b'\r', &bytes[rest_start..]) {
            let hit = rest_start + hit_rel;
            if bytes[hit] == b'\r' {
                if hit + 1 < bytes.len() {
                    let ns = if bytes[hit + 1] == b'\n' {
                        rest_start = hit + 2;
                        pos + hit + 2
                    } else {
                        rest_start = hit + 1;
                        pos + hit + 1
                    };
                    resolve_before!(ns);
                    line += 1;
                    line_start = ns;
                } else {
                    pending_cr = true;
                    rest_start = hit + 1;
                }
            } else {
                rest_start = hit + 1;
                let ns = pos + hit + 1;
                resolve_before!(ns);
                line += 1;
                line_start = ns;
            }
        }
        pos += bytes.len();
    }
    if pending_cr {
        let ns = pos;
        resolve_before!(ns);
        line += 1;
        line_start = ns;
    }
    while idx < offsets.len() {
        let off = offsets[idx] as usize;
        if off > len {
            return Err(err_out_of_bounds(format!(
                "byte offset {off} exceeds document length {len}"
            )));
        }
        out.push(LineCol {
            line: u32_from_usize(line, "line")?,
            column_utf16: u32_from_usize(off - line_start, "column")?,
        });
        idx += 1;
    }
    Ok(())
}
/// Rope-native batch byte -> `(line, column_utf16)`. ASCII sorted
/// dense inputs take a single `memchr` pass over the chunks; sparse
/// inputs use ropey's per-item line index. Unicode sorted inputs
/// build the line table once and take the SWAR forward cursor.
#[allow(dead_code)]
pub(crate) fn batch_byte_to_line_col_rope(
    rope: &Rope,
    _is_ascii: bool,
    offsets: &[u32],
    out: &mut Vec<LineCol>,
) -> ScodeResult<()> {
    out.clear();
    let ascii = rope_is_ascii(rope);
    if !is_sorted_bytes(offsets) {
        for &byte in offsets {
            out.push(byte_to_line_col_rope(rope, ascii, byte)?);
        }
        return Ok(());
    }
    if !ascii {
        let starts = line_starts_for_rope(rope);
        return batch_byte_to_line_col_with(rope, ascii, &starts, offsets, out);
    }
    let sparse = offsets
        .last()
        .is_some_and(|&last| (last as usize) / offsets.len().max(1) > 128);
    if sparse {
        for &byte in offsets {
            out.push(byte_to_line_col_rope(rope, ascii, byte)?);
        }
        return Ok(());
    }
    batch_byte_to_line_col_rope_ascii_dense(rope, offsets, out)
}

/// Rope-native batch `(line, column_utf16)` -> byte. ASCII uses
/// ropey's per-item line index; Unicode builds the line table once
/// and takes the SWAR forward cursor.
#[allow(dead_code)]
pub(crate) fn batch_line_col_to_byte_rope(
    rope: &Rope,
    _is_ascii: bool,
    positions: &[LineCol],
    out: &mut Vec<u32>,
) -> ScodeResult<()> {
    out.clear();
    let ascii = rope_is_ascii(rope);
    if !is_sorted_line_cols(positions) {
        for &pos in positions {
            out.push(line_col_to_byte_rope(rope, ascii, pos)?);
        }
        return Ok(());
    }
    if ascii {
        for &pos in positions {
            let start_byte = rope_line_start_byte(rope, pos.line)?;
            let bound = rope_line_bound_byte(rope, pos.line);
            let byte = start_byte
                .checked_add(pos.column_utf16 as usize)
                .ok_or_else(|| err_invalid("line column overflow".to_string()))?;
            if byte > bound {
                return Err(err_out_of_bounds(format!(
                    "column {} exceeds length of line {}",
                    pos.column_utf16, pos.line
                )));
            }
            out.push(u32_from_usize(byte, "byte offset")?);
        }
        return Ok(());
    }
    let starts = line_starts_for_rope(rope);
    batch_line_col_to_byte_with(rope, ascii, &starts, positions, out)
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
    utf16_index_cache: OnceLock<Utf16Index>,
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
            utf16_index_cache: OnceLock::new(),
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

    /// Lazily built cumulative UTF-16 index over this snapshot's
    /// rope. Only built on the Unicode paths below; ASCII
    /// conversions keep their O(1) form and never build it. The
    /// rope is never mutated through this immutable snapshot, so
    /// the index stays instance-matched for its lifetime.
    fn utf16_index(&self) -> &Utf16Index {
        self.utf16_index_cache
            .get_or_init(|| Utf16Index::build(&self.rope))
    }

    /// Converts a byte offset to a UTF-16 offset (O(1) if ASCII).
    pub fn byte_to_utf16(&self, byte_offset: u32) -> ScodeResult<u32> {
        if self.is_ascii {
            byte_to_utf16_with(&self.rope, self.is_ascii, byte_offset)
        } else {
            byte_to_utf16_with_index(&self.rope, byte_offset, Some(self.utf16_index()))
        }
    }

    /// Converts a UTF-16 offset to a byte offset (O(1) if ASCII).
    pub fn utf16_to_byte(&self, utf16_offset: u32) -> ScodeResult<u32> {
        if self.is_ascii {
            utf16_to_byte_with(&self.rope, self.is_ascii, utf16_offset)
        } else {
            utf16_to_byte_with_index(&self.rope, utf16_offset, Some(self.utf16_index()))
        }
    }

    /// Converts a byte offset to (line, column_utf16).
    pub fn byte_to_line_col(&self, byte_offset: u32) -> ScodeResult<LineCol> {
        if self.is_ascii {
            byte_to_line_col_with(&self.rope, self.is_ascii, &self.line_starts, byte_offset)
        } else {
            byte_to_line_col_with_index(
                &self.rope,
                &self.line_starts,
                byte_offset,
                Some(self.utf16_index()),
            )
        }
    }

    /// Converts (line, column_utf16) to a byte offset.
    pub fn line_col_to_byte(&self, pos: LineCol) -> ScodeResult<u32> {
        if self.is_ascii {
            line_col_to_byte_with(&self.rope, self.is_ascii, &self.line_starts, pos)
        } else {
            line_col_to_byte_with_index(
                &self.rope,
                &self.line_starts,
                pos,
                Some(self.utf16_index()),
            )
        }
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
    fn assert_same<T: std::fmt::Debug + PartialEq>(
        a: ScodeResult<T>,
        b: ScodeResult<T>,
        ctx: &str,
    ) {
        match (a, b) {
            (Ok(x), Ok(y)) => assert_eq!(x, y, "{ctx}"),
            (Err(_), Err(_)) => {}
            (a, b) => panic!("result mismatch for {ctx}: {a:?} vs {b:?}"),
        }
    }

    #[test]
    fn swar_counters_match_scalar_on_pseudo_random_bytes() {
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as u8
        };
        for len in [0usize, 1, 7, 8, 9, 31, 32, 33, 63, 64, 100, 257] {
            let bytes: Vec<u8> = (0..len).map(|_| next()).collect();
            let cont: usize = bytes.iter().filter(|&&b| (b & 0xC0) == 0x80).count();
            let leads: usize = bytes.iter().filter(|&&b| b >= 0xF0).count();
            assert_eq!(count_continuation_bytes(&bytes), cont, "len {len}");
            assert_eq!(utf16_len_bytes(&bytes), len - cont + leads, "len {len}");
        }
    }

    #[test]
    fn local_helpers_match_char_indices() {
        for text in ["", "abc", "a中🦀é\nxyz", "🦀🦀🦀"] {
            let bytes = text.as_bytes();
            let boundaries: Vec<(usize, usize, usize)> = std::iter::once((0, 0, 0))
                .chain(
                    text.char_indices()
                        .scan((0usize, 0usize), |(b, u), (bi, ch)| {
                            *b = bi;
                            *u += ch.len_utf16();
                            Some((bi + ch.len_utf8(), *u, text[..bi].chars().count() + 1))
                        }),
                )
                .collect();
            for &(byte, units, local_char) in &boundaries {
                assert_eq!(
                    local_byte_and_utf16(bytes, local_char),
                    (byte, units),
                    "{text:?} @{local_char}"
                );
                assert_eq!(
                    consume_utf16_prefix(bytes, units, units).unwrap(),
                    byte,
                    "{text:?} @{units}"
                );
            }
            let total = utf16_len_bytes(bytes);
            if text.contains('\u{1f980}') {
                assert!(consume_utf16_prefix(bytes, 1, 1).is_err() || text.starts_with('a'));
            }
            assert_eq!(
                consume_utf16_prefix(bytes, total, total).unwrap(),
                bytes.len()
            );
        }
        assert!(consume_utf16_prefix("🦀x".as_bytes(), 1, 1).is_err());
    }

    #[test]
    fn scan_chunks_handles_crlf_split_across_chunks() {
        let scan = scan_chunks_impl(["a\r", "\nb\r", "\nc\r"].into_iter(), true);
        assert_eq!(scan.line_starts, vec![0, 3, 6, 8]);
        assert_eq!(scan.exotic_breaks, 0);
        let scan2 = scan_chunks_impl(["\u{b}x", "y\u{2028}z"].into_iter(), true);
        assert_eq!(scan2.exotic_breaks, 2);
        let eol = detect_eol_chunks(["a\r", "\nb"].into_iter());
        assert_eq!(eol, EolKind::CrLf);
    }

    #[test]
    fn stale_is_ascii_true_on_unicode_rope_is_exact_unit() {
        let text = "a中🦀\r\nb";
        let rope = Rope::from_str(text);
        assert!(!rope_is_ascii(&rope));
        let starts = line_starts_for_rope(&rope);
        for (byte, _) in text.char_indices() {
            let b = byte as u32;
            assert_eq!(
                byte_to_utf16_with(&rope, true, b).unwrap(),
                byte_to_utf16_with(&rope, false, b).unwrap()
            );
            assert_same(
                byte_to_line_col_with(&rope, true, &starts, b),
                byte_to_line_col_with(&rope, false, &starts, b),
                "byte_to_line_col stale",
            );
        }
        // Mid-char byte (inside 中 at bytes 1..4) must error even with stale true.
        assert!(byte_to_utf16_with(&rope, true, 2).is_err());
        assert!(byte_to_line_col_with(&rope, true, &starts, 2).is_err());
        // Surrogate split (🦀 units 2..4) must error even with stale true.
        assert!(utf16_to_byte_with(&rope, true, 3).is_err());
        assert_eq!(
            line_col_to_byte_with(&rope, true, &starts, LineCol::new(0, 2)).unwrap(),
            line_col_to_byte_with(&rope, false, &starts, LineCol::new(0, 2)).unwrap()
        );
    }

    #[test]
    fn count_exotic_slice_matches_rope_and_str() {
        for text in [
            "",
            "abc",
            "a\u{b}\u{c}\u{85}\u{2028}\u{2029}中🦀",
            "x\n\r\n",
        ] {
            let rope = Rope::from_str(text);
            let slice = rope.slice(..);
            assert_eq!(
                count_exotic_breaks_slice(slice),
                count_exotic_breaks_rope(&rope),
                "{text:?}"
            );
            assert_eq!(
                count_exotic_breaks_slice(slice),
                count_exotic_breaks_str(text),
                "{text:?}"
            );
        }
    }

    #[test]
    fn rope_native_matches_with_exhaustively_when_no_exotics() {
        let texts = [
            "",
            "a",
            "hello\nworld\n",
            "a\r\nb\rc\n",
            "a中🦀éx\r\ny\rz\n",
            "\n\n",
            "trailing\r\n",
            "trailing\r",
            "no breaks 中🦀",
            "\r\n\r\n",
            "x\ny\r\nz\r",
        ];
        for text in texts {
            let rope = Rope::from_str(text);
            let scan = scan_rope(&rope);
            assert_eq!(scan.exotic_breaks, 0, "{text:?}");
            let starts = &scan.line_starts;
            let ascii = rope_is_ascii(&rope);
            // Every byte offset, valid or not (incl. mid-char / mid-CRLF).
            for byte in 0..=(text.len() as u32 + 1) {
                assert_same(
                    byte_to_line_col_rope(&rope, true, byte),
                    byte_to_line_col_with(&rope, ascii, starts, byte),
                    &format!("{text:?} byte_to_line_col @{byte}"),
                );
                assert_same(
                    byte_to_line_col_byte_rope(&rope, byte),
                    byte_to_line_col_byte_with(&rope, starts, byte),
                    &format!("{text:?} byte_to_line_col_byte @{byte}"),
                );
            }
            assert_same(
                byte_to_line_col_rope(&rope, true, u32::MAX),
                byte_to_line_col_with(&rope, ascii, starts, u32::MAX),
                "byte_to_line_col MAX",
            );
            // Every UTF-16 offset, incl. surrogate splits.
            let total_utf16 = text.encode_utf16().count() as u32;
            for unit in 0..=(total_utf16 + 1) {
                assert_same(
                    utf16_to_line_col_rope(&rope, true, unit),
                    utf16_to_line_col_with(&rope, ascii, starts, unit),
                    &format!("{text:?} utf16_to_line_col @{unit}"),
                );
            }
            // Every (line, col) in and around range, UTF-16 and byte cols.
            let nlines = starts.len() as u32;
            for line in 0..=(nlines + 1) {
                for col in 0..=24u32 {
                    let pos = LineCol::new(line, col);
                    assert_same(
                        line_col_to_byte_rope(&rope, true, pos),
                        line_col_to_byte_with(&rope, ascii, starts, pos),
                        &format!("{text:?} line_col_to_byte {pos:?}"),
                    );
                    assert_same(
                        line_col_to_utf16_rope(&rope, true, pos),
                        line_col_to_utf16_with(&rope, ascii, starts, pos),
                        &format!("{text:?} line_col_to_utf16 {pos:?}"),
                    );
                    let posb = LineColByte::new(line, col);
                    assert_same(
                        line_col_byte_to_byte_rope(&rope, posb),
                        line_col_byte_to_byte_with(&rope, starts, posb),
                        &format!("{text:?} line_col_byte_to_byte {posb:?}"),
                    );
                }
            }
            // Sorted batches over all char boundaries.
            let boundary_bytes: Vec<u32> = text
                .char_indices()
                .map(|(b, _)| b as u32)
                .chain(std::iter::once(text.len() as u32))
                .collect();
            let mut out_rope: Vec<LineCol> = Vec::new();
            let mut out_with: Vec<LineCol> = Vec::new();
            batch_byte_to_line_col_rope(&rope, true, &boundary_bytes, &mut out_rope).unwrap();
            batch_byte_to_line_col_with(&rope, ascii, starts, &boundary_bytes, &mut out_with)
                .unwrap();
            assert_eq!(out_rope, out_with, "{text:?} batch sorted");
            let mut reversed = boundary_bytes.clone();
            reversed.reverse();
            batch_byte_to_line_col_rope(&rope, true, &reversed, &mut out_rope).unwrap();
            batch_byte_to_line_col_with(&rope, ascii, starts, &reversed, &mut out_with).unwrap();
            assert_eq!(out_rope, out_with, "{text:?} batch reversed");
            // Sparse sorted batch (stride over a longer repeated text is
            // covered by boundary batch; add a far-apart pair here).
            if text.len() > 8 {
                let sparse = [0u32, text.len() as u32];
                batch_byte_to_line_col_rope(&rope, true, &sparse, &mut out_rope).unwrap();
                batch_byte_to_line_col_with(&rope, ascii, starts, &sparse, &mut out_with).unwrap();
                assert_eq!(out_rope, out_with, "{text:?} batch sparse");
            }
            // Batch line_col -> byte over positions derived from boundaries.
            let positions: Vec<LineCol> = boundary_bytes
                .iter()
                .map(|&b| byte_to_line_col_with(&rope, ascii, starts, b).unwrap())
                .collect();
            let mut b_rope: Vec<u32> = Vec::new();
            let mut b_with: Vec<u32> = Vec::new();
            batch_line_col_to_byte_rope(&rope, true, &positions, &mut b_rope).unwrap();
            batch_line_col_to_byte_with(&rope, ascii, starts, &positions, &mut b_with).unwrap();
            assert_eq!(b_rope, b_with, "{text:?} batch_line_col sorted");
            let mut rev_pos = positions.clone();
            rev_pos.reverse();
            batch_line_col_to_byte_rope(&rope, true, &rev_pos, &mut b_rope).unwrap();
            batch_line_col_to_byte_with(&rope, ascii, starts, &rev_pos, &mut b_with).unwrap();
            assert_eq!(b_rope, b_with, "{text:?} batch_line_col reversed");
            // Batch OOB: prior results are retained before the error.
            let mut bad = boundary_bytes.clone();
            bad.push(text.len() as u32 + 100);
            let r1 = batch_byte_to_line_col_rope(&rope, true, &bad, &mut out_rope);
            let r2 = batch_byte_to_line_col_with(&rope, ascii, starts, &bad, &mut out_with);
            assert!(r1.is_err() && r2.is_err(), "{text:?} batch OOB");
            assert_eq!(out_rope, out_with, "{text:?} batch OOB out");
        }
    }
    #[test]
    fn utf16_index_matches_naive_and_walk() {
        let long = "a\u{4e2d}\u{1f980}e\u{301}\r\n".repeat(1500);
        for text in [
            "",
            "a",
            "hello",
            "a\u{4e2d}\u{1f980}\r\nb\rc\u{b}d\u{2028}e\u{85}f",
            "\r\n\r\n",
            long.as_str(),
        ] {
            let rope = Rope::from_str(text);
            let ix = Utf16Index::build(&rope);
            assert!(ix.matches_rope(&rope), "len {}", text.len());
            assert_eq!(ix.len_bytes, text.len());
            assert_eq!(ix.len_chars, text.chars().count());
            assert_eq!(ix.len_utf16, text.encode_utf16().count());
            assert_eq!(ix.block_bytes.len(), ix.block_utf16.len());
            if text.len() > UTF16_INDEX_BLOCK_BYTES {
                assert!(ix.block_bytes.len() > 1);
            }
            for byte in 0..=(text.len() + 1) {
                let naive = if byte <= text.len() && text.is_char_boundary(byte) {
                    Ok(text[..byte].encode_utf16().count())
                } else {
                    Err(())
                };
                let got = ix.byte_to_utf16(&rope, byte).map_err(|_| ());
                assert_eq!(got, naive, "byte {byte} in {}-byte text", text.len());
                let walk = byte_to_utf16_walk(&rope, false, byte).map_err(|_| ());
                assert_eq!(got, walk, "walk mismatch at byte {byte}");
                let via_with =
                    byte_to_utf16_usize_with_index(&rope, byte, Some(&ix)).map_err(|_| ());
                assert_eq!(got, via_with, "with_index mismatch at byte {byte}");
            }
            let total = text.encode_utf16().count();
            let mut boundaries: Vec<usize> = Vec::new();
            {
                let mut units = 0usize;
                for (_b, ch) in text.char_indices() {
                    boundaries.push(units);
                    units += ch.len_utf16();
                }
                boundaries.push(units);
            }
            for unit in 0..=(total + 1) {
                let naive = if let Some(pos) = boundaries.iter().position(|&u| u == unit) {
                    let byte = text.char_indices().nth(pos).map_or(text.len(), |(b, _)| b);
                    Ok(byte)
                } else {
                    Err(())
                };
                let got = ix.utf16_to_byte(&rope, unit).map_err(|_| ());
                assert_eq!(got, naive, "unit {unit} in {}-byte text", text.len());
                let walk = utf16_to_byte_walk(&rope, false, unit).map_err(|_| ());
                assert_eq!(got, walk, "walk mismatch at unit {unit}");
                let via_with =
                    utf16_to_byte_usize_with_index(&rope, unit, Some(&ix)).map_err(|_| ());
                assert_eq!(got, via_with, "with_index mismatch at unit {unit}");
            }
            let coords = DocCoords::new(text);
            for (byte, _) in text.char_indices() {
                let u = coords.byte_to_utf16(byte as u32).unwrap();
                assert_eq!(coords.utf16_to_byte(u).unwrap(), byte as u32);
            }
            assert_eq!(
                coords.byte_to_utf16(text.len() as u32).unwrap() as usize,
                total
            );
        }
    }

    #[test]
    fn utf16_index_stale_after_rope_edit_falls_back() {
        let mut rope = Rope::from_str("abcd\u{4e2d}xyz");
        let ix = Utf16Index::build(&rope);
        assert!(ix.matches_rope(&rope));
        assert_eq!(ix.byte_to_utf16(&rope, 4).unwrap(), 4);
        rope.remove(0..4);
        rope.insert(0, "\u{1f980}");
        assert!(!ix.matches_rope(&rope));
        assert_eq!(ix.byte_to_utf16(&rope, 4).unwrap(), 2);
        assert_eq!(ix.utf16_to_byte(&rope, 2).unwrap(), 4);
        let fresh = Utf16Index::build(&rope);
        assert!(fresh.matches_rope(&rope));
        assert_eq!(fresh.byte_to_utf16(&rope, 4).unwrap(), 2);
    }

    #[test]
    fn cached_utf16_path_invalidation_same_length_swap() {
        let mut rope = Rope::from_str("abcd\u{4e2d}xyz");
        assert_eq!(byte_to_utf16_usize(&rope, false, 4).unwrap(), 4);
        assert_eq!(utf16_to_byte_usize(&rope, false, 4).unwrap(), 4);
        rope.remove(0..4);
        rope.insert(0, "\u{1f980}");
        assert_eq!(byte_to_utf16_usize(&rope, false, 4).unwrap(), 2);
        assert_eq!(utf16_to_byte_usize(&rope, false, 2).unwrap(), 4);
        assert!(utf16_to_byte_usize(&rope, false, 1).is_err());
        let mut ascii = Rope::from_str("abcd");
        assert_eq!(byte_to_utf16_usize(&ascii, false, 4).unwrap(), 4);
        ascii.remove(0..1);
        ascii.insert(0, "\u{4e2d}");
        assert_eq!(byte_to_utf16_usize(&ascii, false, 3).unwrap(), 1);
    }
}
