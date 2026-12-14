//! Multi-tier diff engine: common prefix/suffix fast path,
//! narrowed-window line diff with `imara-diff` over borrowed line
//! slices, and a content-defined-chunking (CDC) diff for documents
//! over `DocumentConfig::diff_byte_cap`.
//!
//! Edit convention (one convention everywhere in scode-doc): edits
//! are in pre-edit (base document) coordinates, ascending and
//! non-overlapping — the LSP `TextEdit` convention. Applying them
//! to the base reproduces the new text exactly; see
//! [`apply_edits_to_string`] and [`apply_byte_edits_to_rope`], which
//! validate fully before mutating and apply back-to-front so base
//! offsets stay exact while they run.
//!
//! Correctness invariant (unconditional): for every pair of valid
//! UTF-8 strings, applying the produced byte edits (or UTF-16
//! edits) to the old text yields the new text byte-for-byte.
//! Tiers 2 and 3 both run the zero-allocation streaming
//! `verify_whole` on their edits and fall back to the single
//! `prefix..old_mid_end` replacement on any mismatch, so a
//! window-boundary or chunk-hash error degrades to one coarse
//! edit instead of a wrong one.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use imara_diff::{Algorithm, Token};
use ropey::Rope;
use scode_proto::{
    ByteEdit, ByteEditList, DocumentConfig, EditList, ScodeError, ScodeResult, TextEdit,
};

use crate::coords;
use crate::hash::FastHasher64;

/// One content-defined chunk of a large-document middle span:
/// its absolute start byte in its own document, its length, and
/// the 4-lane `FastHasher64` hash of its bytes.
struct CdcChunk {
    start: u32,
    len: u32,
    hash: u64,
}

/// Reusable diff workspace: the `imara-diff` state, token vectors,
/// the chunk-token interner and scratch buffers all survive across
/// edits, so steady-state keystrokes allocate only for the
/// replacement texts themselves. Interners never retain tokens
/// across calls: the tier-3 interner is cleared at the start of
/// every tier-3 diff (capacity kept, entries dropped) and the
/// tier-2 line map is a per-call local over borrowed slices.
#[derive(Default)]
pub struct DiffScratch {
    diff: imara_diff::Diff,
    before_offsets: Vec<usize>,
    after_offsets: Vec<usize>,
    old_window_buf: Vec<u8>,
    block_interner: HashMap<(u64, u32), Token>,
    before_tokens: Vec<Token>,
    after_tokens: Vec<Token>,
    old_chunks: Vec<CdcChunk>,
    new_chunks: Vec<CdcChunk>,
}

impl DiffScratch {
    /// Creates an empty scratch workspace.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Drops all retained token/chunk buffers and interner entries
    /// (capacities are kept). Nothing from a previous diff's
    /// content is retained.
    pub fn clear(&mut self) {
        self.before_offsets.clear();
        self.after_offsets.clear();
        self.old_window_buf.clear();
        self.block_interner.clear();
        self.before_tokens.clear();
        self.after_tokens.clear();
        self.old_chunks.clear();
        self.new_chunks.clear();
    }
}

/// Result of a diff: byte edits for the rope mirror and the
/// equivalent UTF-16 edits for LSP/editor consumers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffResult {
    /// Edits in pre-edit byte coordinates, ascending.
    pub byte_edits: ByteEditList,
    /// The same edits in pre-edit UTF-16 coordinates, ascending.
    pub utf16_edits: EditList,
    /// Whether the narrowed-window `imara-diff` line tier ran.
    pub used_imara: bool,
    /// Whether the large-file CDC tier ran.
    pub used_block_mode: bool,
}

impl DiffResult {
    /// Whether the diff changes nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.byte_edits.iter().all(ByteEdit::is_noop)
    }
}

const FAST_PATH_MAX_BYTES: usize = 4096;
/// Tier-3 CDC: minimum chunk size. The first 2 KiB of every chunk
/// is skipped without evaluating (or updating) the gear hash.
const CDC_MIN_BYTES: usize = 2048;
/// Tier-3 CDC: maximum chunk size (hard cut at a char boundary).
const CDC_MAX_BYTES: usize = 65_536;
/// Tier-3 CDC stream block size for hashing/gear evaluation.
const CDC_BLOCK_BYTES: usize = 32;
/// Tier-3 CDC: gear cuts are evaluated every 128 bytes (gear
/// table lookups are the hot-loop cost, so evaluating at every
/// 32-byte block would quadruple it for no better chunking).
/// The low 6 bits of the gear hash are tested (`== 0`): ~1 hit
/// per 64 evaluations => ~8 KiB average chunk past the 2 KiB
/// minimum, ~10 KiB overall.
const CDC_EVAL_STEP_BYTES: usize = 128;

/// Gear rolling-hash table (FastCDC-style): `h = (h << 1) + GEAR[b]`
/// per byte. Deterministic pseudo-random `u64` per byte value,
/// generated at compile time. Only the low 6 bits of the rolling
/// hash are tested for cuts (see `gear_low6`).
const GEAR: [u64; 256] = {
    let mut table = [0u64; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut x = (i as u64)
            .wrapping_add(1)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
        x ^= x >> 29;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 32;
        table[i] = x;
        i += 1;
    }
    table
};

/// Pair-combined gear table for the low 6 bits: entry
/// `b0 | b1 << 8` is `((GEAR[b0] << 1) + GEAR[b1]) & 0x3F`, the
/// contribution of two gear steps truncated to the tested bits.
/// Derived from `GEAR` at compile time; evaluating the gear
/// predicate then costs 3 pair lookups per evaluation instead
/// of 6 single-byte lookups.
static GEAR_PAIR_LOW6: [u8; 65536] = {
    let mut table = [0u8; 65536];
    let mut i = 0usize;
    while i < 65536 {
        let b0 = i & 0xFF;
        let b1 = (i >> 8) & 0xFF;
        table[i] = (((GEAR[b0] << 1).wrapping_add(GEAR[b1])) & 0x3F) as u8;
        i += 1;
    }
    table
};

fn is_continuation(b: u8) -> bool {
    (b & 0xC0) == 0x80
}

fn rope_byte_is_continuation(rope: &Rope, offset: usize) -> bool {
    rope.get_byte(offset).is_some_and(is_continuation)
}

/// Length of the common prefix of `a` and `b`: whole-slice `==`
/// fast path is the caller's; here 8-byte `u64` words are compared
/// and the first differing word is located with XOR +
/// `trailing_zeros() / 8`.
fn common_prefix_len(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let (a_words, _) = a[..n].as_chunks::<8>();
    let (b_words, _) = b[..n].as_chunks::<8>();
    for (index, (wa, wb)) in a_words.iter().zip(b_words.iter()).enumerate() {
        let xor = u64::from_le_bytes(*wa) ^ u64::from_le_bytes(*wb);
        if xor != 0 {
            return index * 8 + (xor.trailing_zeros() as usize) / 8;
        }
    }
    let mut i = a_words.len() * 8;
    while i < n {
        if a[i] != b[i] {
            return i;
        }
        i += 1;
    }
    n
}

