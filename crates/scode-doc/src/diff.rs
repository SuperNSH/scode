//! Multi-tier diff engine: common prefix/suffix fast path,
//! narrowed-window line diff with `imara-diff`, and a block-hash
//! diff for documents over `DocumentConfig::diff_byte_cap`.
//!
//! Edit convention (one convention everywhere in scode-doc): edits
//! are in pre-edit (base document) coordinates, ascending and
//! non-overlapping — the LSP `TextEdit` convention. Applying them
//! to the base reproduces the new text exactly; see
//! [`apply_edits_to_string`] and [`apply_byte_edits_to_rope`], which
//! validate fully before mutating and apply back-to-front so base
//! offsets stay exact while they run.
//!
//! Correctness invariant: for every pair of valid UTF-8 strings,
//! applying the produced byte edits (or UTF-16 edits) to the old
//! text yields the new text byte-for-byte. Tier 2 verifies its
//! window reconstruction and falls back to a single window
//! replacement on any mismatch; Tier 3 verifies the whole document
//! the same way, so a block-hash collision degrades to one coarse
//! edit instead of a wrong one.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use imara_diff::{Algorithm, InternedInput, Token};
use ropey::Rope;
use scode_proto::{
    ByteEdit, ByteEditList, DocumentConfig, EditList, ScodeError, ScodeResult, TextEdit,
};

use crate::coords;
use crate::hash::BlockHashIndex;

/// Reusable diff workspace: the `imara-diff` state, interned line
/// tokens, block-token interner and scratch buffers all survive
/// across edits, so steady-state keystrokes allocate only for the
/// replacement texts themselves.
#[derive(Default)]
pub struct DiffScratch {
    diff: imara_diff::Diff,
    input: InternedInput<String>,
    before_offsets: Vec<usize>,
    after_offsets: Vec<usize>,
    window_text: String,
    block_interner: HashMap<(u64, u32), Token>,
    before_tokens: Vec<Token>,
    after_tokens: Vec<Token>,
    old_blocks: BlockHashIndex,
    new_blocks: BlockHashIndex,
}

