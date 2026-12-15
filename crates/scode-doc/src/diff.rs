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
/// the CDC chunk hash of its bytes.
struct CdcChunk {
    start: u32,
    len: u32,
    hash: u64,
}

/// One tier-2 line-interner slot: a line's hash plus where its
/// bytes live during the current diff (which window buffer, byte
/// offset and length). It holds no borrowed content, so slots can
/// live in DiffScratch across calls; a generation bump at the
/// start of each tier-2 diff (and clear()) invalidates every
/// slot from the previous diff. Token equality is always verified
/// byte-for-byte against the window buffers, never by hash alone.
#[derive(Clone, Copy, Default)]
struct LineInternEntry {
    hash: u64,
    generation: u32,
    token: u32,
    start: u32,
    len: u32,
    from_new: bool,
}

/// Reusable diff workspace: the `imara-diff` state, token vectors,
/// the chunk-token interner and scratch buffers all survive across
/// edits, so steady-state keystrokes allocate only for the
/// replacement texts themselves. Interners never retain tokens
/// across calls: the tier-3 interner is cleared at the start of
/// every tier-3 diff (capacity kept, entries dropped), the tier-2
/// line table is invalidated by a generation bump at the start of
/// every tier-2 diff (entries hold only hashes/offsets, never
/// borrowed content), and every other buffer is cleared with its
/// capacity kept.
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
    old_line_starts: Vec<u32>,
    new_line_starts: Vec<u32>,
    line_table: Vec<LineInternEntry>,
    line_table_gen: u32,
    hunks: Vec<(Range<u32>, Range<u32>)>,
    myers_v: Vec<i32>,
    myers_trace: Vec<i32>,
    myers_removed: Vec<bool>,
    myers_added: Vec<bool>,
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
        self.old_line_starts.clear();
        self.new_line_starts.clear();
        for entry in &mut self.line_table {
            entry.generation = 0;
        }
        self.line_table_gen = 0;
        self.hunks.clear();
        self.myers_v.clear();
        self.myers_trace.clear();
        self.myers_removed.clear();
        self.myers_added.clear();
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
/// `coords::line_starts_for_str`). Fills (clears first) the
/// caller-owned buffer so the allocation is amortized in scratch.
fn fill_line_starts_bytes(bytes: &[u8], out: &mut Vec<u32>) {
    out.clear();
    out.push(0);
    let mut iter = memchr::memchr2_iter(b'\n', b'\r', bytes).peekable();
    while let Some(pos) = iter.next() {
        if bytes[pos] == b'\r' {
            if iter.peek() == Some(&(pos + 1)) && bytes[pos + 1] == b'\n' {
                iter.next();
                out.push(crate::hash::u32_saturating(pos + 2));
            } else {
                out.push(crate::hash::u32_saturating(pos + 1));
            }
        } else {
            out.push(crate::hash::u32_saturating(pos + 1));
        }
    }
}

/// Fast `memchr`-driven line-start table for a rope (same table
/// as `coords::line_starts_for_rope`), handling a `\r` at a chunk
/// end whose `\n` starts the next chunk. Fills (clears first) the
/// caller-owned buffer so the allocation is amortized in scratch.
fn fill_line_starts_rope(rope: &Rope, out: &mut Vec<u32>) {
    out.clear();
    out.push(0);
    let mut offset = 0usize;
    let mut pending_cr = false;
    for chunk in rope.chunks() {
        let bytes = chunk.as_bytes();
        let mut idx = 0usize;
        if pending_cr && !bytes.is_empty() {
            if bytes[0] == b'\n' {
                out.push(crate::hash::u32_saturating(offset + 1));
                idx = 1;
            } else {
                out.push(crate::hash::u32_saturating(offset));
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
                        out.push(crate::hash::u32_saturating(abs + 2));
                    } else {
                        out.push(crate::hash::u32_saturating(abs + 1));
                    }
                } else {
                    out.push(crate::hash::u32_saturating(abs + 1));
                }
            }
        }
        offset += bytes.len();
    }
    if pending_cr {
        out.push(crate::hash::u32_saturating(offset));
    }
}