/// Index of the last differing byte of equal-length `a`/`b`
/// (caller guarantees they differ): reverse 8-byte `u64` compare,
/// first-differing-from-the-end word located with XOR +
/// `leading_zeros() / 8`.
fn last_diff_byte(a: &[u8], b: &[u8]) -> usize {
    debug_assert_eq!(a.len(), b.len());
    let mut end = a.len();
    while end >= 8 {
        let wa = u64::from_le_bytes(a[end - 8..end].try_into().unwrap());
        let wb = u64::from_le_bytes(b[end - 8..end].try_into().unwrap());
        let xor = wa ^ wb;
        if xor != 0 {
            return end - 1 - (xor.leading_zeros() as usize) / 8;
        }
        end -= 8;
    }
    (0..end).rev().find(|&i| a[i] != b[i]).unwrap_or(0)
}

fn common_prefix(old: &Rope, new: &str) -> usize {
    let new_bytes = new.as_bytes();
    let mut prefix = 0usize;
    for chunk in old.chunks() {
        if prefix >= new_bytes.len() {
            break;
        }
        let chunk_bytes = chunk.as_bytes();
        let avail = &new_bytes[prefix..];
        let take = chunk_bytes.len().min(avail.len());
        let a = &chunk_bytes[..take];
        let b = &avail[..take];
        if a == b {
            prefix += take;
            if take < chunk_bytes.len() {
                break;
            }
            continue;
        }
        prefix += common_prefix_len(a, b);
        break;
    }
    // Align back to a char boundary in both texts (the shared prefix
    // bytes are identical, so this walks at most 3 bytes).
    while prefix > 0
        && ((prefix < new_bytes.len() && is_continuation(new_bytes[prefix]))
            || rope_byte_is_continuation(old, prefix))
    {
        prefix -= 1;
    }
    prefix
}

fn common_suffix(old: &Rope, new: &str, prefix: usize) -> usize {
    let new_bytes = new.as_bytes();
    let old_len = old.len_bytes();
    let new_len = new_bytes.len();
    let mut suffix = 0usize;
    let mut old_pos = old_len;
    let mut new_pos = new_len;
    // Walk rope chunks backwards with a single reverse cursor
    // (ropey's `Chunks::prev` keeps a tree stack, so each chunk
    // costs O(1) amortized instead of a fresh root-to-leaf
    // `chunk_at_byte` search per chunk). Chunks arrive in reverse
    // order, each ending exactly at the current `old_pos`.
    if old_pos > prefix && new_pos > prefix {
        let (mut iter, _, _, _) = old.chunks_at_byte(old_len);
        while old_pos > prefix && new_pos > prefix {
            let Some(chunk) = iter.prev() else {
                break;
            };
            let chunk_bytes = chunk.as_bytes();
            let limit = (old_pos - prefix).min(new_pos - prefix);
            let take = chunk_bytes.len().min(limit);
            let seg_old = &chunk_bytes[chunk_bytes.len() - take..];
            let seg_new = &new_bytes[new_pos - take..new_pos];
            if seg_old == seg_new {
                suffix += take;
                old_pos -= take;
                new_pos -= take;
                continue;
            }
            let last = last_diff_byte(seg_old, seg_new);
            suffix += take - last - 1;
            break;
        }
    }
    // Align the suffix start forward to a char boundary in both.
    while suffix > 0 {
        let old_start = old_len - suffix;
        let new_start = new_len - suffix;
        let bad_old = old_start < old_len && rope_byte_is_continuation(old, old_start);
        let bad_new = new_start < new_len && is_continuation(new_bytes[new_start]);
        if !bad_old && !bad_new {
            break;
        }
        suffix -= 1;
    }
    suffix
}

/// Converts byte edits (old-document coordinates) to the equivalent
/// UTF-16 edits. `E_PARSE` on out-of-bounds, non-char-boundary or
/// non-ascending edits; never panics.
pub fn convert_byte_edits_to_utf16(old: &Rope, edits: &[ByteEdit]) -> ScodeResult<EditList> {
    let is_ascii = coords::rope_is_ascii(old);
    let mut out = EditList::new();
    let mut prev_end: Option<u32> = None;
    for edit in edits {
        if edit.start_byte > edit.end_byte {
            return Err(ScodeError::invalid_range(format!(
                "byte edit start {} > end {}",
                edit.start_byte, edit.end_byte
            )));
        }
        if prev_end.is_some_and(|end| edit.start_byte < end) {
            return Err(ScodeError::invalid_range(
                "byte edits must be ascending and non-overlapping".to_string(),
            ));
        }
        prev_end = Some(edit.end_byte);
        out.push(TextEdit {
            start_utf16: coords::byte_to_utf16_with(old, is_ascii, edit.start_byte)?,
            end_utf16: coords::byte_to_utf16_with(old, is_ascii, edit.end_byte)?,
            new_text: edit.new_text.clone(),
        });
    }
    Ok(out)
}

fn finish_result(
    old: &Rope,
    new: &str,
    byte_edits: ByteEditList,
    used_imara: bool,
    used_block_mode: bool,
) -> DiffResult {
    match convert_byte_edits_to_utf16(old, &byte_edits) {
        Ok(utf16_edits) => DiffResult {
            byte_edits,
            utf16_edits,
            used_imara,
            used_block_mode,
        },
        Err(_) => {
            // Internally constructed edits are always valid; this
            // fallback exists so a bug can never silently break the
            // reconstruction invariant.
            let mut fallback = ByteEditList::new();
            fallback.push(ByteEdit {
                start_byte: 0,
                end_byte: crate::hash::u32_saturating(old.len_bytes()),
                new_text: Arc::from(new),
            });
            let utf16_edits = EditList::from(vec![TextEdit {
                start_utf16: 0,
                end_utf16: crate::hash::u32_saturating(old.len_utf16_cu()),
                new_text: Arc::from(new),
            }]);
            DiffResult {
                byte_edits: fallback,
                utf16_edits,
                used_imara,
                used_block_mode,
            }
        }
    }
}

fn single_edit(start_byte: usize, end_byte: usize, new_text: &str) -> ByteEditList {
    ByteEditList::from(vec![ByteEdit {
        start_byte: crate::hash::u32_saturating(start_byte),
        end_byte: crate::hash::u32_saturating(end_byte),
        new_text: Arc::from(new_text),
    }])
}

/// Expands `[mid_start, mid_end)` out to line boundaries with
/// STRICT inequalities: the window starts at the last line start
/// strictly `< mid_start` (or 0) and ends at the first line start
/// strictly `> mid_end` (or `total_len`).
///
/// Strictness is the Tier-2 symmetry fix: `mid_start`/`mid_end`
/// are the shared prefix / per-document suffix boundaries, and
/// the prefix and suffix bytes are identical in both documents,
/// so line starts inside those identical regions sit at equal
/// relative offsets in both. A line start exactly at a boundary
/// in only one document (e.g. `mid_end` is a line start in old
/// only because old's middle ends with `\n`, or `prefix` falls
/// between `\r` and `\n` in old CRLF vs new CR-only) must not be
/// picked asymmetrically; with strict inequalities both windows
/// start/end at equal relative offsets and the outside parts are
/// byte-for-byte identical.
fn expand_to_line_boundaries(
    line_starts: &[u32],
    mid_start: usize,
    mid_end: usize,
    total_len: usize,
) -> (usize, usize) {
    if line_starts.is_empty() {
        return (0, total_len);
    }
    let start_idx = line_starts.partition_point(|&s| (s as usize) < mid_start);
    let win_start = line_starts
        .get(start_idx.saturating_sub(1))
        .map_or(0, |&s| s as usize);
    let win_end = line_starts
        .iter()
        .find(|&&s| (s as usize) > mid_end)
        .map_or(total_len, |&s| s as usize);
    (
        win_start.min(mid_start),
        win_end.max(mid_end).min(total_len).max(win_start),
    )
}