impl DiffScratch {
    /// Creates an empty scratch workspace.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Drops all retained token/block buffers (capacities are kept
    /// only where the underlying containers keep them).
    pub fn clear(&mut self) {
        self.input.clear();
        self.before_offsets.clear();
        self.after_offsets.clear();
        self.window_text.clear();
        self.block_interner.clear();
        self.before_tokens.clear();
        self.after_tokens.clear();
        self.old_blocks.blocks.clear();
        self.new_blocks.blocks.clear();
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
    /// Whether the large-file block-hash tier ran.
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
const MAX_BLOCK_TOKENS: usize = 262_144;

fn is_continuation(b: u8) -> bool {
    (b & 0xC0) == 0x80
}

fn rope_byte_is_continuation(rope: &Rope, offset: usize) -> bool {
    rope.get_byte(offset).is_some_and(is_continuation)
}

fn common_prefix(old: &Rope, new: &str) -> usize {
    let new_bytes = new.as_bytes();
    let mut prefix = 0usize;
    for chunk in old.chunks() {
        let chunk_bytes = chunk.as_bytes();
        let rest = &new_bytes[prefix..];
        if rest.starts_with(chunk_bytes) {
            prefix += chunk_bytes.len();
            continue;
        }
        prefix += chunk_bytes
            .iter()
            .zip(rest)
            .take_while(|(a, b)| a == b)
            .count();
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
    while old_pos > prefix && new_pos > prefix {
        let limit = (old_pos - prefix).min(new_pos - prefix);
        let (chunk, chunk_start, _, _) = old.chunk_at_byte(old_pos - 1);
        let chunk_bytes = chunk.as_bytes();
        let take = (old_pos - chunk_start).min(limit);
        let seg_old = &chunk_bytes[(old_pos - take - chunk_start)..(old_pos - chunk_start)];
        let seg_new = &new_bytes[(new_pos - take)..new_pos];
        let matched = seg_old
            .iter()
            .rev()
            .zip(seg_new.iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        suffix += matched;
        old_pos -= matched;
        new_pos -= matched;
        if matched < take {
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

/// Expands `[mid_start, mid_end)` out to line boundaries.
fn expand_to_line_boundaries(
    line_starts: &[u32],
    mid_start: usize,
    mid_end: usize,
    total_len: usize,
) -> (usize, usize) {
    if line_starts.is_empty() {
        return (0, total_len);
    }
    let start_idx = line_starts.partition_point(|&s| (s as usize) <= mid_start);
    let win_start = line_starts
        .get(start_idx.saturating_sub(1))
        .map_or(0, |&s| s as usize);
    let win_end = line_starts
        .iter()
        .find(|&&s| (s as usize) >= mid_end)
        .map_or(total_len, |&s| s as usize);
    (
        win_start.min(mid_start),
        win_end.max(mid_end).min(total_len).max(win_start),
    )
}

/// Calls `f` for every `\n` / `\r\n` / `\r`-terminated segment of
/// `text` (segments partition the text, breaks included).
fn for_each_line_segment(text: &str, f: &mut dyn FnMut(&str)) {
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            let end = if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i + 2
            } else {
                i + 1
            };
            f(&text[start..end]);
            start = end;
            i = end;
        } else if bytes[i] == b'\n' {
            f(&text[start..i + 1]);
            start = i + 1;
            i += 1;
        } else {
            i += 1;
        }
    }
    if start < text.len() {
        f(&text[start..]);
    }
}

/// Interns one side's lines. (`InternedInput` keeps a single token
/// stream per side in `before`/`after`; this helper fills `before`
/// or `after` depending on `is_before`.)
fn intern_lines_into(
    text: &str,
    input: &mut InternedInput<String>,
    offsets: &mut Vec<usize>,
    is_before: bool,
) {
    offsets.clear();
    offsets.push(0);
    let mut pos = 0usize;
    if is_before {
        input.before.clear();
        for_each_line_segment(text, &mut |segment| {
            let token = input.interner.intern(segment.to_owned());
            input.before.push(token);
            pos += segment.len();
            offsets.push(pos);
        });
    } else {
        input.after.clear();
        for_each_line_segment(text, &mut |segment| {
            let token = input.interner.intern(segment.to_owned());
            input.after.push(token);
            pos += segment.len();
            offsets.push(pos);
        });
    }
}

/// Trims the common byte prefix/suffix inside one hunk, aligned to
/// char boundaries in both segments. Returns
/// `(trimmed_prefix, old_end, new_end)` relative to segment starts.
fn trim_common_edges(old_seg: &str, new_seg: &str) -> (usize, usize, usize) {
    let old_bytes = old_seg.as_bytes();
    let new_bytes = new_seg.as_bytes();
    let mut prefix = old_bytes
        .iter()
        .zip(new_bytes)
        .take_while(|(a, b)| a == b)
        .count();
    while prefix > 0
        && ((prefix < old_bytes.len() && is_continuation(old_bytes[prefix]))
            || (prefix < new_bytes.len() && is_continuation(new_bytes[prefix])))
    {
        prefix -= 1;
    }
    let max_suffix = old_bytes.len().min(new_bytes.len()) - prefix;
    let mut suffix = old_bytes[prefix..]
        .iter()
        .rev()
        .zip(new_bytes[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count()
        .min(max_suffix);
    while suffix > 0 {
        let old_start = old_bytes.len() - suffix;
        let new_start = new_bytes.len() - suffix;
        let bad_old = old_start < old_bytes.len() && is_continuation(old_bytes[old_start]);
        let bad_new = new_start < new_bytes.len() && is_continuation(new_bytes[new_start]);
        if !bad_old && !bad_new {
            break;
        }
        suffix -= 1;
    }
    (prefix, old_bytes.len() - suffix, new_bytes.len() - suffix)
}

/// Streaming verification: applying `edits` (absolute old
/// coordinates) to `base_window` must reproduce `expected_window`.
/// Edits are assumed ascending inside the window (true by
/// construction); anything unexpected simply fails verification.
fn verify_window(
    base_window: &str,
    base_offset: usize,
    edits: &[ByteEdit],
    expected_window: &str,
) -> bool {
    let mut rebuilt = String::with_capacity(expected_window.len());
    let mut cursor = 0usize;
    for edit in edits {
        let start = (edit.start_byte as usize).checked_sub(base_offset);
        let end = (edit.end_byte as usize).checked_sub(base_offset);
        let (Some(start), Some(end)) = (start, end) else {
            return false;
        };
        if start < cursor || end < start || end > base_window.len() {
            return false;
        }
        rebuilt.push_str(&base_window[cursor..start]);
        rebuilt.push_str(&edit.new_text);
        cursor = end;
    }
    rebuilt.push_str(&base_window[cursor..]);
    rebuilt == expected_window
}

fn verify_whole(old: &Rope, new: &str, edits: &[ByteEdit]) -> bool {
    let mut rope = old.clone();
    apply_byte_edits_to_rope(&mut rope, edits).is_ok() && coords::rope_equals_str(&rope, new)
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
    let new_line_starts = coords::line_starts_for_str(new);
    let (old_win_start, old_win_end) =
        expand_to_line_boundaries(old_line_starts, prefix, old_mid_end, old.len_bytes());
    let (new_win_start, new_win_end) =
        expand_to_line_boundaries(&new_line_starts, prefix, new_mid_end, new.len());

    scratch.window_text.clear();
    for chunk in old.byte_slice(old_win_start..old_win_end).chunks() {
        scratch.window_text.push_str(chunk);
    }
    let new_window = &new[new_win_start..new_win_end];

    intern_lines_into(
        &scratch.window_text,
        &mut scratch.input,
        &mut scratch.before_offsets,
        true,
    );
    intern_lines_into(
        new_window,
        &mut scratch.input,
        &mut scratch.after_offsets,
        false,
    );

    let hunks: Vec<(Range<u32>, Range<u32>)> = {
        let DiffScratch { diff, input, .. } = &mut *scratch;
        diff.compute_with(
            Algorithm::Histogram,
            &input.before,
            &input.after,
            input.interner.num_tokens(),
        );
        diff.postprocess_no_heuristic(input);
        diff.hunks().map(|h| (h.before, h.after)).collect()
    };

    let mut byte_edits = ByteEditList::new();
    for (before, after) in hunks {
        let old_rel = scratch.before_offsets[before.start as usize]
            ..scratch.before_offsets[before.end as usize];
        let new_rel =
            scratch.after_offsets[after.start as usize]..scratch.after_offsets[after.end as usize];
        let old_seg = &scratch.window_text[old_rel.clone()];
        let new_seg = &new_window[new_rel.clone()];
        let (trim_pre, old_used_end, new_used_end) = trim_common_edges(old_seg, new_seg);
        let start_byte = old_rel.start + trim_pre;
        let end_byte = old_rel.start + old_used_end;
        let new_slice = &new_seg[trim_pre..new_used_end];
        if start_byte == end_byte && new_slice.is_empty() {
            continue;
        }
        byte_edits.push(ByteEdit {
            start_byte: crate::hash::u32_saturating(old_win_start + start_byte),
            end_byte: crate::hash::u32_saturating(old_win_start + end_byte),
            new_text: Arc::from(new_slice),
        });
    }

    if !verify_window(&scratch.window_text, old_win_start, &byte_edits, new_window) {
        byte_edits = single_edit(old_win_start, old_win_end, new_window);
    }
    finish_result(old, new, byte_edits, true, false)
}

fn block_span(
    blocks: &[crate::hash::BlockHash],
    range: &Range<u32>,
    fallback_end: usize,
) -> (usize, usize) {
    if range.is_empty() {
        let at = blocks
            .get(range.start as usize)
            .map_or(fallback_end, |b| b.start_byte as usize);
        return (at, at);
    }
    let start = blocks
        .get(range.start as usize)
        .map_or(fallback_end, |b| b.start_byte as usize);
    let end = blocks
        .get(range.end.saturating_sub(1) as usize)
        .map_or(fallback_end, |b| b.end_byte as usize);
    (start, end)
}

fn intern_blocks(
    blocks: &[crate::hash::BlockHash],
    interner: &mut HashMap<(u64, u32), Token>,
    tokens: &mut Vec<Token>,
) {
    tokens.clear();
    for block in blocks {
        let key = (block.hash, block.len());
        let next_id = u32::try_from(interner.len()).unwrap_or(u32::MAX);
        let token = *interner.entry(key).or_insert_with(|| Token(next_id));
        tokens.push(token);
    }
}

#[allow(clippy::too_many_arguments)]
fn tier3_block_diff(
    old: &Rope,
    new: &str,
    prefix: usize,
    old_mid_end: usize,
    new_mid_end: usize,
    block_size_bytes: usize,
    scratch: &mut DiffScratch,
) -> DiffResult {
    let old_mid_len = old_mid_end - prefix;
    let new_mid_len = new_mid_end - prefix;
    let largest_mid = old_mid_len.max(new_mid_len);
    // Bound the token count even for pathological configurations
    // (block_size_bytes = 1): at most MAX_BLOCK_TOKENS blocks.
    let minimum_block = largest_mid.div_ceil(MAX_BLOCK_TOKENS).max(1);
    let effective_block = block_size_bytes.max(minimum_block);

    scratch
        .old_blocks
        .rebuild_range(old, prefix..old_mid_end, effective_block);
    scratch
        .new_blocks
        .rebuild_str_range(new, prefix..new_mid_end, effective_block);

    let hunks: Vec<(Range<u32>, Range<u32>)> = {
        intern_blocks(
            &scratch.old_blocks.blocks,
            &mut scratch.block_interner,
            &mut scratch.before_tokens,
        );
        intern_blocks(
            &scratch.new_blocks.blocks,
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
        let (old_start, old_end) = block_span(&scratch.old_blocks.blocks, &before, old_mid_end);
        let (new_start, new_end) = block_span(&scratch.new_blocks.blocks, &after, new_mid_end);
        let new_text = &new[new_start..new_end];
        if old_start == old_end && new_text.is_empty() {
            continue;
        }
        byte_edits.push(ByteEdit {
            start_byte: crate::hash::u32_saturating(old_start),
            end_byte: crate::hash::u32_saturating(old_end),
            new_text: Arc::from(new_text),
        });
    }

    if !verify_whole(old, new, &byte_edits) {
        byte_edits = single_edit(prefix, old_mid_end, &new[prefix..new_mid_end]);
    }
    finish_result(old, new, byte_edits, false, true)
}

/// Diffs `old` against `new`, reusing `scratch` for the tier-2/3
/// workspaces. `old_line_starts` is the caller's line-start table
/// for `old` (used to expand the tier-2 window without rescanning);
/// pass an empty slice to have it computed here.
pub fn diff_ropes_with_line_starts(
    old: &Rope,
    new: &str,
    config: &DocumentConfig,
    scratch: &mut DiffScratch,
    old_line_starts: &[u32],
) -> DiffResult {
    if old.len_bytes() == new.len() && coords::rope_equals_str(old, new) {
        return DiffResult::default();
    }
    let owned_starts;
    let old_starts: &[u32] = if old_line_starts.is_empty() {
        owned_starts = coords::line_starts_for_rope(old);
        &owned_starts
    } else {
        old_line_starts
    };

    let prefix = common_prefix(old, new);
    let suffix = common_suffix(old, new, prefix);
    let old_len = old.len_bytes();
    let new_len = new.len();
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
    if old_len <= config.diff_byte_cap && new_len <= config.diff_byte_cap {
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

    // Tier 3: block-hash diff for large documents.
    tier3_block_diff(
        old,
        new,
        prefix,
        old_mid_end,
        new_mid_end,
        config.block_size_bytes.max(1),
        scratch,
    )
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
}