/// Fast word-at-a-time line hash (length-mixed, murmur-finalized).
/// Used only for bucket choice and as an equality pre-filter in
/// the tier-2 line table: token equality is always verified
/// byte-for-byte, so a hash collision can only lengthen a probe
/// chain, never merge distinct lines.
fn hash_line(bytes: &[u8]) -> u64 {
    let mut h = (bytes.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
    let (words, tail) = bytes.as_chunks::<8>();
    for word in words {
        h ^= u64::from_le_bytes(*word).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h = h.rotate_left(27).wrapping_mul(0x94D0_49BB_1331_11EB);
    }
    if !tail.is_empty() {
        let mut last = 0u64;
        for (i, &b) in tail.iter().enumerate() {
            last |= u64::from(b) << (8 * i);
        }
        h ^= last.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h = h.rotate_left(27).wrapping_mul(0x94D0_49BB_1331_11EB);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    h ^= h >> 33;
    h = h.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    h ^= h >> 33;
    h
}

/// The bytes a line-table entry refers to in the current diff.
fn line_entry_bytes<'a>(entry: &LineInternEntry, old_buf: &'a [u8], new_buf: &'a [u8]) -> &'a [u8] {
    let buf = if entry.from_new { new_buf } else { old_buf };
    let start = entry.start as usize;
    &buf[start..start + entry.len as usize]
}

/// Grows the tier-2 line table to the next power of two (at
/// least 1024 slots, at least twice the live distinct count) and
/// rehashes the live (current-generation) entries into it by
/// their stored hashes. Called only when the table is meant to
/// grow, so in steady state interning allocates nothing.
fn grow_line_table(table: &mut Vec<LineInternEntry>, generation: u32, distinct: usize) {
    let need = distinct.saturating_add(1).saturating_mul(2);
    let mut new_len = table.len().saturating_mul(2).max(1024);
    while new_len < need {
        new_len = new_len.saturating_mul(2).max(1024);
    }
    let mut new_table = vec![LineInternEntry::default(); new_len];
    let mask = new_len - 1;
    for entry in table.iter() {
        if entry.generation != generation {
            continue;
        }
        let mut idx = (entry.hash as usize) & mask;
        while new_table[idx].generation == generation {
            idx = (idx + 1) & mask;
        }
        new_table[idx] = *entry;
    }
    *table = new_table;
}

/// Returns the interned token for one line segment, inserting it
/// into the scratch line table on first sight. Probing compares
/// candidate bytes from the two window buffers, so distinct
/// lines that merely share a hash keep distinct tokens.
#[allow(clippy::too_many_arguments)]
fn intern_line_segment(
    segment: &[u8],
    from_new: bool,
    start: usize,
    old_buf: &[u8],
    new_buf: &[u8],
    table: &mut Vec<LineInternEntry>,
    generation: u32,
    distinct: &mut usize,
) -> Token {
    let hash = hash_line(segment);
    'restart: loop {
        if table.is_empty() {
            grow_line_table(table, generation, *distinct);
        }
        let mask = table.len() - 1;
        let mut idx = (hash as usize) & mask;
        loop {
            let entry = table[idx];
            if entry.generation != generation {
                if (*distinct + 1) * 2 > table.len() {
                    grow_line_table(table, generation, *distinct);
                    continue 'restart;
                }
                let token = Token(u32::try_from(*distinct).unwrap_or(u32::MAX));
                *distinct += 1;
                table[idx] = LineInternEntry {
                    hash,
                    generation,
                    token: token.0,
                    start: u32::try_from(start).unwrap_or(u32::MAX),
                    len: u32::try_from(segment.len()).unwrap_or(u32::MAX),
                    from_new,
                };
                return token;
            }
            if entry.hash == hash
                && entry.len as usize == segment.len()
                && line_entry_bytes(&entry, old_buf, new_buf) == segment
            {
                return Token(entry.token);
            }
            idx = (idx + 1) & mask;
        }
    }
}

/// Splits `bytes` into borrowed line segments (`\n`/`\r\n`/`\r`
/// terminated, partitioning the bytes) and interns each segment
/// in the scratch line table (zero per-line allocation; the
/// table is generation-invalidated by the caller, never dropped).
/// Fills `offsets` (`[0, end_of_line_1, ...]`) and `tokens`.
/// `old_buf`/`new_buf` are the two window buffers the segments
/// index into (one of them is `bytes` itself).
#[allow(clippy::too_many_arguments)]
fn intern_line_segments(
    bytes: &[u8],
    from_new: bool,
    old_buf: &[u8],
    new_buf: &[u8],
    offsets: &mut Vec<usize>,
    tokens: &mut Vec<Token>,
    table: &mut Vec<LineInternEntry>,
    generation: u32,
    distinct: &mut usize,
) {
    offsets.clear();
    offsets.push(0);
    tokens.clear();
    let mut start = 0usize;
    let mut iter = memchr::memchr2_iter(b'\n', b'\r', bytes).peekable();
    while let Some(pos) = iter.next() {
        let end = if bytes[pos] == b'\r' {
            if iter.peek() == Some(&(pos + 1)) && bytes[pos + 1] == b'\n' {
                iter.next();
                pos + 2
            } else {
                pos + 1
            }
        } else {
            pos + 1
        };
        let segment = &bytes[start..end];
        let token = intern_line_segment(
            segment, from_new, start, old_buf, new_buf, table, generation, distinct,
        );
        tokens.push(token);
        offsets.push(end);
        start = end;
    }
    if start < bytes.len() {
        let segment = &bytes[start..];
        let token = intern_line_segment(
            segment, from_new, start, old_buf, new_buf, table, generation, distinct,
        );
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

/// Tier 2 first attempts a bounded Myers search: for the common
/// case (a handful of changed lines inside the window) the edit
/// distance D is tiny and a trace-back Myers run over the token
/// slices needs no per-call allocation at all (its work arrays
/// live in `DiffScratch`). The search is bounded twice -- by
/// `TIER2_MYERS_MAX_D` and by a snake-step work budget -- so a
/// large rewrite aborts quickly and falls back to imara-diff's
/// Histogram algorithm, exactly as before. The unconditional
/// `verify_whole` in the caller remains the correctness guard for
/// both paths; on any mismatch it falls back to the single coarse
/// edit.
const TIER2_MYERS_MAX_D: i32 = 256;

fn token_range(start: usize, len: usize) -> Range<u32> {
    let s = u32::try_from(start).unwrap_or(u32::MAX);
    let e = u32::try_from(start + len).unwrap_or(u32::MAX);
    s..e
}

/// Bounded Myers (O(ND) greedy trace) over the common token
/// prefix/suffix-stripped middle of `before`/`after`. On success
/// fills `removed`/`added` for the middle and appends the hunk
/// ranges (full-window token coordinates) to the cleared `hunks`,
/// returning true. Returns false (leaving `hunks` empty) when the
/// edit distance exceeds the bound or the snake-step budget runs
/// out; the caller then runs imara-diff instead. All work arrays
/// are caller-owned scratch buffers, reused across calls.
#[allow(clippy::too_many_arguments)]
fn bounded_myers_hunks(
    before: &[Token],
    after: &[Token],
    v: &mut Vec<i32>,
    trace: &mut Vec<i32>,
    removed: &mut Vec<bool>,
    added: &mut Vec<bool>,
    hunks: &mut Vec<(Range<u32>, Range<u32>)>,
) -> bool {
    hunks.clear();
    let min_len = before.len().min(after.len());
    let mut prefix = 0usize;
    while prefix < min_len && before[prefix] == after[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < min_len - prefix
        && before[before.len() - 1 - suffix] == after[after.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let b = &before[prefix..before.len() - suffix];
    let a = &after[prefix..after.len() - suffix];
    removed.clear();
    removed.resize(b.len(), false);
    added.clear();
    added.resize(a.len(), false);
    if b.is_empty() || a.is_empty() {
        if !b.is_empty() || !a.is_empty() {
            hunks.push((token_range(prefix, b.len()), token_range(prefix, a.len())));
        }
        return true;
    }
    let n = i32::try_from(b.len()).unwrap_or(i32::MAX);
    let m = i32::try_from(a.len()).unwrap_or(i32::MAX);
    let bound = TIER2_MYERS_MAX_D.min(n + m);
    let offset = bound + 1;
    let width = (2 * bound + 3) as usize;
    v.clear();
    v.resize(width, 0);
    trace.clear();
    let work_budget = 32 * (b.len() + a.len()) + 65_536;
    let mut work = 0usize;
    let mut found: Option<i32> = None;
    for d in 0..=bound {
        // Snapshot of v at the start of this d level (trace[d]);
        // the backtrack below reads these snapshots.
        trace.extend_from_slice(v);
        let mut k = -d;
        while k <= d {
            work += 1;
            if work > work_budget {
                return false;
            }
            let mut x = if k == -d
                || (k != d && v[(k - 1 + offset) as usize] < v[(k + 1 + offset) as usize])
            {
                v[(k + 1 + offset) as usize]
            } else {
                v[(k - 1 + offset) as usize] + 1
            };
            let mut y = x - k;
            while x < n && y < m && b[x as usize] == a[y as usize] {
                x += 1;
                y += 1;
                work += 1;
                if work > work_budget {
                    return false;
                }
            }
            v[(k + offset) as usize] = x;
            if x >= n && y >= m {
                found = Some(d);
                break;
            }
            k += 2;
        }
        if found.is_some() {
            break;
        }
    }
    let Some(d_max) = found else {
        return false;
    };
    // Backtrack through the trace snapshots, marking the middle
    // tokens that were deleted (before side) or inserted (after
    // side). Equal tokens stay unmarked on both sides.
    let mut x = n;
    let mut y = m;
    for d in (0..=d_max).rev() {
        let snap = d as usize * width;
        let vat = |slot: i32| trace[snap + (slot + offset) as usize];
        let (prev_x, prev_y) = if d == 0 {
            (0, 0)
        } else {
            let k = x - y;
            let prev_k = if k == -d || (k != d && vat(k - 1) < vat(k + 1)) {
                k + 1
            } else {
                k - 1
            };
            let px = vat(prev_k);
            (px, px - prev_k)
        };
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
        }
        if d == 0 {
            break;
        }
        if x == prev_x {
            // Down move: token a[y - 1] was inserted.
            debug_assert!(y > prev_y);
            y -= 1;
            added[y as usize] = true;
        } else {
            debug_assert_eq!(y, prev_y);
            x -= 1;
            removed[x as usize] = true;
        }
    }
    debug_assert_eq!(x, 0);
    debug_assert_eq!(y, 0);
    // Coalesce the flags into hunk ranges (full-window
    // coordinates): equal tokens are positions where both the
    // before-side and after-side flags are false.
    let (mut bi, mut ai) = (0usize, 0usize);
    while bi < removed.len() || ai < added.len() {
        while bi < removed.len() && ai < added.len() && !removed[bi] && !added[ai] {
            bi += 1;
            ai += 1;
        }
        if bi >= removed.len() && ai >= added.len() {
            break;
        }
        let (start_b, start_a) = (bi, ai);
        while bi < removed.len() && removed[bi] {
            bi += 1;
        }
        while ai < added.len() && added[ai] {
            ai += 1;
        }
        if start_b < bi || start_a < ai {
            hunks.push((
                token_range(prefix + start_b, bi - start_b),
                token_range(prefix + start_a, ai - start_a),
            ));
        }
    }
    true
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

    // Line-start tables live in scratch (capacities kept across
    // calls); each fill clears first. The caller-supplied old
    // table is used when it passes the shape check (validation
    // lives here, so no owned copy is ever needed); otherwise
    // the rope table is (re)computed into scratch.
    fill_line_starts_bytes(new.as_bytes(), &mut scratch.new_line_starts);
    let (new_win_start, new_win_end) =
        expand_to_line_boundaries(&scratch.new_line_starts, prefix, new_mid_end, new.len());
    let (old_win_start, old_win_end) = if !old_line_starts.is_empty()
        && is_valid_line_starts_shape(old_line_starts, old.len_bytes())
    {
        expand_to_line_boundaries(old_line_starts, prefix, old_mid_end, old.len_bytes())
    } else {
        fill_line_starts_rope(old, &mut scratch.old_line_starts);
        expand_to_line_boundaries(
            &scratch.old_line_starts,
            prefix,
            old_mid_end,
            old.len_bytes(),
        )
    };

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
        fill_line_starts_rope(old, &mut scratch.old_line_starts);
        let (ows, owe) = expand_to_line_boundaries(
            &scratch.old_line_starts,
            prefix,
            old_mid_end,
            old.len_bytes(),
        );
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

    // Line interning into the scratch table: a generation bump
    // invalidates every slot from the previous diff (slots hold
    // only hashes and offsets into the two window buffers, which
    // live until this call returns), so no content is retained
    // across calls and the table allocation is amortized away.
    scratch.line_table_gen = scratch.line_table_gen.wrapping_add(1);
    if scratch.line_table_gen == 0 {
        for entry in &mut scratch.line_table {
            entry.generation = 0;
        }
        scratch.line_table_gen = 1;
    }
    let generation = scratch.line_table_gen;
    let mut distinct = 0usize;
    intern_line_segments(
        &old_buf,
        false,
        &old_buf,
        new_window_bytes,
        &mut scratch.before_offsets,
        &mut scratch.before_tokens,
        &mut scratch.line_table,
        generation,
        &mut distinct,
    );
    intern_line_segments(
        new_window_bytes,
        true,
        &old_buf,
        new_window_bytes,
        &mut scratch.after_offsets,
        &mut scratch.after_tokens,
        &mut scratch.line_table,
        generation,
        &mut distinct,
    );
    let num_tokens = u32::try_from(distinct).unwrap_or(u32::MAX);

    // Diff the token sequences: bounded Myers over scratch work
    // arrays first (zero per-call allocation when the edit
    // distance is small); on abort, imara-diff Histogram into the
    // scratch hunks vec, as before.
    let myers_ok = {
        let DiffScratch {
            before_tokens,
            after_tokens,
            myers_v,
            myers_trace,
            myers_removed,
            myers_added,
            hunks,
            ..
        } = &mut *scratch;
        bounded_myers_hunks(
            before_tokens,
            after_tokens,
            myers_v,
            myers_trace,
            myers_removed,
            myers_added,
            hunks,
        )
    };
    if !myers_ok {
        let DiffScratch {
            diff,
            before_tokens,
            after_tokens,
            hunks,
            ..
        } = &mut *scratch;
        diff.compute_with(
            Algorithm::Histogram,
            before_tokens,
            after_tokens,
            num_tokens,
        );
        hunks.clear();
        hunks.extend(diff.hunks().map(|h| (h.before, h.after)));
    }

    let mut byte_edits = ByteEditList::new();
    for idx in 0..scratch.hunks.len() {
        let (before, after) = scratch.hunks[idx].clone();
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
    gear_low6_from_word(w)
}

/// The same low-6-bits gear predicate computed from the last
/// 8 bytes of a block held in a register (the hot loop loads
/// that word for hashing anyway). The last 6 bytes are the
/// top 6 bytes of `w`: pair table entries for byte pairs
/// (26, 27), (28, 29) and (30, 31) of the block.
#[inline(always)]
fn gear_low6_from_word(w: u64) -> u8 {
    let p0 = u32::from(GEAR_PAIR_LOW6[((w >> 16) & 0xFFFF) as usize]);
    let p1 = u32::from(GEAR_PAIR_LOW6[((w >> 32) & 0xFFFF) as usize]);
    let p2 = u32::from(GEAR_PAIR_LOW6[((w >> 48) & 0xFFFF) as usize]);
    ((p0 << 4) + (p1 << 2) + p2) as u8 & 0x3F
}
/// Streaming CDC scanner over one middle span. Bytes are consumed
/// into 32-byte blocks (assembled across arbitrary rope-chunk
/// splits with a small carry buffer; the new-text side feeds its
/// single slice directly). Each completed block is fed into the
/// current chunk's CDC hash while hot; once the
/// chunk reaches `CDC_MIN_BYTES`, the gear predicate (and the
/// `CDC_MAX_BYTES` hard cut) is evaluated at block boundaries;
/// a cut whose block ends mid-char lands at the block's last complete
/// char instead (at most 3 bytes earlier), and the trailing continuation
/// bytes open the next chunk, so cuts only ever land on UTF-8 char
/// boundaries and no chunk exceeds `CDC_MAX_BYTES`.
///
/// Returns the length of `block`'s prefix that ends on a char
/// boundary: `CDC_BLOCK_BYTES` when the block ends on a boundary,
/// otherwise the position just past the last complete char (the
/// trailing continuation bytes of the char that straddles the block
/// end are excluded).
#[inline(always)]
fn complete_char_prefix(block: &[u8; CDC_BLOCK_BYTES]) -> usize {
    let mut i = CDC_BLOCK_BYTES;
    while i > 0 && is_continuation(block[i - 1]) {
        i -= 1;
    }
    if i == 0 {
        // A whole block of continuation bytes cannot occur in valid
        // UTF-8; treat it as a boundary so the scanner still progresses.
        return CDC_BLOCK_BYTES;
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
    if (i - 1) + char_len == CDC_BLOCK_BYTES {
        CDC_BLOCK_BYTES
    } else {
        i - 1
    }
}

/// Mix step of the CDC chunk hasher (same shape as the
/// `FastHasher64` lane mix in `hash.rs`): rotate, xor, multiply.
#[inline]
fn cdc_hash_mix(state: u64, word: u64) -> u64 {
    (state.rotate_left(5) ^ word).wrapping_mul(CDC_HASH_PRIME)
}

const CDC_HASH_PRIME: u64 = 0x517c_c1b7_2722_0a95;
const CDC_HASH_AVALANCHE: u64 = 0xd6e8_feb8_6659_fd93;

/// SWAR fold of one 32-byte block into a single mix word: the
/// four `u64` words are rotated by distinct amounts and xor-ed
/// together, so every byte of the block influences the result
/// (a single-byte change anywhere in the block changes the
/// fold). One multiply per block replaces the four lane
/// multiplies of `FastHasher64`; the four rotating lanes below
/// keep those multiplies independent so the chain latency is
/// hidden (one mix per lane per four blocks).
#[inline(always)]
fn cdc_fold_block(block: &[u8; CDC_BLOCK_BYTES]) -> u64 {
    let (words, _) = block.as_chunks::<8>();
    u64::from_le_bytes(words[0])
        ^ u64::from_le_bytes(words[1]).rotate_left(17)
        ^ u64::from_le_bytes(words[2]).rotate_left(34)
        ^ u64::from_le_bytes(words[3]).rotate_left(51)
}

/// Streaming hash of one CDC chunk's bytes, segmentation
/// independent exactly like `FastHasher64`: bytes that do not
/// yet complete a 32-byte block are held in a 32-byte tail, so
/// blocks are always formed from the start of the chunk stream
/// and the result depends only on the chunk's bytes. Completed
/// blocks fold into lanes `0..4` in rotation (`next_lane` is
/// the block index mod 4); `finish` combines the lanes, mixes
/// in a zero-padded partial tail block through `FastHasher64`,
/// the total length and an avalanche finalizer. This hash is a token identity
/// for chunking only: a collision can merge two distinct chunk
/// tokens, which `verify_whole` catches (single-edit fallback).
#[derive(Default)]
struct CdcChunkHasher {
    lane0: u64,
    lane1: u64,
    lane2: u64,
    lane3: u64,
    next_lane: u8,
    tail: [u8; CDC_BLOCK_BYTES],
    tail_len: u8,
    total_len: u64,
}

impl CdcChunkHasher {
    #[inline(always)]
    fn process_block(&mut self, block: &[u8; CDC_BLOCK_BYTES]) {
        let folded = cdc_fold_block(block);
        match self.next_lane {
            0 => self.lane0 = cdc_hash_mix(self.lane0, folded),
            1 => self.lane1 = cdc_hash_mix(self.lane1, folded),
            2 => self.lane2 = cdc_hash_mix(self.lane2, folded),
            _ => self.lane3 = cdc_hash_mix(self.lane3, folded),
        }
        self.next_lane = (self.next_lane + 1) & 3;
    }

    #[inline(always)]
    fn write_block(&mut self, block: &[u8; CDC_BLOCK_BYTES]) {
        debug_assert_eq!(self.tail_len, 0);
        self.total_len = self.total_len.saturating_add(CDC_BLOCK_BYTES as u64);
        self.process_block(block);
    }

    fn write(&mut self, bytes: &[u8]) {
        self.total_len = self.total_len.saturating_add(bytes.len() as u64);
        let mut rest = bytes;
        if self.tail_len > 0 {
            let start = self.tail_len as usize;
            let need = (CDC_BLOCK_BYTES - start).min(rest.len());
            self.tail[start..start + need].copy_from_slice(&rest[..need]);
            self.tail_len += need as u8;
            rest = &rest[need..];
            if self.tail_len as usize == CDC_BLOCK_BYTES {
                let block = self.tail;
                self.tail_len = 0;
                self.process_block(&block);
            }
            if rest.is_empty() {
                return;
            }
        }
        let (blocks, remainder) = rest.as_chunks::<CDC_BLOCK_BYTES>();
        for block in blocks {
            self.process_block(block);
        }
        self.tail[..remainder.len()].copy_from_slice(remainder);
        self.tail_len = remainder.len() as u8;
    }

    #[inline(always)]
    fn tail_is_empty(&self) -> bool {
        self.tail_len == 0
    }

    fn finish(&self) -> u64 {
        let mut h = cdc_hash_mix(self.lane0, self.lane1);
        h = cdc_hash_mix(h, self.lane2);
        h = cdc_hash_mix(h, self.lane3);
        if !self.tail_is_empty() {
            // The partial tail block (zero-padded) goes through
            // `FastHasher64`'s established block path instead of a
            // fold lane, so padding never enters a rotating lane
            // as if it were a full block's fold.
            let mut block = [0u8; CDC_BLOCK_BYTES];
            block[..self.tail_len as usize].copy_from_slice(&self.tail[..self.tail_len as usize]);
            let mut tail_hasher = FastHasher64::new();
            tail_hasher.write_block(&block);
            h = cdc_hash_mix(h, tail_hasher.finish());
        }
        h ^= self.total_len.wrapping_mul(CDC_HASH_PRIME);
        h ^= h >> 32;
        h = h.wrapping_mul(CDC_HASH_AVALANCHE);
        h ^= h >> 32;
        h
    }
}

struct CdcScanner {
    hasher: CdcChunkHasher,
    chunk_start: usize,
    chunk_len: usize,
    abs_pos: usize,
    block_buf: [u8; CDC_BLOCK_BYTES],
    block_len: usize,
}

impl CdcScanner {
    fn new(start: usize) -> Self {
        Self {
            hasher: CdcChunkHasher::default(),
            chunk_start: start,
            chunk_len: 0,
            abs_pos: start,
            block_buf: [0; CDC_BLOCK_BYTES],
            block_len: 0,
        }
    }

    #[inline(always)]
    fn process_block(&mut self, block: &[u8; CDC_BLOCK_BYTES], out: &mut Vec<CdcChunk>) {
        // Decide BEFORE feeding the hasher: the gear predicate and the max
        // bound read only the block bytes and the chunk length, so the
        // hasher snapshot that a mid-char cut needs is taken only on the
        // rare cut path, never per block on the hot loop.
        let may_cut = self.chunk_len + CDC_BLOCK_BYTES >= CDC_MIN_BYTES;
        // Hard bound: the chunk must not exceed CDC_MAX_BYTES after this
        // block. Test one block ahead (`+ 2 * CDC_BLOCK_BYTES`) so the cut
        // lands on the last block that still fits: a chunk opened by 0-3
        // carried continuation bytes grows as `carried + 32k`, which never
        // hits the bound exactly, and a strict `>=` would overshoot. A
        // mid-char cut only shortens the emitted chunk, never lengthens it.
        let hard_cut = self.chunk_len + 2 * CDC_BLOCK_BYTES > CDC_MAX_BYTES;
        let want_cut = may_cut
            && (hard_cut
                || ((self.chunk_len + CDC_BLOCK_BYTES) & (CDC_EVAL_STEP_BYTES - 1) == 0
                    && gear_low6(block) == 0));
        if !want_cut {
            if self.hasher.tail_is_empty() {
                self.hasher.write_block(block);
            } else {
                // Carried continuation bytes from a previous mid-char cut
                // are pending: `write` flushes them into the next block.
                self.hasher.write(block);
            }
            self.chunk_len += CDC_BLOCK_BYTES;
            return;
        }
        let cut_in_block = complete_char_prefix(block);
        self.hasher.write(&block[..cut_in_block]);
        let len = self.chunk_len + cut_in_block;
        out.push(CdcChunk {
            start: crate::hash::u32_saturating(self.chunk_start),
            len: crate::hash::u32_saturating(len),
            hash: self.hasher.finish(),
        });
        // The block may end inside a multi-byte char (at most 3 trailing
        // continuation bytes). The cut lands at the last complete char, and
        // the carried continuation bytes open the next chunk. A forced cut
        // at CDC_MAX_BYTES therefore always lands on THIS block: crafted text
        // whose every block boundary is mid-char can no longer defer every
        // cut without bound.
        let carried = CDC_BLOCK_BYTES - cut_in_block;
        self.hasher = CdcChunkHasher::default();
        if carried > 0 {
            self.hasher.write(&block[cut_in_block..]);
        }
        self.chunk_len = carried;
        self.chunk_start = self.abs_pos - carried;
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
            // Fast path: hash a whole 128-byte run at once when no cut
            // can land inside it. A cut in a run can only come from the
            // gear predicate (evaluated at the block where
            // `chunk_len + 32` is a multiple of `CDC_EVAL_STEP_BYTES`)
            // or from the hard bound near `CDC_MAX_BYTES`. With
            // `chunk_len` aligned to 128 the only evaluation block in
            // the run is its last block, so one gear test on that
            // block (from its last word, already needed for hashing)
            // plus the bound check `chunk_len + 128 + 64 <= MAX`
            // prove the run cut-free; runs failing either test fall
            // through to the per-block path below, unchanged. The
            // lanes live in locals across the run (loaded/flushed
            // once per run, and the tail must be empty with
            // `next_lane == 0`, both guaranteed at a 128-aligned
            // chunk position), which keeps the four hash lanes in
            // registers instead of spilling to the hasher struct
            // on every block. Hashing the run super-at-a-time folds
            // each 32-byte sub-block into its rotating lane exactly
            // as four `process_block` calls would.
            if data.len() >= CDC_EVAL_STEP_BYTES
                && self.hasher.tail_is_empty()
                && self.hasher.next_lane == 0
                && self.chunk_len & (CDC_EVAL_STEP_BYTES - 1) == 0
            {
                let (mut lane0, mut lane1, mut lane2, mut lane3) = (
                    self.hasher.lane0,
                    self.hasher.lane1,
                    self.hasher.lane2,
                    self.hasher.lane3,
                );
                let (supers, _) = data.as_chunks::<CDC_EVAL_STEP_BYTES>();
                // Whole supers that cannot reach the hard bound:
                // super i (0-based) is safe while
                // `chunk_len + consumed + 128 + 64 <= CDC_MAX_BYTES`,
                // i.e. at most `(MAX - 64 - chunk_len) / 128` of them.
                let hard_supers = (CDC_MAX_BYTES - 2 * CDC_BLOCK_BYTES)
                    .saturating_sub(self.chunk_len)
                    / CDC_EVAL_STEP_BYTES;
                let run_supers = supers.len().min(hard_supers);
                let mut consumed = 0usize;
                for super_block in &supers[..run_supers] {
                    if self.chunk_len + consumed + CDC_EVAL_STEP_BYTES >= CDC_MIN_BYTES {
                        let last_word = u64::from_le_bytes(
                            super_block[CDC_EVAL_STEP_BYTES - 8..].try_into().unwrap(),
                        );
                        if gear_low6_from_word(last_word) == 0 {
                            break;
                        }
                    }
                    lane0 = cdc_hash_mix(
                        lane0,
                        cdc_fold_block(super_block[..CDC_BLOCK_BYTES].try_into().unwrap()),
                    );
                    lane1 = cdc_hash_mix(
                        lane1,
                        cdc_fold_block(
                            super_block[CDC_BLOCK_BYTES..2 * CDC_BLOCK_BYTES]
                                .try_into()
                                .unwrap(),
                        ),
                    );
                    lane2 = cdc_hash_mix(
                        lane2,
                        cdc_fold_block(
                            super_block[2 * CDC_BLOCK_BYTES..3 * CDC_BLOCK_BYTES]
                                .try_into()
                                .unwrap(),
                        ),
                    );
                    lane3 = cdc_hash_mix(
                        lane3,
                        cdc_fold_block(
                            super_block[3 * CDC_BLOCK_BYTES..CDC_EVAL_STEP_BYTES]
                                .try_into()
                                .unwrap(),
                        ),
                    );
                    consumed += CDC_EVAL_STEP_BYTES;
                }
                self.hasher.lane0 = lane0;
                self.hasher.lane1 = lane1;
                self.hasher.lane2 = lane2;
                self.hasher.lane3 = lane3;
                self.hasher.total_len = self.hasher.total_len.saturating_add(consumed as u64);
                if consumed > 0 {
                    self.chunk_len += consumed;
                    self.abs_pos += consumed;
                    data = &data[consumed..];
                    continue;
                }
            }
            if data.len() >= CDC_BLOCK_BYTES {
                let block: &[u8; CDC_BLOCK_BYTES] = data[..CDC_BLOCK_BYTES].try_into().unwrap();
                self.abs_pos += CDC_BLOCK_BYTES;
                self.process_block(block, out);
                data = &data[CDC_BLOCK_BYTES..];
                continue;
            }
            self.block_buf[..data.len()].copy_from_slice(data);
            self.block_len = data.len();
            self.abs_pos += data.len();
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
    scratch.hunks.clear();
    {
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
            hunks,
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
        hunks.extend(diff.hunks().map(|h| (h.before, h.after)));
    }

    let mut byte_edits = ByteEditList::new();
    for idx in 0..scratch.hunks.len() {
        let (before, after) = scratch.hunks[idx].clone();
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
        // The caller table is validated inside tier 2 (shape and
        // window bounds); an invalid or missing table is recomputed
        // into scratch there.
        return tier2_window_diff(
            old,
            new,
            old_line_starts,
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
    fn fill_line_starts_and_segments_match_coords_on_cr_cr() {
        for text in [
            "a\r\rb\r",
            "\r\r",
            "a\r\r\nb\n\rc\r\r\rd",
            "x\r\n\r\ny\r\r",
            "",
            "abc",
        ] {
            let coords_starts = coords::line_starts_for_str(text);
            let mut bytes_out = Vec::new();
            fill_line_starts_bytes(text.as_bytes(), &mut bytes_out);
            assert_eq!(
                bytes_out, coords_starts,
                "fill_line_starts_bytes mismatch for {text:?}"
            );
            let rope = Rope::from_str(text);
            let mut rope_out = Vec::new();
            fill_line_starts_rope(&rope, &mut rope_out);
            assert_eq!(
                rope_out,
                coords::line_starts_for_rope(&rope),
                "fill_line_starts_rope mismatch for {text:?}"
            );
            let mut offsets = Vec::new();
            let mut tokens = Vec::new();
            let mut table = Vec::new();
            let mut distinct = 0usize;
            intern_line_segments(
                text.as_bytes(),
                false,
                text.as_bytes(),
                text.as_bytes(),
                &mut offsets,
                &mut tokens,
                &mut table,
                1,
                &mut distinct,
            );
            let mut expected_offsets: Vec<usize> =
                coords_starts.iter().map(|&s| s as usize).collect();
            if expected_offsets.last() != Some(&text.len()) {
                expected_offsets.push(text.len());
            }
            if text.is_empty() {
                expected_offsets = vec![0];
            }
            assert_eq!(
                offsets, expected_offsets,
                "intern_line_segments offsets mismatch for {text:?}"
            );
            assert_eq!(
                tokens.len() + 1,
                offsets.len(),
                "segment count for {text:?}"
            );
        }
    }

    #[test]
    fn bounded_myers_matches_or_beats_histogram_on_random_tokens() {
        // Deterministic token sequences over small alphabets (heavy
        // repetition) with a few edits: whenever the bounded search
        // succeeds, its script must reconstruct `after` from
        // `before` and use no more deleted+inserted tokens than
        // imara Histogram's script (Myers is minimal).
        fn next_rand(state: &mut u64) -> u32 {
            *state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (*state >> 33) as u32
        }
        let mut state = 0x853c_49e6_748f_ea9bu64;
        let mut succeeded = 0usize;
        for case in 0..240u32 {
            let alphabet = 2 + next_rand(&mut state) % 24;
            let n = 40 + (next_rand(&mut state) % 260) as usize;
            let before: Vec<Token> = (0..n)
                .map(|_| Token(next_rand(&mut state) % alphabet))
                .collect();
            let mut after = before.clone();
            for _ in 0..(1 + next_rand(&mut state) % 4) {
                let at = (next_rand(&mut state) as usize) % (after.len() + 1);
                match next_rand(&mut state) % 3 {
                    0 => {
                        let end = (at + (next_rand(&mut state) as usize % 5)).min(after.len());
                        after.drain(at..end);
                    }
                    1 => {
                        let cnt = next_rand(&mut state) as usize % 5;
                        for j in 0..cnt {
                            after.insert(at + j, Token(next_rand(&mut state) % alphabet));
                        }
                    }
                    _ => {
                        if at < after.len() {
                            after[at] = Token(next_rand(&mut state) % alphabet);
                        }
                    }
                }
            }
            let num_tokens = alphabet + 8;
            let (mut v, mut trace, mut removed, mut added) =
                (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            let mut hunks: Vec<(Range<u32>, Range<u32>)> = Vec::new();
            if !bounded_myers_hunks(
                &before,
                &after,
                &mut v,
                &mut trace,
                &mut removed,
                &mut added,
                &mut hunks,
            ) {
                continue;
            }
            succeeded += 1;
            // Reconstruct `after` from `before` via the hunks; the
            // equal-token walks on both sides must stay aligned.
            let mut rebuilt: Vec<Token> = Vec::new();
            let (mut bi, mut ai) = (0u32, 0u32);
            for (br, ar) in &hunks {
                while bi < br.start {
                    rebuilt.push(before[bi as usize]);
                    bi += 1;
                    ai += 1;
                }
                assert_eq!(bi, br.start, "case {case}");
                assert_eq!(ai, ar.start, "case {case}: hunks out of alignment");
                rebuilt.extend_from_slice(&after[ar.start as usize..ar.end as usize]);
                bi = br.end;
                ai = ar.end;
            }
            while bi < before.len() as u32 {
                rebuilt.push(before[bi as usize]);
                bi += 1;
                ai += 1;
            }
            assert_eq!(ai, after.len() as u32, "case {case}");
            assert_eq!(rebuilt, after, "case {case}");
            let myers_cost: usize = hunks
                .iter()
                .map(|(b, a)| (b.end - b.start) as usize + (a.end - a.start) as usize)
                .sum();
            let mut diff = imara_diff::Diff::default();
            diff.compute_with(Algorithm::Histogram, &before, &after, num_tokens);
            let hist_cost: u32 = diff
                .hunks()
                .map(|h| (h.before.end - h.before.start) + (h.after.end - h.after.start))
                .sum();
            assert!(
                myers_cost as u32 <= hist_cost,
                "case {case}: bounded myers cost {myers_cost} > histogram {hist_cost}"
            );
        }
        assert!(
            succeeded >= 200,
            "bounded myers succeeded only {succeeded}/240 cases"
        );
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
    fn cdc_chunks_bounded_when_every_block_boundary_is_mid_char() {
        // W3-review MEDIUM: text whose every 32-byte block boundary falls
        // inside a 4-byte char (emoji lead at byte 30) made the old scanner
        // defer every cut without bound, emitting a single chunk far past
        // CDC_MAX_BYTES. Cuts must now land at the block's last complete
        // char so no chunk exceeds CDC_MAX_BYTES (plus at most 3 carried
        // bytes that the next chunk absorbs).
        let mut text = String::with_capacity(300 * 1024);
        while text.len() < 300 * 1024 {
            text.push_str("0123456789012345678901234567890\u{1F980}");
        }
        let bytes = text.as_bytes();
        let mut chunks = Vec::new();
        cdc_tokenize_new(bytes, 0, bytes.len(), &mut chunks);
        assert!(
            chunks.len() >= 4,
            "expected many bounded chunks, got {}",
            chunks.len()
        );
        let max_len = chunks.iter().map(|c| c.len as usize).max().unwrap_or(0);
        assert!(
            max_len <= CDC_MAX_BYTES,
            "chunk exceeds CDC_MAX_BYTES ({CDC_MAX_BYTES}): {max_len}"
        );
        // Coverage: contiguous, on char boundaries, covering the whole span.
        let mut pos = 0usize;
        for c in &chunks {
            assert_eq!(c.start as usize, pos, "chunks must tile the span");
            assert!(text.is_char_boundary(c.start as usize));
            pos += c.len as usize;
            assert!(text.is_char_boundary(pos));
        }
        assert_eq!(pos, bytes.len());

        // Random-ish but realistic text still produces bounded chunks.
        let mut real = String::new();
        for i in 0..20_000 {
            real.push_str(&format!("fn f{i}() {{ /* 中文 🦀 */ }}\n"));
        }
        let rb = real.as_bytes();
        let mut rc = Vec::new();
        cdc_tokenize_new(rb, 0, rb.len(), &mut rc);
        let rmax = rc.iter().map(|c| c.len as usize).max().unwrap_or(0);
        assert!(
            rmax <= CDC_MAX_BYTES,
            "realistic text chunk too large: {rmax}"
        );
        let avg = rb.len() / rc.len().max(1);
        assert!(
            (2 * 1024..=64 * 1024).contains(&avg),
            "avg chunk {avg} outside design range"
        );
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

    #[test]
    fn gear_low6_matches_full_rolling_hash_over_5m_positions() {
        // W3-review standard: a full byte-by-byte rolling gear
        // (`h = (h << 1) + GEAR[b]`, never reset) low-6-bits
        // reference vs the fast predicate (pair table on the last
        // word) over >= 5M positions of a deterministic stream
        // whose alphabet includes newline, carriage return and
        // multi-byte UTF-8 lead/continuation byte values.
        let mut state = 0x243f_6a88_85a3_08d3u64;
        let mut next = move || {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let n = 5_000_100usize;
        let mut data = vec![0u8; n];
        for b in &mut data {
            *b = (next() >> 32) as u8;
        }
        for i in (0..n).step_by(61) {
            data[i] = b'\n';
        }
        for i in (17..n).step_by(83) {
            data[i] = b'\r';
        }
        for i in (31..n).step_by(97) {
            data[i] = 0xF0;
        }
        for i in (43..n).step_by(103) {
            data[i] = 0x80;
        }
        let mut rolling = 0u64;
        let mut mismatches = 0u64;
        let mut positions = 0u64;
        for (index, &b) in data.iter().enumerate() {
            rolling = (rolling << 1).wrapping_add(GEAR[b as usize]);
            if index >= 31 {
                positions += 1;
                let block: &[u8; CDC_BLOCK_BYTES] = data[index - 31..=index].try_into().unwrap();
                let expected = (rolling & 0x3F) as u8;
                if gear_low6(block) != expected {
                    mismatches += 1;
                }
                let last_word = u64::from_le_bytes(block[24..].try_into().unwrap());
                if gear_low6_from_word(last_word) != expected {
                    mismatches += 1;
                }
            }
        }
        assert!(positions >= 5_000_000, "positions {positions}");
        assert_eq!(
            mismatches, 0,
            "gear predicate mismatches over {positions} positions"
        );
    }

    // Reference per-block scanner: the pre-W4 `process_block`/`feed`
    // logic verbatim (32-byte blocks, gear evaluated per block),
    // sharing only the production `gear_low6`, `complete_char_prefix`
    // and `CdcChunkHasher` primitives (each pinned by its own test).
    struct RefCdcScanner {
        hasher: CdcChunkHasher,
        chunk_start: usize,
        chunk_len: usize,
        abs_pos: usize,
        block_buf: [u8; CDC_BLOCK_BYTES],
        block_len: usize,
    }

    impl RefCdcScanner {
        fn new(start: usize) -> Self {
            Self {
                hasher: CdcChunkHasher::default(),
                chunk_start: start,
                chunk_len: 0,
                abs_pos: start,
                block_buf: [0; CDC_BLOCK_BYTES],
                block_len: 0,
            }
        }

        fn process_block(&mut self, block: &[u8; CDC_BLOCK_BYTES], out: &mut Vec<CdcChunk>) {
            let may_cut = self.chunk_len + CDC_BLOCK_BYTES >= CDC_MIN_BYTES;
            let hard_cut = self.chunk_len + 2 * CDC_BLOCK_BYTES > CDC_MAX_BYTES;
            let want_cut = may_cut
                && (hard_cut
                    || ((self.chunk_len + CDC_BLOCK_BYTES) & (CDC_EVAL_STEP_BYTES - 1) == 0
                        && gear_low6(block) == 0));
            if !want_cut {
                if self.hasher.tail_is_empty() {
                    self.hasher.write_block(block);
                } else {
                    self.hasher.write(block);
                }
                self.chunk_len += CDC_BLOCK_BYTES;
                return;
            }
            let cut_in_block = complete_char_prefix(block);
            self.hasher.write(&block[..cut_in_block]);
            let len = self.chunk_len + cut_in_block;
            out.push(CdcChunk {
                start: crate::hash::u32_saturating(self.chunk_start),
                len: crate::hash::u32_saturating(len),
                hash: self.hasher.finish(),
            });
            let carried = CDC_BLOCK_BYTES - cut_in_block;
            self.hasher = CdcChunkHasher::default();
            if carried > 0 {
                self.hasher.write(&block[cut_in_block..]);
            }
            self.chunk_len = carried;
            self.chunk_start = self.abs_pos - carried;
        }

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

    fn chunk_tuples(chunks: &[CdcChunk]) -> Vec<(u32, u32, u64)> {
        chunks.iter().map(|c| (c.start, c.len, c.hash)).collect()
    }

    #[test]
    fn cdc_fast_path_boundaries_and_hashes_match_reference_on_random_texts() {
        // 200 deterministic random texts (ASCII, CRLF/CR breaks,
        // 2/3/4-byte chars, combining marks; every tenth case is
        // large enough to force hard `CDC_MAX_BYTES` cuts). The
        // optimized scanner (128-byte fast runs + register lanes)
        // must produce byte-identical (start, len, hash) chunks to
        // the reference per-block scanner, and the chunks must
        // tile the span on char boundaries within the size bound.
        let alphabet: [char; 13] = [
            'a',
            'm',
            'Z',
            '0',
            ' ',
            '_',
            '\n',
            '\r',
            '\u{4e2d}',
            '\u{6587}',
            '\u{1f980}',
            '\u{1f600}',
            '\u{301}',
        ];
        let mut state = 0x853c_49e6_748f_ea9bu64;
        let mut rnd = move |bound: u64| -> usize {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) % bound) as usize
        };
        let check_text = |text: &str, optimized: &mut Vec<CdcChunk>| {
            let bytes = text.as_bytes();
            let mut reference: Vec<CdcChunk> = Vec::new();
            let mut ref_scanner = RefCdcScanner::new(0);
            ref_scanner.feed(bytes, &mut reference);
            ref_scanner.finish(&mut reference);
            cdc_tokenize_new(bytes, 0, bytes.len(), optimized);
            assert_eq!(
                chunk_tuples(optimized),
                chunk_tuples(&reference),
                "chunk (start,len,hash) mismatch"
            );
            let mut pos = 0usize;
            for c in optimized.iter() {
                assert_eq!(c.start as usize, pos, "chunks must tile the span");
                assert!(
                    (c.len as usize) <= CDC_MAX_BYTES,
                    "chunk exceeds CDC_MAX_BYTES: {}",
                    c.len
                );
                pos += c.len as usize;
                assert!(text.is_char_boundary(pos), "cut mid-char at {pos}");
            }
            assert_eq!(pos, bytes.len());
        };
        let mut optimized: Vec<CdcChunk> = Vec::new();
        for case in 0..200usize {
            let nchars = if case % 10 == 0 {
                60_000 + rnd(20_000)
            } else {
                500 + rnd(12_000)
            };
            let mut text = String::new();
            for _ in 0..nchars {
                text.push(alphabet[rnd(alphabet.len() as u64)]);
            }
            check_text(&text, &mut optimized);
        }
        // Structured extremes: every 32-byte block boundary mid-char,
        // CRLF-only line endings, and one long line with no breaks.
        let mut emoji = String::with_capacity(300 * 1024);
        while emoji.len() < 300 * 1024 {
            emoji.push_str("0123456789012345678901234567890\u{1F980}");
        }
        check_text(&emoji, &mut optimized);
        let crlf: String = (0..4000).map(|i| format!("line {i} content\r\n")).collect();
        check_text(&crlf, &mut optimized);
        let single_line: String = "x".repeat(200_000) + "tail";
        check_text(&single_line, &mut optimized);
    }

    #[test]
    fn cdc_chunk_hasher_is_segmentation_independent() {
        // The hasher result must depend only on the chunk bytes:
        // whole-slice writes, byte-at-a-time dribbles and 32-byte
        // `write_block` feeding (the scanner's hot path) agree,
        // at lengths straddling block boundaries. A one-byte
        // change at either end must change the hash (the fold +
        // bijective lane chain detect it).
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next_byte = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 40) as u8
        };
        for len in [
            0usize, 1, 3, 31, 32, 33, 63, 64, 65, 100, 127, 128, 129, 1000,
        ] {
            let bytes: Vec<u8> = (0..len).map(|_| next_byte()).collect();
            let whole = {
                let mut h = CdcChunkHasher::default();
                h.write(&bytes);
                h.finish()
            };
            let dribble = {
                let mut h = CdcChunkHasher::default();
                for b in &bytes {
                    h.write(&[*b]);
                }
                h.finish()
            };
            let blocked = {
                let mut h = CdcChunkHasher::default();
                let (blocks, remainder) = bytes.as_chunks::<CDC_BLOCK_BYTES>();
                for block in blocks {
                    h.write_block(block);
                }
                h.write(remainder);
                h.finish()
            };
            assert_eq!(whole, dribble, "len {len}");
            assert_eq!(whole, blocked, "len {len}");
            if len > 0 {
                let mut flipped_first = bytes.clone();
                flipped_first[0] ^= 0x5A;
                let h_first = {
                    let mut h = CdcChunkHasher::default();
                    h.write(&flipped_first);
                    h.finish()
                };
                assert_ne!(whole, h_first, "len {len} first-byte change undetected");
                let mut flipped_last = bytes.clone();
                flipped_last[len - 1] ^= 0x5A;
                let h_last = {
                    let mut h = CdcChunkHasher::default();
                    h.write(&flipped_last);
                    h.finish()
                };
                assert_ne!(whole, h_last, "len {len} last-byte change undetected");
            }
        }
    }
}