/// Guards CRLF straddling at the tier-2 boundaries: if `prefix`
/// falls between `\r` and `\n` in either document, back it up by
/// one (shared coordinate, common prefix shrinks by one); if a
/// per-document `mid_end` falls between `\r` and `\n` in either
/// document, advance BOTH mid-ends by one (common suffix shrinks
/// by one on both sides, so the suffixes stay identical). After
/// this, no boundary splits a CRLF pair asymmetrically.
fn guard_crlf_straddles(
    old: &Rope,
    new: &str,
    prefix: &mut usize,
    old_mid_end: &mut usize,
    new_mid_end: &mut usize,
) {
    let new_bytes = new.as_bytes();
    while *prefix > 0 {
        let p = *prefix;
        let old_straddle = p < old.len_bytes()
            && old.get_byte(p - 1) == Some(b'\r')
            && old.get_byte(p) == Some(b'\n');
        let new_straddle =
            p < new_bytes.len() && new_bytes[p - 1] == b'\r' && new_bytes[p] == b'\n';
        if old_straddle || new_straddle {
            *prefix -= 1;
        } else {
            break;
        }
    }
    while *old_mid_end < old.len_bytes() && *new_mid_end < new_bytes.len() {
        let (om, nm) = (*old_mid_end, *new_mid_end);
        let old_straddle =
            om > 0 && old.get_byte(om - 1) == Some(b'\r') && old.get_byte(om) == Some(b'\n');
        let new_straddle = nm > 0 && new_bytes[nm - 1] == b'\r' && new_bytes[nm] == b'\n';
        if old_straddle || new_straddle {
            *old_mid_end += 1;
            *new_mid_end += 1;
        } else {
            break;
        }
    }
}

/// Fast `memchr`-driven line-start table for a byte slice
/// (`\n` / `\r\n` / `\r` breaks only; same table as
/// `coords::line_starts_for_str`).
fn fast_line_starts_bytes(bytes: &[u8]) -> Vec<u32> {
    let mut starts = vec![0u32];
    let mut iter = memchr::memchr2_iter(b'\n', b'\r', bytes).peekable();
    while let Some(pos) = iter.next() {
        if bytes[pos] == b'\r' {
            if iter.peek() == Some(&(pos + 1)) {
                iter.next();
                starts.push(crate::hash::u32_saturating(pos + 2));
            } else {
                starts.push(crate::hash::u32_saturating(pos + 1));
            }
        } else {
            starts.push(crate::hash::u32_saturating(pos + 1));
        }
    }
    starts
}

/// Fast `memchr`-driven line-start table for a rope (same table
/// as `coords::line_starts_for_rope`), handling a `\r` at a chunk
/// end whose `\n` starts the next chunk.
fn fast_line_starts_rope(rope: &Rope) -> Vec<u32> {
    let mut starts = vec![0u32];
    let mut offset = 0usize;
    let mut pending_cr = false;
    for chunk in rope.chunks() {
        let bytes = chunk.as_bytes();
        let mut idx = 0usize;
        if pending_cr && !bytes.is_empty() {
            if bytes[0] == b'\n' {
                starts.push(crate::hash::u32_saturating(offset + 1));
                idx = 1;
            } else {
                starts.push(crate::hash::u32_saturating(offset));
            }
            pending_cr = false;
        }
        if idx < bytes.len() {
            let mut iter = memchr::memchr2_iter(b'\n', b'\r', &bytes[idx..]).peekable();
            while let Some(rel) = iter.next() {
                let pos = idx + rel;
                let abs = offset + pos;
                if bytes[pos] == b'\r' {
                    if pos + 1 == bytes.len() {
                        pending_cr = true;
                    } else if bytes[pos + 1] == b'\n' {
                        iter.next();
                        starts.push(crate::hash::u32_saturating(abs + 2));
                    } else {
                        starts.push(crate::hash::u32_saturating(abs + 1));
                    }
                } else {
                    starts.push(crate::hash::u32_saturating(abs + 1));
                }
            }
        }
        offset += bytes.len();
    }
    if pending_cr {
        starts.push(crate::hash::u32_saturating(offset));
    }
    starts
}

/// Splits `bytes` into borrowed line segments (`\n`/`\r\n`/`\r`
/// terminated, partitioning the bytes) and interns each segment
/// as a borrowed `&[u8]` slice: zero per-line allocation. Fills
/// `offsets` (`[0, end_of_line_1, ...]`) and `tokens`.
fn intern_line_segments<'a>(
    bytes: &'a [u8],
    offsets: &mut Vec<usize>,
    tokens: &mut Vec<Token>,
    interner: &mut HashMap<&'a [u8], Token>,
) {
    offsets.clear();
    offsets.push(0);
    tokens.clear();
    let mut start = 0usize;
    let mut iter = memchr::memchr2_iter(b'\n', b'\r', bytes).peekable();
    while let Some(pos) = iter.next() {
        let end = if bytes[pos] == b'\r' {
            if iter.peek() == Some(&(pos + 1)) {
                iter.next();
                pos + 2
            } else {
                pos + 1
            }
        } else {
            pos + 1
        };
        let segment = &bytes[start..end];
        let next_id = u32::try_from(interner.len()).unwrap_or(u32::MAX);
        let token = *interner.entry(segment).or_insert(Token(next_id));
        tokens.push(token);
        offsets.push(end);
        start = end;
    }
    if start < bytes.len() {
        let segment = &bytes[start..];
        let next_id = u32::try_from(interner.len()).unwrap_or(u32::MAX);
        let token = *interner.entry(segment).or_insert(Token(next_id));
        tokens.push(token);
        offsets.push(bytes.len());
    }
}

/// Trims the common byte prefix/suffix inside one hunk, aligned to
/// char boundaries in both segments. Returns
/// `(trimmed_prefix, old_end, new_end)` relative to segment starts.
/// Prefix/suffix scans use the `u64`-word helpers, so trimming a
/// large hunk costs a `memcmp`-speed scan, not a byte loop.
fn trim_common_edges(old_seg: &[u8], new_seg: &[u8]) -> (usize, usize, usize) {
    let mut prefix = common_prefix_len(old_seg, new_seg);
    while prefix > 0
        && ((prefix < old_seg.len() && is_continuation(old_seg[prefix]))
            || (prefix < new_seg.len() && is_continuation(new_seg[prefix])))
    {
        prefix -= 1;
    }
    let max_suffix = old_seg.len().min(new_seg.len()) - prefix;
    let mut suffix = if max_suffix == 0 {
        0
    } else {
        let old_tail = &old_seg[old_seg.len() - max_suffix..];
        let new_tail = &new_seg[new_seg.len() - max_suffix..];
        if old_tail == new_tail {
            max_suffix
        } else {
            max_suffix - last_diff_byte(old_tail, new_tail) - 1
        }
    };
    while suffix > 0 {
        let old_start = old_seg.len() - suffix;
        let new_start = new_seg.len() - suffix;
        let bad_old = old_start < old_seg.len() && is_continuation(old_seg[old_start]);
        let bad_new = new_start < new_seg.len() && is_continuation(new_seg[new_start]);
        if !bad_old && !bad_new {
            break;
        }
        suffix -= 1;
    }
    (prefix, old_seg.len() - suffix, new_seg.len() - suffix)
}

/// Whether the rope bytes in `range` equal `bytes` exactly,
/// compared chunk-by-chunk with slice `==` (SIMD `memcmp`).
/// Zero allocation.
fn rope_slice_equals(old: &Rope, range: Range<usize>, bytes: &[u8]) -> bool {
    if range.end - range.start != bytes.len() {
        return false;
    }
    let mut offset = 0usize;
    for chunk in old.byte_slice(range).chunks() {
        let chunk_bytes = chunk.as_bytes();
        if &bytes[offset..offset + chunk_bytes.len()] != chunk_bytes {
            return false;
        }
        offset += chunk_bytes.len();
    }
    offset == bytes.len()
}

/// Zero-allocation streaming whole-document verification:
/// applying `edits` (absolute old coordinates) to `old` must
/// reproduce `new` byte-for-byte. Walks `old` and `new` in
/// lockstep across the gaps between edits (`rope.byte_slice(..)
/// .chunks()` vs `&new_bytes[..]` slice equality) and compares
/// each replacement text in place. Never materialises the
/// reconstructed document.
fn verify_whole(old: &Rope, new: &str, edits: &[ByteEdit]) -> bool {
    let new_bytes = new.as_bytes();
    let old_len = old.len_bytes();
    let mut cursor_old = 0usize;
    let mut cursor_new = 0usize;
    for edit in edits {
        let start = edit.start_byte as usize;
        let end = edit.end_byte as usize;
        if start < cursor_old || end < start || end > old_len {
            return false;
        }
        let gap = start - cursor_old;
        if cursor_new + gap > new_bytes.len() {
            return false;
        }
        if !rope_slice_equals(
            old,
            cursor_old..start,
            &new_bytes[cursor_new..cursor_new + gap],
        ) {
            return false;
        }
        cursor_new += gap;
        let text = edit.new_text.as_bytes();
        if cursor_new + text.len() > new_bytes.len()
            || &new_bytes[cursor_new..cursor_new + text.len()] != text
        {
            return false;
        }
        cursor_new += text.len();
        cursor_old = end;
    }
    let gap = old_len - cursor_old;
    cursor_new + gap == new_bytes.len()
        && rope_slice_equals(old, cursor_old..old_len, &new_bytes[cursor_new..])
}

#[allow(clippy::too_many_arguments)]
fn tier2_window_diff(
    old: &Rope,
    new: &str,
    old_line_starts: &[u32],
    prefix: usize,
    old_mid_end: usize,
    new_mid_end: usize,
    scratch: &mut DiffScratch,
) -> DiffResult {
    let mut prefix = prefix;
    let mut old_mid_end = old_mid_end;
    let mut new_mid_end = new_mid_end;
    guard_crlf_straddles(old, new, &mut prefix, &mut old_mid_end, &mut new_mid_end);

    let new_line_starts = fast_line_starts_bytes(new.as_bytes());
    let (old_win_start, old_win_end) =
        expand_to_line_boundaries(old_line_starts, prefix, old_mid_end, old.len_bytes());
    let (new_win_start, new_win_end) =
        expand_to_line_boundaries(&new_line_starts, prefix, new_mid_end, new.len());

    // Window symmetry + boundary validation: the outside-window
    // parts must be byte-identical in both documents, so starts
    // must agree absolutely and ends must agree relative to their
    // mid-ends, and the old bounds must be char boundaries (else
    // `byte_slice` could panic on a bogus caller table). Any
    // disagreement triggers a recompute from the rope itself; if
    // still asymmetric, whole-document windows are used.
    // `verify_whole` below remains the unconditional guard.
    let windows_ok = old_win_start == new_win_start
        && old_win_end - old_mid_end == new_win_end - new_mid_end
        && coords::is_byte_char_boundary(old, old_win_start)
        && coords::is_byte_char_boundary(old, old_win_end);
    let (old_win_start, old_win_end, new_win_start, new_win_end) = if windows_ok {
        (old_win_start, old_win_end, new_win_start, new_win_end)
    } else {
        let recomputed = fast_line_starts_rope(old);
        let (ows, owe) =
            expand_to_line_boundaries(&recomputed, prefix, old_mid_end, old.len_bytes());
        if ows == new_win_start && owe - old_mid_end == new_win_end - new_mid_end {
            (ows, owe, new_win_start, new_win_end)
        } else {
            (0, old.len_bytes(), 0, new.len())
        }
    };

    // Copy ONLY the narrowed old window into the reusable buffer
    // (cleared, capacity kept).
    let mut old_buf = std::mem::take(&mut scratch.old_window_buf);
    old_buf.clear();
    for chunk in old.byte_slice(old_win_start..old_win_end).chunks() {
        old_buf.extend_from_slice(chunk.as_bytes());
    }
    let new_window = &new[new_win_start..new_win_end];
    let new_window_bytes = new_window.as_bytes();

    // Borrowed line interning: `&[u8]` slices of the two windows
    // live across `compute_with`. The map is a per-call local, so
    // no line content is ever retained in `scratch` (the old
    // owned-`String` interner leaked for the life of the doc).
    let capacity = ((old_buf.len() + new_window_bytes.len()) / 64).clamp(64, 1 << 20);
    let mut interner: HashMap<&[u8], Token> = HashMap::with_capacity(capacity);
    intern_line_segments(
        &old_buf,
        &mut scratch.before_offsets,
        &mut scratch.before_tokens,
        &mut interner,
    );
    intern_line_segments(
        new_window_bytes,
        &mut scratch.after_offsets,
        &mut scratch.after_tokens,
        &mut interner,
    );
    let num_tokens = u32::try_from(interner.len()).unwrap_or(u32::MAX);
    drop(interner);

    let hunks: Vec<(Range<u32>, Range<u32>)> = {
        let DiffScratch {
            diff,
            before_tokens,
            after_tokens,
            ..
        } = &mut *scratch;
        diff.compute_with(
            Algorithm::Histogram,
            before_tokens,
            after_tokens,
            num_tokens,
        );
        diff.hunks().map(|h| (h.before, h.after)).collect()
    };

    let mut byte_edits = ByteEditList::new();
    for (before, after) in hunks {
        let old_rel_start = scratch.before_offsets[before.start as usize];
        let old_rel_end = scratch.before_offsets[before.end as usize];
        let new_rel_start = scratch.after_offsets[after.start as usize];
        let new_rel_end = scratch.after_offsets[after.end as usize];
        let old_seg = &old_buf[old_rel_start..old_rel_end];
        let new_seg = &new_window_bytes[new_rel_start..new_rel_end];
        let (trim_pre, old_used_end, new_used_end) = trim_common_edges(old_seg, new_seg);
        let start_byte = old_rel_start + trim_pre;
        let end_byte = old_rel_start + old_used_end;
        let new_slice = &new_window[new_rel_start + trim_pre..new_rel_start + new_used_end];
        if start_byte == end_byte && new_slice.is_empty() {
            continue;
        }
        byte_edits.push(ByteEdit {
            start_byte: crate::hash::u32_saturating(old_win_start + start_byte),
            end_byte: crate::hash::u32_saturating(old_win_start + end_byte),
            new_text: Arc::from(new_slice),
        });
    }

    // Unconditional whole-document verification (zero-alloc
    // streaming); ANY failure falls back to the single
    // `prefix..old_mid_end` replacement edit.
    if !verify_whole(old, new, &byte_edits) {
        byte_edits = single_edit(prefix, old_mid_end, &new[prefix..new_mid_end]);
    }
    scratch.old_window_buf = old_buf;
    finish_result(old, new, byte_edits, true, false)
}

/// Low 6 bits of the full Gear rolling hash at the end of
/// `block`.
///
/// Gear is `h = (h << 1) + GEAR[b]` per byte, reset at each cut
/// and not updated during the first `CDC_MIN_BYTES` of a chunk.
/// Only the low 6 bits are tested (`h & 0x3F == 0`, every
/// `CDC_EVAL_STEP_BYTES` bytes), and those bits depend only on
/// the last 6 bytes fed (older contributions are shifted out
/// mod 64), so the hot loop computes exactly those bits from
/// the block's last bytes via the pair-combined
/// `GEAR_PAIR_LOW6` table (derived from `GEAR`) instead of
/// maintaining the full `u64` state byte-by-byte. This is
/// mathematically the same predicate as maintaining the full
/// rolling hash and masking it at the same positions.
#[inline(always)]
fn gear_low6(block: &[u8; CDC_BLOCK_BYTES]) -> u8 {
    let w = u64::from_le_bytes(block[CDC_BLOCK_BYTES - 8..].try_into().unwrap());
    let p0 = u32::from(GEAR_PAIR_LOW6[((w >> 16) & 0xFFFF) as usize]);
    let p1 = u32::from(GEAR_PAIR_LOW6[((w >> 32) & 0xFFFF) as usize]);
    let p2 = u32::from(GEAR_PAIR_LOW6[((w >> 48) & 0xFFFF) as usize]);
    ((p0 << 4) + (p1 << 2) + p2) as u8 & 0x3F
}

/// Streaming CDC scanner over one middle span. Bytes are consumed
/// into 32-byte blocks (assembled across arbitrary rope-chunk
/// splits with a small carry buffer; the new-text side feeds its
/// single slice directly). Each completed block is fed into the
/// current chunk's 4-lane `FastHasher64` while hot; once the
/// chunk reaches `CDC_MIN_BYTES`, the gear predicate (and the
/// `CDC_MAX_BYTES` hard cut) is evaluated at block boundaries;
/// a cut that would land mid-char is delayed to the next block
/// boundary that lands on a char boundary, so cuts only ever
/// land on UTF-8 char boundaries.
/// Whether the 32-byte block ends exactly on a char boundary:
/// the last char in the block is complete within the block
/// (scan back over trailing continuation bytes to its lead byte
/// and check its length lands on the block end).
#[inline(always)]
fn block_ends_on_boundary(block: &[u8; CDC_BLOCK_BYTES]) -> bool {
    let mut i = CDC_BLOCK_BYTES;
    while i > 0 && is_continuation(block[i - 1]) {
        i -= 1;
    }
    if i == 0 {
        return false;
    }
    let lead = block[i - 1];
    let char_len = if lead < 0x80 {
        1
    } else if lead >= 0xF0 {
        4
    } else if lead >= 0xE0 {
        3
    } else {
        2
    };
    (i - 1) + char_len == CDC_BLOCK_BYTES
}

struct CdcScanner {
    hasher: FastHasher64,
    chunk_start: usize,
    chunk_len: usize,
    abs_pos: usize,
    block_buf: [u8; CDC_BLOCK_BYTES],
    block_len: usize,
    pending_cut: bool,
}

impl CdcScanner {
    fn new(start: usize) -> Self {
        Self {
            hasher: FastHasher64::new(),
            chunk_start: start,
            chunk_len: 0,
            abs_pos: start,
            block_buf: [0; CDC_BLOCK_BYTES],
            block_len: 0,
            pending_cut: false,
        }
    }

    #[inline(always)]
    fn process_block(&mut self, block: &[u8; CDC_BLOCK_BYTES], out: &mut Vec<CdcChunk>) {
        self.hasher.write_block(block);
        self.chunk_len += CDC_BLOCK_BYTES;
        if self.chunk_len < CDC_MIN_BYTES {
            return;
        }
        let want_cut = self.pending_cut
            || self.chunk_len >= CDC_MAX_BYTES
            || (self.chunk_len & (CDC_EVAL_STEP_BYTES - 1) == 0 && gear_low6(block) == 0);
        if !want_cut {
            return;
        }
        if !block_ends_on_boundary(block) {
            // Mid-char at this block boundary: delay the cut to
            // the next block boundary that lands on a boundary
            // (at most a few dozen bytes later). This avoids any
            // hasher snapshot/backtrack in the hot loop.
            self.pending_cut = true;
            return;
        }
        out.push(CdcChunk {
            start: crate::hash::u32_saturating(self.chunk_start),
            len: crate::hash::u32_saturating(self.chunk_len),
            hash: self.hasher.finish(),
        });
        self.hasher = FastHasher64::new();
        self.chunk_len = 0;
        self.chunk_start = self.abs_pos;
        self.pending_cut = false;
    }

    #[inline(always)]
    fn feed(&mut self, mut data: &[u8], out: &mut Vec<CdcChunk>) {
        while !data.is_empty() {
            if self.block_len > 0 {
                let take = (CDC_BLOCK_BYTES - self.block_len).min(data.len());
                self.block_buf[self.block_len..self.block_len + take]
                    .copy_from_slice(&data[..take]);
                self.block_len += take;
                self.abs_pos += take;
                data = &data[take..];
                if self.block_len == CDC_BLOCK_BYTES {
                    let block = self.block_buf;
                    self.block_len = 0;
                    self.process_block(&block, out);
                }
                continue;
            }
            let (blocks, remainder) = data.as_chunks::<CDC_BLOCK_BYTES>();
            for block in blocks {
                self.abs_pos += CDC_BLOCK_BYTES;
                self.process_block(block, out);
            }
            if remainder.is_empty() {
                break;
            }
            self.block_buf[..remainder.len()].copy_from_slice(remainder);
            self.block_len = remainder.len();
            self.abs_pos += remainder.len();
            break;
        }
    }

    fn finish(&mut self, out: &mut Vec<CdcChunk>) {
        if self.block_len > 0 {
            let n = self.block_len;
            let buf = self.block_buf;
            self.block_len = 0;
            self.hasher.write(&buf[..n]);
            self.chunk_len += n;
        }
        if self.chunk_len > 0 || out.is_empty() {
            out.push(CdcChunk {
                start: crate::hash::u32_saturating(self.chunk_start),
                len: crate::hash::u32_saturating(self.chunk_len),
                hash: self.hasher.finish(),
            });
        }
    }
}

fn cdc_tokenize_new(new_bytes: &[u8], start: usize, end: usize, out: &mut Vec<CdcChunk>) {
    out.clear();
    let mut scanner = CdcScanner::new(start);
    scanner.feed(&new_bytes[start..end], out);
    scanner.finish(out);
}

fn cdc_tokenize_old(old: &Rope, start: usize, end: usize, out: &mut Vec<CdcChunk>) {
    out.clear();
    let mut scanner = CdcScanner::new(start);
    for chunk in old.byte_slice(start..end).chunks() {
        scanner.feed(chunk.as_bytes(), out);
    }
    scanner.finish(out);
}

fn chunk_span(chunks: &[CdcChunk], range: &Range<u32>, fallback_end: usize) -> (usize, usize) {
    if range.is_empty() {
        let at = chunks
            .get(range.start as usize)
            .map_or(fallback_end, |c| c.start as usize);
        return (at, at);
    }
    let start = chunks
        .get(range.start as usize)
        .map_or(fallback_end, |c| c.start as usize);
    let end = chunks
        .get(range.end.saturating_sub(1) as usize)
        .map_or(fallback_end, |c| c.start as usize + c.len as usize);
    (start, end)
}

fn intern_cdc_chunks(
    chunks: &[CdcChunk],
    interner: &mut HashMap<(u64, u32), Token>,
    tokens: &mut Vec<Token>,
) {
    tokens.clear();
    for chunk in chunks {
        let key = (chunk.hash, chunk.len);
        let next_id = u32::try_from(interner.len()).unwrap_or(u32::MAX);
        let token = *interner.entry(key).or_insert_with(|| Token(next_id));
        tokens.push(token);
    }
}

#[allow(clippy::too_many_arguments)]
fn tier3_cdc_diff(
    old: &Rope,
    new: &str,
    prefix: usize,
    old_mid_end: usize,
    new_mid_end: usize,
    scratch: &mut DiffScratch,
) -> DiffResult {
    // CDC directly over the narrowed middle spans only: no
    // whole-document line-start scan. Old chunks stream over rope
    // chunks (no 10 MiB copy); each chunk is hashed with the
    // 4-lane hasher while its bytes are hot in the block loop.
    let mut old_chunks = std::mem::take(&mut scratch.old_chunks);
    let mut new_chunks = std::mem::take(&mut scratch.new_chunks);
    cdc_tokenize_old(old, prefix, old_mid_end, &mut old_chunks);
    cdc_tokenize_new(new.as_bytes(), prefix, new_mid_end, &mut new_chunks);

    // Clear the interner on every diff: capacities survive, but
    // no chunk token from a previous document is retained.
    scratch.block_interner.clear();
    let hunks: Vec<(Range<u32>, Range<u32>)> = {
        intern_cdc_chunks(
            &old_chunks,
            &mut scratch.block_interner,
            &mut scratch.before_tokens,
        );
        intern_cdc_chunks(
            &new_chunks,
            &mut scratch.block_interner,
            &mut scratch.after_tokens,
        );
        let DiffScratch {
            diff,
            before_tokens,
            after_tokens,
            block_interner,
            ..
        } = &mut *scratch;
        let num_tokens = u32::try_from(block_interner.len()).unwrap_or(u32::MAX);
        // Myers (not Histogram) for chunk tokens: on periodic
        // fixtures the token stream repeats every ~60 KiB and
        // Histogram's heuristic misaligns repeats into
        // multi-megabyte insert/delete pairs. Myers finds the
        // minimal token script (a handful of chunks per scattered
        // edit), which is cheap at ~10^3 tokens.
        diff.compute_with(Algorithm::Myers, before_tokens, after_tokens, num_tokens);
        diff.hunks().map(|h| (h.before, h.after)).collect()
    };

    let mut byte_edits = ByteEditList::new();
    for (before, after) in hunks {
        let (old_start, old_end) = chunk_span(&old_chunks, &before, old_mid_end);
        let (new_start, new_end) = chunk_span(&new_chunks, &after, new_mid_end);
        if old_start == old_end && new_start == new_end {
            continue;
        }
        // Copy only this hunk's old segment (reusable buffer) so
        // the hunk can be refined by byte prefix/suffix trimming.
        scratch.old_window_buf.clear();
        for chunk in old.byte_slice(old_start..old_end).chunks() {
            scratch.old_window_buf.extend_from_slice(chunk.as_bytes());
        }
        let new_seg = &new[new_start..new_end];
        let (trim_pre, old_used_end, new_used_end) =
            trim_common_edges(&scratch.old_window_buf, new_seg.as_bytes());
        let edit_start = old_start + trim_pre;
        let edit_end = old_start + old_used_end;
        let new_slice = &new_seg[trim_pre..new_used_end];
        if edit_start == edit_end && new_slice.is_empty() {
            continue;
        }
        byte_edits.push(ByteEdit {
            start_byte: crate::hash::u32_saturating(edit_start),
            end_byte: crate::hash::u32_saturating(edit_end),
            new_text: Arc::from(new_slice),
        });
    }

    if !verify_whole(old, new, &byte_edits) {
        byte_edits = single_edit(prefix, old_mid_end, &new[prefix..new_mid_end]);
    }
    scratch.old_chunks = old_chunks;
    scratch.new_chunks = new_chunks;
    finish_result(old, new, byte_edits, false, true)
}

/// Shape check for a caller-supplied line-start table: non-empty,
/// starts at 0, strictly increasing, and within the document.
/// (Char-boundary and symmetry checks for the two window bounds
/// actually used happen in tier 2, so a bogus table can never
/// cause a panic: worst case it is ignored and recomputed.)
fn is_valid_line_starts_shape(starts: &[u32], old_len: usize) -> bool {
    if starts.is_empty() || starts[0] != 0 {
        return false;
    }
    if starts[starts.len() - 1] as usize > old_len {
        return false;
    }
    starts.windows(2).all(|w| w[0] < w[1])
}

/// Diffs `old` against `new`, reusing `scratch` for the tier-2/3
/// workspaces. `old_line_starts` is the caller's line-start table
/// for `old` (used to expand the tier-2 window without rescanning);
/// pass an empty slice to have it computed here. The table is
/// validated (shape here, window bounds in tier 2): an unsorted,
/// out-of-bounds or mid-char table is ignored and recomputed,
/// never trusted blindly.
pub fn diff_ropes_with_line_starts(
    old: &Rope,
    new: &str,
    config: &DocumentConfig,
    scratch: &mut DiffScratch,
    old_line_starts: &[u32],
) -> DiffResult {
    let old_len = old.len_bytes();
    let new_len = new.len();
    let prefix = common_prefix(old, new);
    if prefix == old_len && old_len == new_len {
        return DiffResult::default();
    }

    let suffix = common_suffix(old, new, prefix);
    let old_mid_end = old_len - suffix;
    let new_mid_end = new_len - suffix;
    let old_mid_len = old_mid_end - prefix;
    let new_mid_len = new_mid_end - prefix;

    // Tier 1: one localised edit, or a pure insert/delete.
    if (old_mid_len <= FAST_PATH_MAX_BYTES && new_mid_len <= FAST_PATH_MAX_BYTES)
        || old_mid_len == 0
        || new_mid_len == 0
    {
        let edits = single_edit(prefix, old_mid_end, &new[prefix..new_mid_end]);
        return finish_result(old, new, edits, false, false);
    }

    // Tier 2: narrowed-window imara-diff within the byte cap.
    // The old line-start table is computed only here, only when
    // the caller's table is missing or malformed.
    if old_len <= config.diff_byte_cap && new_len <= config.diff_byte_cap {
        let owned_starts;
        let old_starts: &[u32] = if !old_line_starts.is_empty()
            && is_valid_line_starts_shape(old_line_starts, old_len)
        {
            old_line_starts
        } else {
            owned_starts = fast_line_starts_rope(old);
            &owned_starts
        };
        return tier2_window_diff(
            old,
            new,
            old_starts,
            prefix,
            old_mid_end,
            new_mid_end,
            scratch,
        );
    }

    // Tier 3: CDC chunk diff for large documents whose middle
    // span is still large after the tier-1 trim.
    tier3_cdc_diff(old, new, prefix, old_mid_end, new_mid_end, scratch)
}
/// Diffs `old` against `new`, computing the old line-start table
/// for the tier-2 window expansion.
pub fn diff_ropes(
    old: &Rope,
    new: &str,
    config: &DocumentConfig,
    scratch: &mut DiffScratch,
) -> DiffResult {
    diff_ropes_with_line_starts(old, new, config, scratch, &[])
}

/// Diffs two strings (convenience wrapper building a temporary
/// rope for `old`).
pub fn diff_strs(
    old: &str,
    new: &str,
    config: &DocumentConfig,
    scratch: &mut DiffScratch,
) -> DiffResult {
    let rope = Rope::from_str(old);
    diff_ropes(&rope, new, config, scratch)
}

/// Validates (ascending, non-overlapping, in-bounds, char-boundary)
/// and applies UTF-16 edits to a string, in pre-edit coordinates.
/// On error the input is untouched (a fresh string is built).
pub fn apply_edits_to_string(base: &str, edits: &[TextEdit]) -> ScodeResult<String> {
    let mut spans: Vec<(usize, usize, &str)> = Vec::with_capacity(edits.len());
    let mut prev_end_utf16: Option<u32> = None;
    for edit in edits {
        if edit.start_utf16 > edit.end_utf16 {
            return Err(ScodeError::invalid_range(format!(
                "text edit start {} > end {}",
                edit.start_utf16, edit.end_utf16
            )));
        }
        if prev_end_utf16.is_some_and(|end| edit.start_utf16 < end) {
            return Err(ScodeError::invalid_range(
                "text edits must be ascending and non-overlapping".to_string(),
            ));
        }
        prev_end_utf16 = Some(edit.end_utf16);
        let start = coords::utf16_to_byte_in_str(base, edit.start_utf16 as usize)?;
        let end = coords::utf16_to_byte_in_str(base, edit.end_utf16 as usize)?;
        if end < start {
            return Err(ScodeError::invalid_range(
                "text edit byte range inverted after conversion".to_string(),
            ));
        }
        spans.push((start, end, &edit.new_text));
    }
    let mut out = String::with_capacity(base.len());
    let mut cursor = 0usize;
    for (start, end, text) in spans {
        out.push_str(&base[cursor..start]);
        out.push_str(text);
        cursor = end;
    }
    out.push_str(&base[cursor..]);
    Ok(out)
}

/// Validates and applies byte edits to a string, in pre-edit
/// coordinates. On error nothing is returned and `base` is
/// untouched.
pub fn apply_byte_edits_to_string(base: &str, edits: &[ByteEdit]) -> ScodeResult<String> {
    let mut spans: Vec<(usize, usize, &str)> = Vec::with_capacity(edits.len());
    let mut prev_end: Option<u32> = None;
    for edit in edits {
        if edit.start_byte > edit.end_byte {
            return Err(ScodeError::invalid_range(format!(
                "byte edit start {} > end {}",
                edit.start_byte, edit.end_byte
            )));
        }
        if prev_end.is_some_and(|end| edit.start_byte < end) {
            return Err(ScodeError::invalid_range(
                "byte edits must be ascending and non-overlapping".to_string(),
            ));
        }
        prev_end = Some(edit.end_byte);
        let start = edit.start_byte as usize;
        let end = edit.end_byte as usize;
        if end > base.len() {
            return Err(ScodeError::out_of_bounds(format!(
                "byte edit end {end} exceeds string length {}",
                base.len()
            )));
        }
        if !base.is_char_boundary(start) || !base.is_char_boundary(end) {
            return Err(ScodeError::invalid_range(format!(
                "byte edit {start}..{end} is not on char boundaries"
            )));
        }
        spans.push((start, end, &edit.new_text));
    }
    let mut out = String::with_capacity(base.len());
    let mut cursor = 0usize;
    for (start, end, text) in spans {
        out.push_str(&base[cursor..start]);
        out.push_str(text);
        cursor = end;
    }
    out.push_str(&base[cursor..]);
    Ok(out)
}

/// Validates (ascending, non-overlapping, in-bounds, char-boundary)
/// all edits before mutating, then applies them back-to-front so
/// pre-edit byte offsets stay exact. On error the rope is
/// untouched.
pub fn apply_byte_edits_to_rope(rope: &mut Rope, edits: &[ByteEdit]) -> ScodeResult<()> {
    let mut spans: Vec<(usize, usize, Arc<str>)> = Vec::with_capacity(edits.len());
    let mut prev_end: Option<u32> = None;
    for edit in edits {
        if edit.start_byte > edit.end_byte {
            return Err(ScodeError::invalid_range(format!(
                "byte edit start {} > end {}",
                edit.start_byte, edit.end_byte
            )));
        }
        if prev_end.is_some_and(|end| edit.start_byte < end) {
            return Err(ScodeError::invalid_range(
                "byte edits must be ascending and non-overlapping".to_string(),
            ));
        }
        prev_end = Some(edit.end_byte);
        let start_chars = coords::validate_byte(rope, edit.start_byte as usize).map_err(|e| {
            ScodeError::invalid_range(format!(
                "byte edit start {}: {}",
                edit.start_byte, e.message
            ))
        })?;
        let end_chars = coords::validate_byte(rope, edit.end_byte as usize).map_err(|e| {
            ScodeError::invalid_range(format!("byte edit end {}: {}", edit.end_byte, e.message))
        })?;
        spans.push((start_chars, end_chars, edit.new_text.clone()));
    }
    for (start, end, text) in spans.iter().rev() {
        if end > start {
            rope.try_remove(*start..*end).map_err(|e| {
                ScodeError::invalid_range(format!("removing edited range failed: {e}"))
            })?;
        }
        if !text.is_empty() {
            rope.try_insert(*start, text).map_err(|e| {
                ScodeError::invalid_range(format!("inserting edited text failed: {e}"))
            })?;
        }
    }
    Ok(())
}

/// Validates and applies UTF-16 edits to a rope, in pre-edit
/// coordinates. On error the rope is untouched.
pub fn apply_utf16_edits_to_rope(rope: &mut Rope, edits: &[TextEdit]) -> ScodeResult<()> {
    let is_ascii = coords::rope_is_ascii(rope);
    let mut byte_edits = ByteEditList::new();
    let mut prev_end: Option<u32> = None;
    for edit in edits {
        if edit.start_utf16 > edit.end_utf16 {
            return Err(ScodeError::invalid_range(format!(
                "text edit start {} > end {}",
                edit.start_utf16, edit.end_utf16
            )));
        }
        if prev_end.is_some_and(|end| edit.start_utf16 < end) {
            return Err(ScodeError::invalid_range(
                "text edits must be ascending and non-overlapping".to_string(),
            ));
        }
        prev_end = Some(edit.end_utf16);
        byte_edits.push(ByteEdit {
            start_byte: coords::utf16_to_byte_with(rope, is_ascii, edit.start_utf16)?,
            end_byte: coords::utf16_to_byte_with(rope, is_ascii, edit.end_utf16)?,
            new_text: edit.new_text.clone(),
        });
    }
    apply_byte_edits_to_rope(rope, &byte_edits)
}

/// Alias for [`apply_utf16_edits_to_rope`].
pub fn apply_edits_to_rope(rope: &mut Rope, edits: &[TextEdit]) -> ScodeResult<()> {
    apply_utf16_edits_to_rope(rope, edits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(old: &str, new: &str) -> DiffResult {
        let config = DocumentConfig::default();
        let mut scratch = DiffScratch::new();
        let result = diff_strs(old, new, &config, &mut scratch);
        assert_eq!(
            apply_byte_edits_to_string(old, &result.byte_edits).unwrap(),
            new,
            "byte edits for {old:?} -> {new:?}"
        );
        assert_eq!(
            apply_edits_to_string(old, &result.utf16_edits).unwrap(),
            new,
            "utf16 edits for {old:?} -> {new:?}"
        );
        // Rope application must agree too.
        let mut rope = Rope::from_str(old);
        apply_byte_edits_to_rope(&mut rope, &result.byte_edits).unwrap();
        assert_eq!(rope.to_string(), new);
        result
    }

    #[test]
    fn diff_basic_cases() {
        assert!(check("", "").byte_edits.is_empty());
        assert!(check("abc", "abc").is_empty());
        check("", "inserted");
        check("deleted", "");
        check("hello world", "hello brave new world");
        check("a\u{4e2d}\u{1f980}b", "a\u{4e2d}X\u{1f980}c");
        check("line1\r\nline2\rline3\n", "line1\r\nchanged\rline3\n");
        check("\u{1f600}\u{1f600}", "\u{1f600}");
        // Multi-line scattered changes exercise tier 2.
        let old: String = (0..300)
            .map(|i| format!("line {i} contents here\n"))
            .collect();
        let mut new = old.clone();
        new = new.replacen("line 10 contents", "line TEN contents!", 1);
        new = new.replacen("line 250 contents", "line 250 changed entirely", 1);
        let result = check(&old, &new);
        assert!(result.used_imara, "expected tier 2: {result:?}");
        // Pure insertion of a large block is a single fast-path edit.
        let big_insert = format!("\n{}", "z".repeat(20_000));
        let result = check("start\nend\n", &format!("start{big_insert}\nend\n"));
        assert!(!result.used_imara && !result.used_block_mode);
        assert_eq!(result.byte_edits.len(), 1);
    }

    #[test]
    fn diff_block_mode_large() {
        let mut old = String::new();
        for i in 0..20_000 {
            old.push_str(&format!("line {i} some reasonably long content\n"));
        }
        let mut new = old.clone();
        // Scattered same-line-count replacements across ~700 KB.
        for marker in ["line 100 ", "line 5000 ", "line 12345 ", "line 19999 "] {
            let at = new.find(marker).unwrap();
            new.replace_range(at..at + marker.len(), "CHANGED ");
        }
        let config = DocumentConfig::default();
        let mut scratch = DiffScratch::new();
        let rope = Rope::from_str(&old);
        let result = diff_ropes(&rope, &new, &config, &mut scratch);
        assert!(result.used_block_mode, "{result:?}");
        assert!(!result.used_imara);
        assert_eq!(
            apply_byte_edits_to_string(&old, &result.byte_edits).unwrap(),
            new
        );
        assert_eq!(
            apply_edits_to_string(&old, &result.utf16_edits).unwrap(),
            new
        );
    }

    #[test]
    fn apply_rejects_invalid_without_panicking() {
        // Inverted, overlapping, out-of-bounds, non-boundary, split surrogate.
        assert!(
            apply_edits_to_string(
                "abc",
                &[TextEdit {
                    start_utf16: 2,
                    end_utf16: 1,
                    new_text: Arc::from("x"),
                }]
            )
            .is_err()
        );
        let overlapping = vec![
            TextEdit::replace(0, 2, "x").unwrap(),
            TextEdit::replace(1, 3, "y").unwrap(),
        ];
        assert!(apply_edits_to_string("abcd", &overlapping).is_err());
        assert!(apply_edits_to_string("abc", &[TextEdit::insert(99, "x")]).is_err());
        assert!(
            apply_edits_to_string(
                "\u{1f980}",
                &[TextEdit {
                    start_utf16: 1,
                    end_utf16: 1,
                    new_text: Arc::from("x"),
                }]
            )
            .is_err()
        );
        assert!(
            apply_byte_edits_to_string(
                "abc",
                &[ByteEdit {
                    start_byte: 3,
                    end_byte: 2,
                    new_text: Arc::from("x"),
                }]
            )
            .is_err()
        );
        assert!(apply_byte_edits_to_string("\u{4e2d}", &[ByteEdit::insert(1, "x")]).is_err());
        // Rope application leaves the rope untouched on error.
        let mut rope = Rope::from_str("abc");
        let bad = vec![ByteEdit::insert(50, "x")];
        assert!(apply_byte_edits_to_rope(&mut rope, &bad).is_err());
        assert_eq!(rope.to_string(), "abc");
    }

    #[test]
    fn interner_growth_bounded_across_diffs() {
        // Finding 5: the tier-3 chunk interner must not retain
        // tokens across diffs. Fifty diffs of distinct large
        // content through one scratch: the interner holds only
        // the current diff's chunk tokens (a few dozen for this
        // fixture size), never the cumulative total.
        let config = DocumentConfig::default();
        let mut scratch = DiffScratch::new();
        let mut first_len = 0usize;
        for seed in 0..50u32 {
            let mut old = String::with_capacity(320_000);
            for i in 0..9_000u32 {
                old.push_str(&format!("seed{seed} line {i} some content here\n"));
            }
            let mut new = old.clone();
            for marker in ["seed", "line 42", "line 4500", "line 8999"] {
                let at = new.find(marker).unwrap() + marker.len();
                new.replace_range(at..at + 1, if seed % 2 == 0 { "Z" } else { "Q" });
            }
            let rope = Rope::from_str(&old);
            let result = diff_ropes(&rope, &new, &config, &mut scratch);
            assert!(result.used_block_mode, "seed {seed}: {result:?}");
            assert_eq!(
                apply_byte_edits_to_string(&old, &result.byte_edits).unwrap(),
                new,
                "seed {seed}"
            );
            // Bounded by one diff's distinct chunks (<= ~300 here
            // at the 2 KiB minimum chunk size), never cumulative:
            // a leak would exceed 512 well before seed 50.
            assert!(
                scratch.block_interner.len() <= 512,
                "seed {seed}: interner grew to {} (first diff {})",
                scratch.block_interner.len(),
                first_len
            );
            if seed == 0 {
                first_len = scratch.block_interner.len();
            }
        }
    }
}
