//! One parsed document: a parser, its tree and a source snapshot,
//! with record-only edit notification and budgeted highlighting.

use crate::pack::{HighlightsData, HighlightsState, LanguageId, Pack, Registry};
use crate::token::{EditorToken, TokenBatch};
use scode_proto::{ByteRange, ErrorCode, Revision, ScodeError, ScodeResult};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tree_sitter::{InputEdit, Node, Parser, Point, Query, QueryCursor, StreamingIterator};

/// Byte ranges changed by a reparse: the bytes of the recorded
/// edits in the new text plus tree-sitter's structural changed
/// ranges between the edited previous tree and the new tree,
/// merged and in document order. They describe differences from
/// the previous tree only; every range stays inside the document.
pub type ChangedRanges = Vec<ByteRange>;

/// One node of a parsed tree, as reported by
/// [`Document::syntax_nodes`] for incremental-parse oracles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxNode {
    /// Node kind name.
    pub kind: String,
    /// Node byte range in the current document.
    pub range: ByteRange,
    /// True for an ERROR node.
    pub is_error: bool,
    /// True for a MISSING insertion node.
    pub is_missing: bool,
}

/// `E_NOT_FOUND` for an unregistered language id (cold).
#[cold]
fn not_found_err(language_id: LanguageId) -> ScodeError {
    ScodeError::new(
        ErrorCode::NotFound,
        format!("no language pack registered for {language_id}"),
    )
}

/// `E_PARSE` for a document larger than u32 byte offsets (cold).
#[cold]
fn too_large_err(len: usize) -> ScodeError {
    ScodeError::new(
        ErrorCode::Parse,
        format!("document of {len} bytes exceeds the u32 byte-offset limit"),
    )
}

/// `E_PARSE` when the parser produced no tree (cold).
#[cold]
fn parse_failed_err() -> ScodeError {
    ScodeError::internal("tree-sitter parser returned no tree")
}

/// `E_PARSE` for a grammar the parser rejects (cold).
#[cold]
fn language_err(pack_id: &str, error: &tree_sitter::LanguageError) -> ScodeError {
    let detail = match error {
        tree_sitter::LanguageError::Version(version) => format!(
            "grammar ABI version {version} is outside the supported range {}..={}",
            tree_sitter::MIN_COMPATIBLE_LANGUAGE_VERSION,
            tree_sitter::LANGUAGE_VERSION
        ),
        other => format!("grammar rejected by tree-sitter parser: {other:?}"),
    };
    ScodeError::new(
        ErrorCode::Parse,
        format!("language pack {pack_id:?}: {detail}"),
    )
}

/// `E_PARSE` for a replacement range that splits a character (cold).
#[cold]
fn boundary_err(range: ByteRange) -> ScodeError {
    ScodeError::invalid_range(format!(
        "byte range {range:?} does not lie on UTF-8 character boundaries"
    ))
}

/// `E_PARSE` when reparse text length disagrees with the pending
/// edits (W8 M2, cold). Pending edits are kept by the caller path.
#[cold]
fn desync_err(pending_len: usize, text_len: usize) -> ScodeError {
    ScodeError::new(
        ErrorCode::Parse,
        format!(
            "reparse text of {text_len} bytes does not match pending edits              (expected {pending_len} bytes); recorded edits kept"
        ),
    )
}

/// Converts a byte offset pair from tree-sitter (usize) to a
/// [`ByteRange`], saturating at u32::MAX defensively. Document
/// lengths are validated to fit u32 at open/reparse, so nodes of a
/// parsed tree never actually saturate.
#[inline]
fn byte_range_of(start: usize, end: usize) -> ByteRange {
    ByteRange::from_unordered(
        u32::try_from(start).unwrap_or(u32::MAX),
        u32::try_from(end).unwrap_or(u32::MAX),
    )
}

/// Row/byte-column points of `start` and `end` in `text`, in a
/// single scan (W8 opt #5; `input_edit` previously scanned twice).
/// Validated callers pass char boundaries with start <= end, but
/// the scan stays total (never panics) for other offsets.
fn points_at(text: &str, start: usize, end: usize) -> (Point, Point) {
    let mut row = 0usize;
    let mut column = 0usize;
    let mut start_point: Option<Point> = None;
    for (index, ch) in text.char_indices() {
        if index >= end {
            break;
        }
        if index == start {
            start_point = Some(Point { row, column });
        }
        if ch == '\n' {
            row += 1;
            column = 0;
        } else {
            column += ch.len_utf8();
        }
    }
    let end_point = Point { row, column };
    (start_point.unwrap_or(end_point), end_point)
}

/// The point reached by inserting `inserted` at `start`.
#[inline]
fn advance_point(start: Point, inserted: &str) -> Point {
    let mut point = start;
    for ch in inserted.chars() {
        if ch == '\n' {
            point.row += 1;
            point.column = 0;
        } else {
            point.column += ch.len_utf8();
        }
    }
    point
}

/// Builds the tree-sitter [`InputEdit`] for replacing `range` in
/// `old_text` with `new_text` -- the edit shape the NSH adapter
/// produces from `EditorTextEdit` before calling
/// [`Document::edited`]. Validates bounds (`E_PARSE` outside the
/// document) and UTF-8 character boundaries, and computes all
/// three points in byte coordinates.
pub fn input_edit(old_text: &str, range: ByteRange, new_text: &str) -> ScodeResult<InputEdit> {
    let len = u32::try_from(old_text.len()).map_err(|_| too_large_err(old_text.len()))?;
    range.validate(len)?;
    let start = range.start as usize;
    let end = range.end as usize;
    if !old_text.is_char_boundary(start) || !old_text.is_char_boundary(end) {
        return Err(boundary_err(range));
    }
    let (start_position, old_end_position) = points_at(old_text, start, end);
    let new_end_position = advance_point(start_position, new_text);
    let new_end_byte = start
        .checked_add(new_text.len())
        .ok_or_else(|| too_large_err(new_text.len()))?;
    Ok(InputEdit {
        start_byte: start,
        old_end_byte: end,
        new_end_byte,
        start_position,
        old_end_position,
        new_end_position,
    })
}

/// Query scans run in segments/windows of this many bytes
/// (W8 H2: 4 KiB, chosen so per-segment cursor restarts cost ~1%
/// on full-document highlight while bounding a no-match scan):
/// a QueryCursor capture iterator cannot be interrupted
/// while it scans a long stretch with no matches, so bounding
/// each scan to one segment bounds that overshoot. Captures are
/// reported for every segment they overlap; duplicates are
/// removed by normalize_tokens (highlight) or de-duplicated by
/// normalize_fold_ranges (folds).
const QUERY_SEGMENT_BYTES: usize = 4096;

/// Hard cap on nodes overlapping one query segment (W10 HIGH-1):
/// a single captures/matches step inside a deep ERROR subtree
/// costs with whole-tree depth, not segment bytes, so segments
/// whose overlapping-node count exceeds this cap are skipped
/// without running the query cursor at all. The count is
/// deterministic (independent of any time budget), which keeps
/// sliced highlighting equal to a full concatenation of slices:
/// a capped segment drops its tokens on every path that meets
/// it. The bench fixture peaks at ~945 overlapping nodes per
/// segment, far below this cap. A separate lower cap bounds
/// an overlapping ERROR node's child count (flat unclosed
/// constructs; MAX_ERROR_NODE_CHILDREN). The full
/// count runs only when sampled depth/ERROR-breadth indicates
/// a possibly pathological segment (segment_query_bounded).
const MAX_OVERLAPPING_NODES_PER_SEGMENT: usize = 8192;

/// Depth gate for folds segments only (W10 MEDIUM-1): a folds
/// segment whose first/last byte sits deeper than this is not
/// scanned. Valid nesting at that depth makes a segmented
/// matches sweep report every enclosing fold node per segment
/// (measured tens of ms per segment and growing), while the
/// highlight/bracket paths handle valid depth at a few ms per
/// segment and keep the higher overlapping-node cap above.
const MAX_FOLDS_SEGMENT_DEPTH: usize = 512;

/// Retained-byte cap for the per-revision bracket-token cache
/// (W10 opt #2), analogous to the token-cache caps in engine.rs.
/// Collections larger than this are used for the current call
/// but not retained.
const MAX_BRACKETS_CACHE_BYTES: usize = 1024 * 1024;

/// Child-count cap for an overlapping ERROR node (W10 HIGH-1
/// fuzz residual): a query step over a flat ERROR node costs
/// ~6 us per child for JSON-shaped trees (measured 43-50 ms
/// at 7.4k children, any segment size/position), so the ERROR
/// threshold is lower than the overlapping-node cap. Valid
/// large nodes are unaffected (this only applies to ERROR
/// nodes, whose breadth in ordinary typo-recovery trees is
/// small); tokens/folds inside a capped ERROR region drop.
const MAX_ERROR_NODE_CHILDREN: usize = 2048;

/// Half-open byte interval overlap test for tree-sitter nodes;
/// zero-width nodes (MISSING insertions) count as overlapping
/// the segment that contains their point.
#[inline]
fn node_overlaps(node: Node<'_>, start: usize, end: usize) -> bool {
    let node_start = node.start_byte();
    let node_end = node.end_byte();
    if node_start == node_end {
        return node_start >= start && node_start < end;
    }
    node_start < end && node_end > start
}

/// Counts nodes overlapping [start, end), stopping as soon as
/// the count exceeds cap (the caller only needs the over/under
/// decision). The walk is an explicit-stack DFS that seeks to
/// the first child overlapping start (TreeCursor
/// goto_first_child_for_byte) and stops scanning siblings once
/// they start at/after end, so it touches only overlapping
/// nodes plus O(depth) boundary children -- never the hundreds
/// of thousands of preceding siblings a naive walk would visit
/// on a large flat file. An overlapping ERROR node with more
/// than MAX_ERROR_NODE_CHILDREN children also returns cap+1:
/// unclosed constructs
/// parse as flat ERROR nodes with tens of thousands of
/// children, and a query step over such a node costs with its
/// breadth (measured 70-300 ms per segment at any segment
/// size/position), while valid large nodes (a source_file with
/// 20k children, an array with 40k children) query at a few
/// ms per segment.
fn overlapping_node_count_capped(root: Node<'_>, start: usize, end: usize, cap: usize) -> usize {
    let mut count = 0usize;
    let mut stack: Vec<Node<'_>> = vec![root];
    while let Some(node) = stack.pop() {
        if !node_overlaps(node, start, end) {
            continue;
        }
        if node.is_error() && (node.child_count() as usize) > MAX_ERROR_NODE_CHILDREN {
            return cap.saturating_add(1);
        }
        count = count.saturating_add(1);
        if count > cap {
            return count;
        }
        // Collect overlapping children from the first child that
        // contains/starts after start. Children are in document
        // order, so iteration stops at the first child starting
        // at/after end. W12 LOW-1: push children straight onto the
        // stack (no per-node temporary vec); visit order does not
        // affect the count or the over-cap decision.
        let mut cursor = node.walk();
        if cursor.goto_first_child_for_byte(start).is_none() {
            continue;
        }
        loop {
            let child = cursor.node();
            if child.start_byte() >= end {
                break;
            }
            if node_overlaps(child, start, end) {
                stack.push(child);
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }
    count
}

/// Sample depth above which a segment is treated as possibly
/// pathological and gets the full overlapping-node count.
const SEGMENT_SAMPLE_DEPTH_LIMIT: usize = 1024;

/// Whether the descent to byte pos passes a possibly
/// pathological ancestor: depth over the sample limit, or an
/// ERROR ancestor with more than MAX_ERROR_NODE_CHILDREN
/// children.
fn byte_looks_pathological(root: Node<'_>, pos: usize, depth_limit: usize) -> bool {
    let mut cursor = root.walk();
    let mut depth = 0usize;
    loop {
        let node = cursor.node();
        if node.is_error() && (node.child_count() as usize) > MAX_ERROR_NODE_CHILDREN {
            return true;
        }
        depth = depth.saturating_add(1);
        if depth > depth_limit {
            return true;
        }
        if cursor.goto_first_child_for_byte(pos).is_none() {
            return false;
        }
        if cursor.node().start_byte() > pos {
            return false;
        }
    }
}

/// Whether a query may run over [start, end) under the full
/// deterministic overlapping-node cap (W10 HIGH-1/MEDIUM-1).
/// Used by highlight's sampled gate (once triggered) and by
/// bracket collection.
#[inline]
fn segment_within_node_cap(root: Node<'_>, start: usize, end: usize) -> bool {
    overlapping_node_count_capped(root, start, end, MAX_OVERLAPPING_NODES_PER_SEGMENT)
        <= MAX_OVERLAPPING_NODES_PER_SEGMENT
}

/// Highlight variant of the cap: a cheap sampled pre-screen
/// (depth / ERROR breadth on the descents to the segment's
/// first, middle and last bytes) runs the full count only for
/// possibly pathological segments. Normal segments query
/// directly, so tiny-budget slicing keeps its progress per
/// call (a full count per segment would itself consume the
/// budget before the first capture). Catastrophic shapes are
/// caught: flat ERROR roots trip at the descent root, deep
/// unclosed subtrees trip at the segment edge they extend
/// past, and a deep region fully inside a segment is bounded
/// by its span (at most a few ms of query work).
#[inline]
fn segment_query_bounded(root: Node<'_>, start: usize, end: usize) -> bool {
    if start >= end {
        return true;
    }
    let mid = start.saturating_add(end.saturating_sub(start) / 2);
    for pos in [start, mid, end - 1] {
        if byte_looks_pathological(root, pos, SEGMENT_SAMPLE_DEPTH_LIMIT) {
            return segment_within_node_cap(root, start, end);
        }
    }
    true
}

/// Byte range of canonical block `block` (aligned to the
/// document start, `QUERY_SEGMENT_BYTES` wide, clipped to
/// `doc_len`).
#[inline]
fn canonical_block_range(block: usize, doc_len: usize) -> (usize, usize) {
    let start = block.saturating_mul(QUERY_SEGMENT_BYTES);
    let end = start.saturating_add(QUERY_SEGMENT_BYTES).min(doc_len);
    (start, end)
}

/// Appends the cached block tokens overlapping
/// `[segment_start, segment_end)` to `raw`, in cached
/// (query-cursor) order, stopping at the first token starting
/// after `range_start` once `deadline` has passed (the
/// highlight stop rule). Returns the stop position, if any.
fn collect_block_tokens(
    tokens: &[EditorToken],
    segment_start: usize,
    segment_end: usize,
    range_start: usize,
    deadline: Option<Instant>,
    raw: &mut Vec<EditorToken>,
) -> Option<usize> {
    for token in tokens {
        let token_start = token.range.start as usize;
        let token_end = token.range.end as usize;
        let overlaps = if token_start == token_end {
            token_start >= segment_start && token_start < segment_end
        } else {
            token_start < segment_end && token_end > segment_start
        };
        if !overlaps {
            continue;
        }
        if token_start > range_start && deadline.is_some_and(|d| Instant::now() >= d) {
            return Some(token_start);
        }
        raw.push(*token);
    }
    None
}

/// Node kinds treated as string/comment context for bracket
/// matching: a caret bracket inside one of these is ignored.
const STRING_OR_COMMENT_KINDS: &[&str] = &[
    "string",
    "string_literal",
    "raw_string_literal",
    "char_literal",
    "character_literal",
    "comment",
    "line_comment",
    "block_comment",
    "doc_comment",
];

/// Bracket bytes recognised by the scanner fallback.
#[inline]
const fn is_bracket(byte: u8) -> bool {
    matches!(byte, b'(' | b')' | b'[' | b']' | b'{' | b'}')
}

/// Whether an offset lies inside a string or comment node:
/// whether any node on the root-to-offset path is a string or
/// comment kind (docs/prd/050 section 5).
///
/// W13 F1: descend from the root with a TreeCursor (the
/// byte_looks_pathological pattern) instead of finding the
/// smallest named node and walking parent() to the root.
/// tree-sitter's ts_node_parent re-descends from the root on
/// every call, so the old walk was O(depth^2) (~31 ms at JSON
/// depth 875, ~250 ms at Rust depth ~1500, measured) and ran
/// before the bracket cache on every brackets_at call. The
/// cursor descent visits each visible ancestor of pos exactly
/// once (O(depth)): goto_first_child_for_byte lands on the
/// first visible child containing or starting after pos
/// (descending through invisible/
/// anonymous intermediates, whose kinds are never in
/// STRING_OR_COMMENT_KINDS), so when that child starts after
/// pos the offset lies in a gap and every ancestor has already
/// been checked. Equivalence with the old parent-walk is
/// pinned by the inside_string_or_comment_matches_parent_walk
/// test over string/comment/error fixtures.
fn inside_string_or_comment(root: Node<'_>, pos: usize) -> bool {
    let mut cursor = root.walk();
    loop {
        if STRING_OR_COMMENT_KINDS.contains(&cursor.node().kind()) {
            return true;
        }
        if cursor.goto_first_child_for_byte(pos).is_none() {
            return false;
        }
        if cursor.node().start_byte() > pos {
            return false;
        }
    }
}

/// One bracket token found by a query or by the scanner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BracketToken {
    /// Half-open byte range of the bracket.
    range: ByteRange,
    /// The bracket byte itself.
    byte: u8,
    /// True for an opening bracket.
    open: bool,
}

/// Bracket tokens cached for one revision, collected over a
/// contiguous byte window [window_start, window_end) of the
/// document (the whole document when the window reaches both
/// bounds). A cached pair found inside the window is conclusive;
/// a cached miss is conclusive only when the window reaches the
/// document bound in the direction the match search would run.
struct CachedBrackets {
    /// Revision the tokens were collected at.
    revision: Revision,
    /// Tokens in document order.
    tokens: Vec<BracketToken>,
    /// First byte of the collection window.
    window_start: usize,
    /// End (exclusive) of the collection window.
    window_end: usize,
}

impl CachedBrackets {
    /// Retained bytes of the cached token vec allocation
    /// (W12 LOW-2/opt #4: capacity, not length, so the byte cap
    /// bounds the actual retained allocation exactly).
    #[inline]
    fn retained_bytes(&self) -> usize {
        self.tokens
            .capacity()
            .saturating_mul(std::mem::size_of::<BracketToken>())
    }
}

/// Memoised highlight gate decisions for one revision (W12
/// LOW-1). `blocks` holds the bounded decision for each
/// canonical `QUERY_SEGMENT_BYTES` block (aligned to the
/// document start) already computed via `segment_query_bounded`
/// over the whole block. Highlight scans canonical blocks
/// clipped to the requested range, so a block's decision is
/// computed once per revision and reused by every slice that
/// touches the block, independent of slice start or budget.
/// `block_tokens` likewise caches each bounded block's mapped
/// tokens once, so the query-cursor restart (and its
/// re-enumeration of enclosing captures) is paid once per
/// block per revision, not once per slice.
struct GateCache {
    /// Revision the decisions were computed at.
    revision: Revision,
    /// Canonical block index -> query-bounded decision.
    blocks: HashMap<usize, bool>,
    /// Canonical block index -> mapped highlight tokens for the
    /// whole block, in query-cursor order (W12 LOW-1: computed
    /// once per revision so sliced calls filter cached tokens
    /// instead of restarting the query cursor and re-enumerating
    /// enclosing captures on every small advance).
    block_tokens: HashMap<usize, Vec<EditorToken>>,
    /// Retained allocation bytes of `block_tokens` (vec
    /// capacities), bounded by MAX_BLOCK_TOKENS_CACHE_BYTES.
    block_tokens_bytes: usize,
}

/// Retained-byte cap for the per-revision block-token cache,
/// mirroring MAX_BRACKETS_CACHE_BYTES.
const MAX_BLOCK_TOKENS_CACHE_BYTES: usize = 1024 * 1024;

impl GateCache {
    fn new(revision: Revision) -> Self {
        Self {
            revision,
            blocks: HashMap::new(),
            block_tokens: HashMap::new(),
            block_tokens_bytes: 0,
        }
    }
}

/// Bracket family canonical byte: parentheses, square brackets
/// and braces each form one family nesting against itself.
#[inline]
const fn bracket_family(byte: u8) -> u8 {
    match byte {
        b'(' | b')' => b'(',
        b'[' | b']' => b'[',
        _ => b'{',
    }
}

/// Finds the token matching `tokens[at]` by depth-counting tokens
/// of the same bracket family in document order.
fn match_bracket_pair(tokens: &[BracketToken], at: usize) -> Option<(ByteRange, ByteRange)> {
    let target = *tokens.get(at)?;
    let family = bracket_family(target.byte);
    let mut depth: i64 = 0;
    if target.open {
        for token in tokens.iter().skip(at) {
            if bracket_family(token.byte) != family {
                continue;
            }
            if token.open {
                depth += 1;
            } else {
                depth -= 1;
                if depth == 0 {
                    return Some((target.range, token.range));
                }
            }
        }
    } else {
        for token in tokens.iter().take(at + 1).rev() {
            if bracket_family(token.byte) != family {
                continue;
            }
            if token.open {
                depth -= 1;
                if depth == 0 {
                    return Some((token.range, target.range));
                }
            } else {
                depth += 1;
            }
        }
    }
    None
}

/// First bracket pair for any candidate position. Tokens are
/// sorted by start, so the candidate lookup is a binary search.
fn find_bracket_pair(
    tokens: &[BracketToken],
    candidates: &[usize],
) -> Option<(ByteRange, ByteRange)> {
    for &pos in candidates {
        let index = tokens.partition_point(|t| (t.range.start as usize) < pos);
        if tokens
            .get(index)
            .is_some_and(|t| t.range.start as usize == pos)
            && let Some(pair) = match_bracket_pair(tokens, index)
        {
            return Some(pair);
        }
    }
    None
}

/// Prioritised bracket result over `tokens` collected in
/// `[window_start, window_end)` (W12 MEDIUM-1). Candidates are
/// in priority order (byte at the caret, else byte before it):
/// a candidate's pair found inside the window is conclusive for
/// that candidate (all tokens between the pair are in the
/// window), and a miss is conclusive per candidate when its
/// token is present and the window reaches the bound its depth
/// search runs to, or when the candidate lies inside the window
/// but has no token. A lower-priority pair may only be returned
/// once every higher-priority candidate is conclusive-none; an
/// undecided higher-priority candidate makes the whole result
/// inconclusive. Returns `Some(Some(pair))` for a conclusive
/// pair, `Some(None)` when every candidate is conclusive-none,
/// and `None` when inconclusive.
fn prioritized_bracket_result(
    tokens: &[BracketToken],
    window_start: usize,
    window_end: usize,
    candidates: &[usize],
    doc_len: usize,
) -> Option<Option<(ByteRange, ByteRange)>> {
    for &pos in candidates {
        let index = tokens.partition_point(|t| (t.range.start as usize) < pos);
        let present = tokens
            .get(index)
            .is_some_and(|t| t.range.start as usize == pos);
        if !present {
            if pos < window_start || pos >= window_end {
                return None;
            }
            continue;
        }
        if let Some(pair) = match_bracket_pair(tokens, index) {
            return Some(Some(pair));
        }
        let token = &tokens[index];
        let conclusive = if token.open {
            window_end >= doc_len
        } else {
            window_start == 0
        };
        if !conclusive {
            return None;
        }
    }
    Some(None)
}

/// Conclusive cached bracket result, if the cached window
/// decides the candidates in priority order (see
/// `prioritized_bracket_result`).
fn cached_brackets_result(
    cache: &CachedBrackets,
    candidates: &[usize],
    doc_len: usize,
) -> Option<Option<(ByteRange, ByteRange)>> {
    prioritized_bracket_result(
        &cache.tokens,
        cache.window_start,
        cache.window_end,
        candidates,
        doc_len,
    )
}
/// Scans bracket tokens in `source`, skipping double-quoted
/// strings (with backslash escapes), line comments and block
/// comments. Byte-wise scanning is UTF-8 safe because every
/// delimiter recognised here is ASCII and ASCII bytes never occur
/// inside a multi-byte UTF-8 sequence. Char literals are not
/// recognised (documented scanner-fallback limitation); the
/// ancestry check in `brackets_at` covers the caret position.
fn scan_bracket_tokens(source: &[u8]) -> Vec<BracketToken> {
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < source.len() {
        match source[i] {
            b'"' => {
                i += 1;
                while i < source.len() {
                    match source[i] {
                        b'\\' => i = i.saturating_add(2),
                        b'"' => {
                            i += 1;
                            break;
                        }
                        b'\n' => break,
                        _ => i += 1,
                    }
                }
            }
            b'/' if source.get(i + 1) == Some(&b'/') => {
                while i < source.len() && source[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if source.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < source.len() && !(source[i] == b'*' && source[i + 1] == b'/') {
                    i += 1;
                }
                i = i.saturating_add(2);
            }
            byte @ (b'(' | b'[' | b'{') => {
                tokens.push(BracketToken {
                    range: byte_range_of(i, i + 1),
                    byte,
                    open: true,
                });
                i += 1;
            }
            byte @ (b')' | b']' | b'}') => {
                tokens.push(BracketToken {
                    range: byte_range_of(i, i + 1),
                    byte,
                    open: false,
                });
                i += 1;
            }
            _ => i += 1,
        }
    }
    tokens
}

fn floor_char_boundary(source: &str, pos: usize) -> usize {
    let mut boundary = pos.min(source.len());
    while boundary > 0 && !source.is_char_boundary(boundary) {
        boundary -= 1;
    }
    boundary
}

fn ceil_char_boundary(source: &str, pos: usize) -> usize {
    let mut boundary = pos.min(source.len());
    while boundary < source.len() && !source.is_char_boundary(boundary) {
        boundary += 1;
    }
    boundary
}

/// Normalises raw highlight tokens: clip to `[clip_start,
/// clip_end)`, drop empties, sort by start (longer first on ties),
/// clip overlaps against the previously emitted token, and merge
/// touching tokens of one kind. Mirrors the NSH `EditorTokens`
/// line discipline.
fn normalize_tokens(raw: Vec<EditorToken>, clip_start: u32, clip_end: u32) -> Vec<EditorToken> {
    let mut tokens: Vec<EditorToken> = raw
        .into_iter()
        .filter_map(|token| {
            let start = token.range.start.max(clip_start);
            let end = token.range.end.min(clip_end);
            (start < end).then_some(EditorToken {
                range: ByteRange::from_unordered(start, end),
                kind: token.kind,
            })
        })
        .collect();
    tokens.sort_by(|a, b| {
        a.range
            .start
            .cmp(&b.range.start)
            .then_with(|| b.range.end.cmp(&a.range.end))
    });
    let mut out: Vec<EditorToken> = Vec::with_capacity(tokens.len());
    for mut token in tokens {
        let mut action = 0u8; // 0 push, 1 merged, 2 dropped
        if let Some(last) = out.last_mut() {
            if token.range.start < last.range.end {
                token.range.start = last.range.end;
            }
            if token.range.start >= token.range.end {
                action = 2;
            } else if last.kind == token.kind && last.range.end == token.range.start {
                last.range.end = token.range.end;
                action = 1;
            }
        }
        if action == 0 {
            out.push(token);
        }
    }
    out
}

/// Expands a range to whole lines: from the start of the line
/// containing `range.start` to the end (before the newline) of
/// the line containing the last byte of `range`.
fn whole_line_range(source: &[u8], range: ByteRange) -> Option<ByteRange> {
    let len = source.len();
    let start_byte = (range.start as usize).min(len);
    let end_byte = (range.end as usize).min(len);
    if end_byte <= start_byte {
        return None;
    }
    let start = source[..start_byte]
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |p| p + 1);
    let last = end_byte - 1;
    let end = source[last..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(len, |p| last + p);
    if end <= start {
        return None;
    }
    // A fold must cover at least two lines.
    if !source[start..end].contains(&b'\n') {
        return None;
    }
    Some(byte_range_of(start, end))
}

/// Normalises fold ranges: whole lines only, duplicates removed,
/// and crossing ranges (partial overlaps) dropped. Properly
/// nested ranges (a fold inside a fold) are kept. Sorted by
/// start, then by decreasing end.
fn normalize_fold_ranges(ranges: Vec<ByteRange>, source: &[u8]) -> Vec<ByteRange> {
    let mut expanded: Vec<ByteRange> = ranges
        .into_iter()
        .filter_map(|r| whole_line_range(source, r))
        .collect();
    expanded.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| b.end.cmp(&a.end)));
    let mut kept: Vec<ByteRange> = Vec::with_capacity(expanded.len());
    let mut open: Vec<ByteRange> = Vec::new();
    for range in expanded {
        while matches!(open.last(), Some(top) if top.end <= range.start) {
            open.pop();
        }
        if let Some(top) = open.last()
            && (*top == range || range.end > top.end)
        {
            continue;
        }
        kept.push(range);
        open.push(range);
    }
    kept
}

/// One parsed document: a reused tree-sitter `Parser`, the
/// current `Tree`, and the source snapshot the tree was parsed
/// from. There is deliberately no scode-doc dependency: the
/// caller supplies the current text to [`Document::reparse`].
///
/// Ownership: the snapshot is an `Arc<str>`. [`Document::open`]
/// and [`Document::reparse`] build one from `&str`; callers that
/// already own a shared handle (`TextSnapshot` / `Arc<str>` from
/// ADR-0013) use [`Document::open_shared`] /
/// [`Document::reparse_shared`] to avoid a full-text copy. Line
/// endings are the caller's responsibility: NSH normalises to LF
/// on input (references/nsh/crates/nsh-base/src/editor/buffer.rs
/// lines 1-9), and scode-syntax never rewrites byte offsets.
pub struct Document {
    /// Interned pack id this document was opened with.
    language_id: LanguageId,
    /// Compiled pack (shared with the registry).
    pack: Arc<Pack>,
    /// Reused parser for this document's language.
    parser: Parser,
    /// Current tree; always present after a successful open.
    tree: Option<tree_sitter::Tree>,
    /// Source snapshot the tree was parsed from.
    source: Arc<str>,
    /// Validated source length in bytes (fits u32).
    len_bytes: u32,
    /// Edits recorded by `edited` and not yet reparsed.
    pending_edits: Vec<InputEdit>,
    /// Document length after all pending edits (W8 H1/M2: tracked
    /// across `edited` calls since the last reparse; never derived
    /// from the stale `source` snapshot once edits are pending).
    pending_len: usize,
    /// Bracket tokens cached for the current revision (W8 opt #3;
    /// cleared by `edited` and `reparse`; retained bytes bounded
    /// by MAX_BRACKETS_CACHE_BYTES, W10 opt #2).
    brackets_cache: RefCell<Option<CachedBrackets>>,
    /// Memoised highlight gate decisions for the current
    /// revision (W12 LOW-1; cleared by `edited` and `reparse`).
    gate_cache: RefCell<Option<GateCache>>,
    /// Revision of the current tree (bumped by each reparse).
    revision: Revision,
    /// Successful parses performed (diagnostic counter).
    parse_count: u64,
}

impl Document {
    /// Opens and parses a document. An unregistered language id
    /// is `E_NOT_FOUND`; a grammar the parser rejects (for
    /// example an ABI version outside tree-sitter's supported
    /// range) is `E_PARSE`.
    pub fn open(registry: &Registry, language_id: LanguageId, text: &str) -> ScodeResult<Self> {
        Self::open_shared(registry, language_id, Arc::from(text))
    }

    /// Opens and parses a document from an owned shared text handle.
    /// Identical to [`Document::open`] except the supplied
    /// `Arc<str>` becomes the document snapshot directly, with no
    /// full-text copy or re-creation.
    pub fn open_shared(
        registry: &Registry,
        language_id: LanguageId,
        text: Arc<str>,
    ) -> ScodeResult<Self> {
        let pack = registry
            .pack_arc(language_id)
            .ok_or_else(|| not_found_err(language_id))?;
        let len_bytes = u32::try_from(text.len()).map_err(|_| too_large_err(text.len()))?;
        let mut parser = Parser::new();
        parser
            .set_language(&pack.grammar)
            .map_err(|e| language_err(&pack.id, &e))?;
        let tree = parser
            .parse(text.as_ref(), None)
            .ok_or_else(parse_failed_err)?;
        Ok(Self {
            language_id,
            pack,
            parser,
            tree: Some(tree),
            source: text,
            len_bytes,
            pending_edits: Vec::new(),
            pending_len: len_bytes as usize,
            brackets_cache: RefCell::new(None),
            gate_cache: RefCell::new(None),
            revision: Revision::ZERO,
            parse_count: 1,
        })
    }

    /// Records text edits against the current tree: applies each
    /// `tree_sitter::Tree::edit` and remembers the edit, nothing
    /// else. O(edits), no parse -- safe on the engine thread,
    /// matching the NSH `EditorHighlighter::edited` contract.
    ///
    /// Edits describe sequential changes: each edit's coordinates
    /// are in the text after the previous edit of the list (build
    /// them with [`input_edit`]). An edit whose byte ranges do not
    /// fit the evolving document length is dropped defensively
    /// instead of being applied; NSH supplies valid edits.
    pub fn edited(&mut self, edits: &[InputEdit]) {
        // W8 H1: the evolving length carries across calls since
        // the last reparse; it is never re-derived from source.
        let mut len = self.pending_len;
        for edit in edits {
            let Some(new_len) = sequential_len(len, edit) else {
                continue;
            };
            if let Some(tree) = self.tree.as_mut() {
                tree.edit(edit);
            }
            self.pending_edits.push(*edit);
            len = new_len;
        }
        self.pending_len = len;
        *self.brackets_cache.borrow_mut() = None;
        *self.gate_cache.borrow_mut() = None;
    }

    /// Reparses `text` incrementally against the edited tree and
    /// returns the changed ranges. With several recorded edits
    /// and no intervening reparse (a revision gap) this still
    /// parses once against the sequentially edited tree. Without
    /// recorded edits the parse is fresh, so a tree can never be
    /// reused against text it was not edited to match. Bumps the
    /// document revision on success.
    ///
    /// W8 M2: with pending edits, text must be exactly the text
    /// those edits describe. A length mismatch is E_PARSE and
    /// the pending edits (and old tree) are kept, so the caller can
    /// retry with the correct text. A same-length unrelated text
    /// cannot be detected here -- that precondition is the caller
    /// contract, stated loudly rather than checked silently.
    ///
    /// W70 tree oracle: one parser pass per reparse, seeded from
    /// the previous tree whether or not it has an error. From an
    /// error-free previous tree the result has an error exactly
    /// when a fresh parse of the same text would, and equals a
    /// fresh parse when error-free. From an error tree the result
    /// equals a fresh parse whenever it is error-free; while it has
    /// an error it may regroup nodes differently from a fresh parse
    /// (tree-sitter reuses unchanged non-fragile subtrees of error
    /// trees) and a fresh parse of the same text may be error-free
    /// (a stale error; measured 2 in 1.28 M error-state reparses),
    /// which clears on the next edit inside the stale node or on
    /// reopen. Every node range lies within the text. The changed
    /// ranges cover the edited bytes and never leave the text; after
    /// an error-state edit the new tree can differ from a fresh
    /// parse outside them.
    pub fn reparse(&mut self, text: &str) -> ScodeResult<ChangedRanges> {
        self.reparse_impl(Arc::from(text), true)
    }

    /// Reparses like [`Document::reparse`] from an owned shared text
    /// handle, storing the supplied `Arc<str>` directly as the new
    /// snapshot with no full-text copy or re-creation when the
    /// caller already owns the shared handle (ADR-0013). The
    /// pending-edit check, seeding, tree invariants and revision
    /// bump are identical to `reparse`.
    pub fn reparse_shared(&mut self, text: Arc<str>) -> ScodeResult<ChangedRanges> {
        self.reparse_impl(text, true)
    }

    /// Reparses like Document::reparse but skips computing the
    /// changed ranges, for callers that discard them. The
    /// resulting tree, revision and parse count are identical;
    /// only the returned ranges are omitted.
    pub fn reparse_skip_changed_ranges(&mut self, text: &str) -> ScodeResult<()> {
        self.reparse_impl(Arc::from(text), false)?;
        Ok(())
    }

    fn reparse_impl(
        &mut self,
        text: Arc<str>,
        want_changed_ranges: bool,
    ) -> ScodeResult<ChangedRanges> {
        let len_bytes = u32::try_from(text.len()).map_err(|_| too_large_err(text.len()))?;
        if !self.pending_edits.is_empty() && text.len() != self.pending_len {
            return Err(desync_err(self.pending_len, text.len()));
        }
        let use_old_tree = !self.pending_edits.is_empty();
        let old_tree = self.tree.take();
        let parsed = self.parser.parse(
            text.as_ref(),
            if use_old_tree {
                old_tree.as_ref()
            } else {
                None
            },
        );
        let Some(new_tree) = parsed else {
            self.tree = old_tree;
            return Err(parse_failed_err());
        };
        let changed: ChangedRanges = if !want_changed_ranges {
            Vec::new()
        } else if let Some(old) = old_tree.as_ref().filter(|_| use_old_tree) {
            let mut ranges = edited_ranges(&self.pending_edits);
            ranges.extend(
                old.changed_ranges(&new_tree)
                    .map(|r| byte_range_of(r.start_byte, r.end_byte)),
            );
            merge_ranges(ranges)
                .iter()
                .map(|range| clamp_changed_range(*range, len_bytes))
                .collect()
        } else if text.as_ref() != self.source.as_ref() {
            vec![ByteRange {
                start: 0,
                end: len_bytes,
            }]
        } else {
            Vec::new()
        };
        let text_len = text.len();
        self.tree = Some(new_tree);
        self.source = text;
        self.len_bytes = len_bytes;
        self.pending_len = text_len;
        *self.brackets_cache.borrow_mut() = None;
        *self.gate_cache.borrow_mut() = None;
        self.pending_edits.clear();
        self.revision = self.revision.next();
        self.parse_count = self.parse_count.wrapping_add(1);
        Ok(changed)
    }

    /// Memoised canonical-block highlight gate (W12 LOW-1):
    /// whether the canonical `QUERY_SEGMENT_BYTES` block
    /// `block` (aligned to the document start, clipped to the
    /// document end) may be query-scanned, computed once per
    /// revision via `segment_query_bounded` over the whole
    /// block and reused by every slice touching the block.
    /// The decision depends only on (revision, block), never on
    /// budget or slice start, so tiny-budget slicing does not
    /// repay the sampled descents and full count on every small
    /// advance; a capped block drops its tokens on every path.
    fn block_query_bounded_cached(&self, root: Node<'_>, block: usize) -> bool {
        let doc_len = self.len_bytes as usize;
        let (block_start, block_end) = canonical_block_range(block, doc_len);
        if block_start >= block_end {
            return true;
        }
        let mut slot = self.gate_cache.borrow_mut();
        let cache = slot.get_or_insert_with(|| GateCache::new(self.revision));
        if cache.revision != self.revision {
            *cache = GateCache::new(self.revision);
        }
        if let Some(&bounded) = cache.blocks.get(&block) {
            return bounded;
        }
        let bounded = segment_query_bounded(root, block_start, block_end);
        cache.blocks.insert(block, bounded);
        bounded
    }

    /// Computes the mapped highlight tokens for the whole
    /// canonical block `[block_start, block_end)` in one query
    /// pass over the block (W12 LOW-1). Unmappable captures are
    /// dropped; token order is query-cursor order.
    fn compute_block_tokens(
        &self,
        highlights: &HighlightsData,
        root: Node<'_>,
        block_start: usize,
        block_end: usize,
        source: &[u8],
    ) -> Vec<EditorToken> {
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(block_start..block_end);
        let mut captures = cursor.captures(highlights.query(), root, source);
        let mut tokens = Vec::new();
        while let Some((query_match, _)) = captures.next() {
            for capture in query_match.captures() {
                if let Some(kind) = highlights.capture_kind(capture.index) {
                    tokens.push(EditorToken {
                        range: byte_range_of(capture.node.start_byte(), capture.node.end_byte()),
                        kind,
                    });
                }
            }
        }
        tokens
    }

    /// Highlights `range` within `budget`, returning a
    /// [`TokenBatch`]. The range is clamped to the document
    /// and snapped outward to char boundaries, so every token
    /// range start and end is a char boundary;
    /// this method is infallible and never panics.
    ///
    /// Budget contract: captures are collected until the
    /// collecting deadline (90% of the budget, reserving the
    /// remainder for normalisation) passes, checked on every
    /// collected token in the collect phase and between 4 KiB
    /// scan segments regardless of position (first-touch block
    /// computation runs to block completion before the collect
    /// check; see the node-cap paragraph below) -- there is no
    /// first-line
    /// guarantee (W8 H2), so a huge or pathological first line
    /// stops mid-line. It then stops with complete false and
    /// next_from at the first capture starting after range.start,
    /// so an incomplete batch always advances the caller slice
    /// (its token list may be empty when every capture in the
    /// window is unmappable). Tokens are clipped to the
    /// snapped range; an incomplete batch clips its end down
    /// to the char boundary at or before next_from.
    ///
    /// Node cap (W10 HIGH-1): before a segment is query-scanned,
    /// its canonical block's overlapping-node count is capped (see
    /// MAX_OVERLAPPING_NODES_PER_SEGMENT). A capped segment is not
    /// scanned at all -- its tokens are dropped on this and every
    /// sliced path (deterministic, independent of budget) -- and
    /// the batch stops incomplete at that segment's end (complete
    /// when the capped segment is the last one), so the caller
    /// slice loop still progresses and terminates. W12 LOW-1:
    /// segments are canonical blocks clipped to the range; the
    /// gate decision and the block's mapped tokens are memoised
    /// per (revision, canonical block) under a 1 MiB retained
    /// cap, so tiny-budget slicing over a deep tree does not
    /// repay the sampled descents, full count, or query-cursor
    /// restart on every small advance; a capped block drops its
    /// tokens on every path. First touch of a block computes its
    /// tokens in one gate-bounded pass, which runs to block
    /// completion before the collect deadline is checked (W13
    /// wording residual; the per-token check describes only
    /// the collect phase).
    ///
    /// Calling this while edits are recorded but not yet
    /// reparsed returns an incomplete empty batch at
    /// `range.start`: stale tokens are never emitted. Call
    /// [`Document::reparse`] first (the NSH job does exactly
    /// this between its `edited` and `highlight` calls).
    ///
    /// The first highlight for a language compiles its highlights
    /// query once (pay it ahead of time with
    /// [`Pack::prewarm_highlights`]); while another thread is
    /// compiling that query this returns an incomplete empty batch
    /// at `range.start` without waiting. A broken query disables
    /// highlighting with a PackWarning recorded on the pack.
    pub fn highlight(&self, range: ByteRange, budget: Duration) -> TokenBatch {
        let start = range.start.min(self.len_bytes);
        let end = range.end.min(self.len_bytes).max(start);
        if start >= end {
            return TokenBatch {
                tokens: Vec::new(),
                complete: true,
                next_from: end,
            };
        }
        if !self.pending_edits.is_empty() {
            return TokenBatch {
                tokens: Vec::new(),
                complete: false,
                next_from: start,
            };
        }
        let empty_batch = TokenBatch {
            tokens: Vec::new(),
            complete: true,
            next_from: end,
        };
        let Some(tree) = self.tree.as_ref() else {
            return empty_batch;
        };
        let source = self.source.as_bytes();
        let start = floor_char_boundary(&self.source, start as usize) as u32;
        let end = ceil_char_boundary(&self.source, end as usize) as u32;
        let start_usize = start as usize;
        let end_usize = end as usize;
        let highlights = match self.pack.highlights_state() {
            HighlightsState::Ready(data) => data,
            HighlightsState::Disabled => {
                return TokenBatch {
                    tokens: Vec::new(),
                    complete: true,
                    next_from: end,
                };
            }
            HighlightsState::Compiling => {
                return TokenBatch {
                    tokens: Vec::new(),
                    complete: false,
                    next_from: start,
                };
            }
        };
        let started = Instant::now();
        // Collecting stops at 90% of the budget (when the budget
        // is large enough for the reserve to matter), reserving
        // the remainder for normalisation and return so the call
        // as a whole lands within the supplied budget. There is
        // no first-line override (W8 H2). Overflow (for example
        // Duration::MAX, W8 L1) yields no deadline: collection
        // then simply never stops for time.
        let collect_budget = if budget > Duration::from_micros(100) {
            budget.mul_f64(0.9)
        } else {
            budget
        };
        let deadline = started.checked_add(collect_budget);
        let root = tree.root_node();
        let mut raw: Vec<EditorToken> = Vec::new();
        let mut stopped_at: Option<usize> = None;
        // W8 H2: scan in segments. The deadline is checked on
        // every capture (mid-line included) AND between segments:
        // a single captures.next() scanning a long no-match stretch
        // (e.g. a 100 KB line of bare identifiers) cannot be
        // interrupted, so each such scan is bounded to one segment.
        // Stop only strictly past range.start, so even a zero
        // budget processes the first segment captures at the slice
        // start and next_from always advances.
        let mut segment_start = start_usize;
        while segment_start < end_usize {
            if segment_start > start_usize && deadline.is_some_and(|d| Instant::now() >= d) {
                stopped_at = Some(segment_start);
                break;
            }
            // W12 LOW-1: segments are canonical
            // QUERY_SEGMENT_BYTES blocks clipped to the range (the
            // first segment may be a partial block starting at
            // range.start), so the per-block gate decision is
            // reusable across slices regardless of slice start.
            let block = segment_start / QUERY_SEGMENT_BYTES;
            let segment_end = block
                .saturating_add(1)
                .saturating_mul(QUERY_SEGMENT_BYTES)
                .min(end_usize);
            // W10 HIGH-1: do not query-scan a segment inside a deep
            // ERROR subtree -- one captures.next() there costs with
            // whole-tree depth and cannot be interrupted. Stopping
            // at segment_end is deterministic, so sliced
            // concatenation still equals a clipped full run.
            if !self.block_query_bounded_cached(root, block) {
                stopped_at = Some(segment_end);
                break;
            }
            // W12 LOW-1: serve the segment from the block's
            // cached tokens when present (filtering is cheap and
            // deadline-checked per token); on first touch compute
            // the whole block's tokens once and cache them under
            // the retained-byte cap.
            let cached_stop = {
                let slot = self.gate_cache.borrow();
                slot.as_ref()
                    .filter(|cache| cache.revision == self.revision)
                    .and_then(|cache| cache.block_tokens.get(&block))
                    .map(|tokens| {
                        collect_block_tokens(
                            tokens,
                            segment_start,
                            segment_end,
                            start_usize,
                            deadline,
                            &mut raw,
                        )
                    })
            };
            let stop = match cached_stop {
                Some(stop) => stop,
                None => {
                    let (block_start, block_end) =
                        canonical_block_range(block, self.len_bytes as usize);
                    let tokens =
                        self.compute_block_tokens(highlights, root, block_start, block_end, source);
                    let stop = collect_block_tokens(
                        &tokens,
                        segment_start,
                        segment_end,
                        start_usize,
                        deadline,
                        &mut raw,
                    );
                    let cost = tokens
                        .capacity()
                        .saturating_mul(std::mem::size_of::<EditorToken>());
                    let mut slot = self.gate_cache.borrow_mut();
                    let cache = slot.get_or_insert_with(|| GateCache::new(self.revision));
                    if cache.revision != self.revision {
                        *cache = GateCache::new(self.revision);
                    }
                    if !cache.block_tokens.contains_key(&block)
                        && cache.block_tokens_bytes.saturating_add(cost)
                            <= MAX_BLOCK_TOKENS_CACHE_BYTES
                    {
                        cache.block_tokens_bytes = cache.block_tokens_bytes.saturating_add(cost);
                        cache.block_tokens.insert(block, tokens);
                    }
                    stop
                }
            };
            if let Some(stop) = stop {
                stopped_at = Some(stop);
                break;
            }
            segment_start = segment_end;
        }
        let (complete, next_from) = match stopped_at {
            Some(pos) => {
                let pos = byte_range_of(pos, pos).start.clamp(start, end);
                (pos >= end, pos)
            }
            None => (true, end),
        };
        let clip_end = if complete {
            end
        } else {
            floor_char_boundary(&self.source, next_from as usize) as u32
        };
        TokenBatch {
            tokens: normalize_tokens(raw, start, clip_end),
            complete,
            next_from: if complete { end } else { next_from },
        }
    }

    /// Fold ranges from the pack's folds query (captures named
    /// @fold), normalised: whole lines only, at least two lines,
    /// duplicates and crossing ranges removed. No folds query
    /// (or a broken one, disabled on first use) yields an
    /// empty vec, not an error.
    pub fn folds(&self) -> ScodeResult<Vec<ByteRange>> {
        self.folds_in(ByteRange {
            start: 0,
            end: self.len_bytes,
        })
    }

    /// Fold ranges intersecting `range` (W8 opt #4: viewport
    /// variant of [Document::folds], which is kept whole-document).
    /// The query cursor is restricted to the clamped range; ranges
    /// are then normalised exactly as in folds() (whole lines, at
    /// least two lines, duplicates and crossings removed), so a
    /// fold whose start lies in the window is returned whole.
    ///
    /// W10 MEDIUM-1: the range is scanned in QUERY_SEGMENT_BYTES
    /// segments and a segment over the overlapping-node cap is
    /// skipped without running the query cursor, so folds are a
    /// bounded partial hint on deep/error trees instead of an
    /// unbounded matches() sweep. Scanning stops at the first
    /// segment whose sampled descents (start/mid/end) pass a
    /// depth over MAX_FOLDS_SEGMENT_DEPTH or an ERROR ancestor
    /// over MAX_ERROR_NODE_CHILDREN children.
    ///
    /// W13 F3: while edits are recorded but not yet reparsed
    /// this returns an empty vec, mirroring highlight's pending
    /// guard -- the stale tree and the edited source snapshot
    /// must never be mixed. Call [`Document::reparse`] first
    /// ([`Document::folds`] inherits this guard).
    pub fn folds_in(&self, range: ByteRange) -> ScodeResult<Vec<ByteRange>> {
        if !self.pending_edits.is_empty() {
            return Ok(Vec::new());
        }
        let Some(query) = self.pack.folds() else {
            return Ok(Vec::new());
        };
        let Some(tree) = self.tree.as_ref() else {
            return Ok(Vec::new());
        };
        let start = range.start.min(self.len_bytes);
        let end = range.end.min(self.len_bytes).max(start);
        if start >= end {
            return Ok(Vec::new());
        }
        let root = tree.root_node();
        let source = self.source.as_bytes();
        let mut ranges = Vec::new();
        let mut segment_start = start as usize;
        let end_usize = end as usize;
        while segment_start < end_usize {
            let segment_end = (segment_start + QUERY_SEGMENT_BYTES).min(end_usize);
            // W10 MEDIUM-1: stop at the first segment inside a
            // deep/error subtree (do not query it); folds are
            // hints, so the result is partial there. Stopping
            // (rather than skipping ahead) also bounds repeated
            // preflight walks over the same enclosing ancestors.
            let segment_mid = segment_start + (segment_end - segment_start) / 2;
            if byte_looks_pathological(root, segment_start, MAX_FOLDS_SEGMENT_DEPTH)
                || byte_looks_pathological(root, segment_mid, MAX_FOLDS_SEGMENT_DEPTH)
                || byte_looks_pathological(
                    root,
                    segment_end.saturating_sub(1),
                    MAX_FOLDS_SEGMENT_DEPTH,
                )
            {
                break;
            }
            let mut cursor = QueryCursor::new();
            cursor.set_byte_range(segment_start..segment_end);
            let mut matches = cursor.matches(query, root, source);
            while let Some(query_match) = matches.next() {
                for capture in query_match.captures() {
                    let is_fold = query
                        .capture_names()
                        .get(capture.index as usize)
                        .is_some_and(|name| *name == "fold");
                    if is_fold {
                        ranges.push(byte_range_of(
                            capture.node.start_byte(),
                            capture.node.end_byte(),
                        ));
                    }
                }
            }
            segment_start = segment_end;
        }
        Ok(normalize_fold_ranges(ranges, source))
    }

    /// The bracket pair at `offset` (the byte at `offset`, else
    /// the byte before it for a caret between characters), as
    /// (open, close) ranges. Returns None when the position is
    /// not on a bracket, when the bracket is inside a string or
    /// comment (decided by tree-sitter ancestry), or when no
    /// match exists (or the query path finds none).
    ///
    /// With a brackets query, @open/@close captures are collected
    /// and matched by same-byte depth counting. Without one (or
    /// when the aspect was disabled), a byte scanner that skips
    /// strings and comments provides the fallback.
    /// An offset past the document end is `E_PARSE`.
    ///
    /// W13 F3: while edits are recorded but not yet reparsed
    /// this returns None (after the bounds check above),
    /// mirroring highlight's pending guard -- a pair computed
    /// from the stale source snapshot is never returned. Call
    /// [`Document::reparse`] first.
    ///
    /// W10 MEDIUM-1/opt #2: query tokens are collected in a window
    /// expanding around the caret (doubling from ~4 KiB) until the
    /// pair is found or the window reaches the document bounds,
    /// instead of a whole-document sweep on the first call per
    /// revision. A window over the overlapping-node cap falls
    /// back to the linear byte scanner over the whole document.
    /// Collected tokens are cached per revision with their window
    /// and retained only under MAX_BRACKETS_CACHE_BYTES.
    /// W12 MEDIUM-1: expansion and the cache only decide the call
    /// once candidates are decided in priority order, so a
    /// visible lower-priority pair never pre-empts a primary
    /// candidate whose match lies beyond the window.
    pub fn brackets_at(&self, offset: u32) -> ScodeResult<Option<(ByteRange, ByteRange)>> {
        if offset > self.len_bytes {
            return Err(ScodeError::out_of_bounds(format!(
                "bracket offset {offset} exceeds document length {}",
                self.len_bytes
            )));
        }
        if !self.pending_edits.is_empty() {
            return Ok(None);
        }
        let Some(tree) = self.tree.as_ref() else {
            return Ok(None);
        };
        let source = self.source.as_bytes();
        let mut candidates: Vec<usize> = Vec::with_capacity(2);
        let at = offset as usize;
        if at < source.len() && is_bracket(source[at]) {
            candidates.push(at);
        }
        if at > 0 && is_bracket(source[at - 1]) {
            candidates.push(at - 1);
        }
        if candidates.is_empty() {
            return Ok(None);
        }
        let root = tree.root_node();
        for pos in &candidates {
            if inside_string_or_comment(root, *pos) {
                return Ok(None);
            }
        }
        // W8 opt #3 / W10: bracket tokens are cached per revision
        // with their collection window (cleared by edited() and
        // reparse()) and reused only when conclusive for these
        // candidates; a caret not on a bracket already returned
        // above without touching the cache.
        let cached = {
            let cache = self.brackets_cache.borrow();
            match cache.as_ref() {
                Some(entry) if entry.revision == self.revision => {
                    cached_brackets_result(entry, &candidates, source.len())
                }
                _ => None,
            }
        };
        if let Some(pair) = cached {
            return Ok(pair);
        }
        let (tokens, window_start, window_end) = match self.pack.brackets() {
            Some(query) => self.collect_brackets_expanding(
                query,
                root,
                candidates.first().copied().unwrap_or(at),
                &candidates,
            ),
            None => (scan_bracket_tokens(source), 0, source.len()),
        };
        let pair = find_bracket_pair(&tokens, &candidates);
        let entry = CachedBrackets {
            revision: self.revision,
            tokens,
            window_start,
            window_end,
        };
        // W10 opt #2: retain the collection only under the byte cap.
        if entry.retained_bytes() <= MAX_BRACKETS_CACHE_BYTES {
            *self.brackets_cache.borrow_mut() = Some(entry);
        }
        Ok(pair)
    }

    /// Collects bracket tokens in an expanding window around
    /// `primary` until a candidate pair is found or the window
    /// covers the whole document (W10 MEDIUM-1). A window over
    /// the overlapping-node cap uses the linear scanner fallback
    /// over the whole document instead of an unbounded query
    /// sweep. Returns (tokens, window_start, window_end).
    fn collect_brackets_expanding(
        &self,
        query: &Query,
        root: Node<'_>,
        primary: usize,
        candidates: &[usize],
    ) -> (Vec<BracketToken>, usize, usize) {
        let source = self.source.as_bytes();
        let doc_len = source.len();
        let mut radius = QUERY_SEGMENT_BYTES / 2;
        loop {
            let window_start = primary.saturating_sub(radius);
            let window_end = primary
                .saturating_add(1)
                .saturating_add(radius)
                .min(doc_len);
            if !segment_within_node_cap(root, window_start, window_end) {
                return (scan_bracket_tokens(source), 0, doc_len);
            }
            let tokens = self.bracket_tokens_from_query(query, root, window_start, window_end);
            let covers_doc = window_start == 0 && window_end >= doc_len;
            // W12 MEDIUM-1: stop early only when the window decides
            // the candidates in priority order; a lower-priority
            // pair visible in the window must not pre-empt an
            // undecided primary candidate whose match may lie
            // beyond the window.
            if covers_doc
                || prioritized_bracket_result(
                    &tokens,
                    window_start,
                    window_end,
                    candidates,
                    doc_len,
                )
                .is_some()
            {
                return (tokens, window_start, window_end);
            }
            radius = radius.saturating_mul(2);
        }
    }

    /// Collects @open/@close capture tokens from the brackets
    /// query within [window_start, window_end), in document order.
    fn bracket_tokens_from_query(
        &self,
        query: &Query,
        root: Node<'_>,
        window_start: usize,
        window_end: usize,
    ) -> Vec<BracketToken> {
        let source = self.source.as_bytes();
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(window_start..window_end);
        let mut captures = cursor.captures(query, root, source);
        let mut tokens = Vec::new();
        while let Some((query_match, _)) = captures.next() {
            for capture in query_match.captures() {
                let name = query.capture_names().get(capture.index as usize);
                let open = match name {
                    Some(&"open") => true,
                    Some(&"close") => false,
                    _ => continue,
                };
                let start = capture.node.start_byte();
                let end = capture.node.end_byte();
                // W8 M1: skip tree-sitter MISSING insertions on
                // incomplete code (zero-width, often at a non-bracket
                // byte such as a space or semicolon) and any capture
                // that is not exactly one bracket byte of the right
                // direction -- pairing those fabricated tokens with
                // 'em produced bogus empty ranges.
                if capture.node.is_missing() || end != start + 1 {
                    continue;
                }
                let Some(&byte) = source.get(start) else {
                    continue;
                };
                if open && !matches!(byte, b'(' | b'[' | b'{') {
                    continue;
                }
                if !open && !matches!(byte, b')' | b']' | b'}') {
                    continue;
                }
                tokens.push(BracketToken {
                    range: byte_range_of(start, end),
                    byte,
                    open,
                });
            }
        }
        tokens.sort_by_key(|t| t.range.start);
        tokens
    }

    /// The pack this document was opened with.
    #[must_use]
    #[inline]
    pub fn pack(&self) -> &Pack {
        &self.pack
    }

    /// The interned language id of this document.
    #[must_use]
    #[inline]
    pub const fn language_id(&self) -> LanguageId {
        self.language_id
    }

    /// The revision of the current tree.
    #[must_use]
    #[inline]
    pub const fn revision(&self) -> Revision {
        self.revision
    }

    /// Number of edits recorded by `edited` and not yet reparsed.
    #[must_use]
    #[inline]
    pub fn pending_edit_count(&self) -> usize {
        self.pending_edits.len()
    }

    /// Successful parses performed for this document (open plus
    /// one per successful reparse). Diagnostic counter; `edited`
    /// never changes it, which is how tests prove edited() does no
    /// parse work.
    #[must_use]
    #[inline]
    pub const fn parse_count(&self) -> u64 {
        self.parse_count
    }

    /// Whether the current tree's root contains an ERROR or
    /// MISSING node. After incremental reparses from an error tree
    /// this can stay true for text a fresh parse accepts; see
    /// [`Document::reparse`].
    #[must_use]
    #[inline]
    pub fn has_error(&self) -> bool {
        self.tree
            .as_ref()
            .is_some_and(|t| t.root_node().has_error())
    }

    /// The current source snapshot (the text the tree was parsed
    /// from; recorded edits do not change it until reparse).
    #[must_use]
    #[inline]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Length of the current source snapshot in bytes.
    #[must_use]
    #[inline]
    pub const fn len_bytes(&self) -> u32 {
        self.len_bytes
    }

    /// S-expression of the current tree root (diagnostic; used by
    /// the incremental-equals-full equivalence tests).
    #[must_use]
    pub fn sexp(&self) -> String {
        self.tree
            .as_ref()
            .map_or_else(String::new, |t| t.root_node().to_sexp())
    }

    /// Byte range of the current tree root, if a tree is present.
    #[must_use]
    pub fn root_range(&self) -> Option<ByteRange> {
        self.tree
            .as_ref()
            .map(|t| byte_range_of(t.root_node().start_byte(), t.root_node().end_byte()))
    }

    /// Runs `f` once on the root node of the current tree, read-only,
    /// and returns its result: the one accessor a text-object or
    /// structural-motion consumer needs (parents, siblings, fields),
    /// with no snapshot, no cache and no parse. `None` when no tree
    /// is present. The node borrows the tree; it cannot outlive `self`.
    pub fn visit_tree<R>(&self, f: impl FnOnce(Node<'_>) -> R) -> Option<R> {
        self.tree.as_ref().map(|t| f(t.root_node()))
    }

    /// Pre-order snapshot of every node in the current tree,
    /// including anonymous tokens and ERROR/MISSING flags
    /// (diagnostic; used by the incremental-parse equivalence
    /// oracles). Empty when no tree is present.
    #[must_use]
    pub fn syntax_nodes(&self) -> Vec<SyntaxNode> {
        let Some(tree) = self.tree.as_ref() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut stack = vec![tree.root_node()];
        while let Some(node) = stack.pop() {
            out.push(SyntaxNode {
                kind: node.kind().to_string(),
                range: byte_range_of(node.start_byte(), node.end_byte()),
                is_error: node.is_error(),
                is_missing: node.is_missing(),
            });
            for index in (0..node.child_count()).rev() {
                if let Some(child) = node.child(index) {
                    stack.push(child);
                }
            }
        }
        out
    }
}

fn clamp_changed_range(range: ByteRange, len: u32) -> ByteRange {
    let start = range.start.min(len);
    let end = range.end.min(len).max(start);
    ByteRange { start, end }
}

fn merge_ranges(mut ranges: Vec<ByteRange>) -> Vec<ByteRange> {
    ranges.sort_unstable_by_key(|range| (range.start, range.end));
    let mut merged: Vec<ByteRange> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
            continue;
        }
        merged.push(range);
    }
    merged
}

fn final_u32(value: u64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn remap_point(point: u64, start: u64, old_end: u64, new_end: u64) -> u64 {
    if point <= start {
        point
    } else if point >= old_end {
        point + new_end - old_end
    } else {
        start
    }
}

fn edited_ranges(edits: &[InputEdit]) -> ChangedRanges {
    edits
        .iter()
        .enumerate()
        .map(|(index, edit)| {
            let mut start = edit.start_byte as u64;
            let mut end = edit.new_end_byte as u64;
            for later in &edits[index + 1..] {
                let later_start = later.start_byte as u64;
                let later_old_end = later.old_end_byte as u64;
                let later_new_end = later.new_end_byte as u64;
                start = remap_point(start, later_start, later_old_end, later_new_end);
                end = remap_point(end, later_start, later_old_end, later_new_end);
            }
            ByteRange::from_unordered(final_u32(start), final_u32(end))
        })
        .collect()
}

/// Length of the document after applying `edit` at `len`, or None
/// when the edit does not fit (checked arithmetic throughout).
fn sequential_len(len: usize, edit: &InputEdit) -> Option<usize> {
    if edit.start_byte > edit.old_end_byte || edit.new_end_byte < edit.start_byte {
        return None;
    }
    if edit.old_end_byte > len {
        return None;
    }
    let removed = edit.old_end_byte.checked_sub(edit.start_byte)?;
    let inserted = edit.new_end_byte.checked_sub(edit.start_byte)?;
    len.checked_sub(removed)?.checked_add(inserted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::TokenKind;

    fn tok(start: u32, end: u32, kind: TokenKind) -> EditorToken {
        EditorToken {
            range: ByteRange { start, end },
            kind,
        }
    }

    #[test]
    fn input_edit_points_and_validation() {
        let old = "ab\ncdé";
        // Replace "cd" (bytes 3..5) with "x\ny".
        let range = ByteRange { start: 3, end: 5 };
        let edit = input_edit(old, range, "x\ny").unwrap();
        assert_eq!(edit.start_byte, 3);
        assert_eq!(edit.old_end_byte, 5);
        assert_eq!(edit.new_end_byte, 6);
        assert_eq!(edit.start_position, Point { row: 1, column: 0 });
        assert_eq!(edit.old_end_position, Point { row: 1, column: 2 });
        assert_eq!(edit.new_end_position, Point { row: 2, column: 1 });
        // Insert at a boundary before the multi-byte char.
        let edit = input_edit(old, ByteRange { start: 5, end: 5 }, "!").unwrap();
        assert_eq!(edit.start_position, Point { row: 1, column: 2 });
        // Mid-character and out-of-bounds ranges are E_PARSE.
        let mid = ByteRange { start: 6, end: 6 };
        assert_eq!(input_edit(old, mid, "").unwrap_err().code, ErrorCode::Parse);
        let past = ByteRange { start: 0, end: 99 };
        assert_eq!(
            input_edit(old, past, "").unwrap_err().code,
            ErrorCode::Parse
        );
        // Sequential-fit arithmetic rejects nonsense without panic.
        let bogus = InputEdit {
            start_byte: 90,
            old_end_byte: 95,
            new_end_byte: 90,
            start_position: Point { row: 0, column: 0 },
            old_end_position: Point { row: 0, column: 0 },
            new_end_position: Point { row: 0, column: 0 },
        };
        assert_eq!(sequential_len(10, &bogus), None);
    }

    #[test]
    fn edited_ranges_follow_later_edits_and_merge() {
        let first = input_edit("fn a() {}", ByteRange { start: 3, end: 3 }, "xy").unwrap();
        let before_second = "fn xya() {}";
        let second = input_edit(before_second, ByteRange { start: 0, end: 0 }, "z").unwrap();
        assert_eq!(
            edited_ranges(&[first, second]),
            vec![
                ByteRange { start: 4, end: 6 },
                ByteRange { start: 0, end: 1 },
            ]
        );
        let cut = input_edit(before_second, ByteRange { start: 4, end: 6 }, "").unwrap();
        assert_eq!(
            merge_ranges(edited_ranges(&[first, cut])),
            vec![ByteRange { start: 3, end: 4 }]
        );
        assert_eq!(
            merge_ranges(vec![
                ByteRange { start: 10, end: 12 },
                ByteRange { start: 0, end: 3 },
                ByteRange { start: 3, end: 4 },
                ByteRange { start: 12, end: 14 },
            ]),
            vec![
                ByteRange { start: 0, end: 4 },
                ByteRange { start: 10, end: 14 },
            ]
        );
    }

    #[test]
    fn normalize_tokens_clips_overlaps_and_merges() {
        let raw = vec![
            tok(0, 10, TokenKind::String),
            tok(3, 5, TokenKind::String),
            tok(5, 8, TokenKind::Keyword),
            tok(10, 12, TokenKind::String),
            tok(20, 25, TokenKind::Comment),
        ];
        let out = normalize_tokens(raw, 2, 22);
        // The (10,12) String touches the (2,10) String and merges.
        assert_eq!(
            out,
            vec![
                tok(2, 12, TokenKind::String),
                tok(20, 22, TokenKind::Comment),
            ]
        );
        // Touching same-kind tokens merge.
        let merged = normalize_tokens(
            vec![tok(0, 4, TokenKind::Keyword), tok(4, 9, TokenKind::Keyword)],
            0,
            100,
        );
        assert_eq!(merged, vec![tok(0, 9, TokenKind::Keyword)]);
    }

    #[test]
    fn fold_normalisation_whole_lines_crossing_duplicates() {
        let source = b"fn a() {\n  x\n}\nfn b() {\n  y\n  z\n}\n";
        // Ranges exercising whole-line expansion, duplicates,
        // crossing removal, nesting kept, and single-line drops.
        // Whole-line expansions (source lines end at bytes
        // 8, 12, 14, 23, 27, 31, 33):
        //   (8,13)  -> (0,12)   two lines
        //   (0,13)  -> (0,12)   duplicate of the above
        //   (5,20)  -> (0,23)   outer range, kept, sorts first
        //   (9,27)  -> (9,27)   crosses (0,12), dropped
        //   (14,21) -> (13,23)  nested inside (0,23), kept
        //   (24,27) -> (24,27)  single line, dropped
        let ranges = vec![
            ByteRange { start: 8, end: 13 },
            ByteRange { start: 0, end: 13 },
            ByteRange { start: 0, end: 13 },
            ByteRange { start: 5, end: 20 },
            ByteRange { start: 9, end: 27 },
            ByteRange { start: 14, end: 21 },
            ByteRange { start: 24, end: 27 },
        ];
        let out = normalize_fold_ranges(ranges, source);
        assert_eq!(
            out,
            vec![
                ByteRange { start: 0, end: 23 },
                ByteRange { start: 0, end: 12 },
                ByteRange { start: 13, end: 23 },
            ]
        );
    }

    fn json_doc(text: &str) -> Document {
        let foreign = scode_languages::builtin_packs().unwrap();
        let foreign = foreign.iter().find(|p| p.id == "json").unwrap();
        let spec = crate::pack::PackSpec {
            id: "json-test".to_string(),
            extensions: Vec::new(),
            filenames: Vec::new(),
            line_comment: foreign.line_comment.clone(),
            block_comment: foreign.block_comment.clone(),
            grammar: foreign.grammar.clone(),
            highlights_query: foreign.highlights_query.clone(),
            folds_query: foreign.folds_query.clone(),
            brackets_query: foreign.brackets_query.clone(),
            lsp_recipe: None,
        };
        let (pack, warnings) = crate::pack::Pack::compile(spec).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut registry = Registry::new();
        registry.register(pack).unwrap();
        let json = registry.by_name("json-test").unwrap();
        Document::open(&registry, json, text).unwrap()
    }

    fn rust_doc(text: &str) -> Document {
        let foreign = scode_languages::builtin_packs().unwrap();
        let foreign = foreign.iter().find(|p| p.id == "rust").unwrap();
        let spec = crate::pack::PackSpec {
            id: "rust-test".to_string(),
            extensions: Vec::new(),
            filenames: Vec::new(),
            line_comment: foreign.line_comment.clone(),
            block_comment: foreign.block_comment.clone(),
            grammar: foreign.grammar.clone(),
            highlights_query: foreign.highlights_query.clone(),
            folds_query: foreign.folds_query.clone(),
            brackets_query: foreign.brackets_query.clone(),
            lsp_recipe: None,
        };
        let (pack, warnings) = crate::pack::Pack::compile(spec).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut registry = Registry::new();
        registry.register(pack).unwrap();
        let rust = registry.by_name("rust-test").unwrap();
        Document::open(&registry, rust, text).unwrap()
    }

    #[test]
    fn visit_tree_reads_the_incremental_tree_without_a_snapshot() {
        let mut doc = json_doc("{\"a\": [1, 2]}");
        let seen = doc.visit_tree(|root| {
            let mut names = Vec::new();
            let mut cursor = root.walk();
            loop {
                if cursor.node().is_named() {
                    names.push(cursor.node().kind().to_string());
                }
                if !cursor.goto_first_child() && !cursor.goto_next_sibling() {
                    break;
                }
            }
            (
                root.kind().to_string(),
                root.start_byte(),
                root.end_byte(),
                names,
            )
        });
        assert_eq!(
            seen.map(|(k, a, b, _)| (k, a, b)),
            Some(("document".to_string(), 0, 13))
        );
        assert_eq!(doc.parse_count(), 1, "visit_tree never parses");
        doc.edited(&[
            crate::input_edit(doc.source(), ByteRange { start: 12, end: 12 }, ", 3").unwrap(),
        ]);
        doc.reparse("{\"a\": [1, 2, 3]}").unwrap();
        let root = doc
            .visit_tree(|root| (root.named_child_count(), root.end_byte()))
            .unwrap();
        assert_eq!(root, (1, 16));
        assert_eq!(doc.parse_count(), 2);
        assert_eq!(
            doc.visit_tree(|r| r.descendant_count()),
            Some(doc.syntax_nodes().len()),
            "the visitor and the snapshot see one tree"
        );
        let mut empty = json_doc("");
        empty.tree = None;
        assert_eq!(empty.visit_tree(|_| 1), None);
    }

    #[test]
    fn w12_low2_brackets_cache_retained_bytes_counts_capacity() {
        // W12 LOW-2 / W11 opt #4: retained bytes must measure the
        // vec allocation (capacity), not just its length, so the
        // 1 MiB cache bound bounds the retained allocation exactly.
        let mut tokens: Vec<BracketToken> = Vec::with_capacity(100_000);
        for i in 0..1000u32 {
            tokens.push(BracketToken {
                range: byte_range_of(i as usize, i as usize + 1),
                byte: b'(',
                open: true,
            });
        }
        let cache = CachedBrackets {
            revision: Revision::ZERO,
            tokens,
            window_start: 0,
            window_end: 1000,
        };
        assert_eq!(
            cache.retained_bytes(),
            cache.tokens.capacity() * std::mem::size_of::<BracketToken>(),
            "retained_bytes must count capacity, not len"
        );
        assert!(
            cache.retained_bytes() > 1024 * 1024,
            "70k-token capacity must measure over the 1MiB bound"
        );
    }

    #[test]
    fn w12_low2_bracket_cache_cap_unmatched_parens_not_retained() {
        // W12 LOW-2: a shape forcing whole-document collection
        // (70,000 unmatched `(` in Rust -> over-cap window ->
        // scanner fallback) must not retain an over-cap
        // allocation; the cache stays within the 1 MiB bound.
        let doc = rust_doc(&"(".repeat(70_000));
        assert_eq!(doc.brackets_at(0).unwrap(), None);
        let cache = doc.brackets_cache.borrow();
        let retained = cache.as_ref().map_or(0, CachedBrackets::retained_bytes);
        assert!(
            retained <= 1024 * 1024,
            "brackets cache retained {retained} bytes exceeds 1MiB bound after 70k unmatched '('"
        );
        // The retained allocation itself (vec capacity) must also
        // stay within the bound: 70,000 tokens measure 840_000 B by
        // length but >1 MiB by capacity, so a len-only bound retains
        // an over-cap allocation here.
        let retained_alloc = cache.as_ref().map_or(0, |c| {
            c.tokens.capacity() * std::mem::size_of::<BracketToken>()
        });
        assert!(
            retained_alloc <= 1024 * 1024,
            "brackets cache retained allocation {retained_alloc} bytes exceeds 1MiB bound after 70k unmatched '('"
        );
    }

    #[test]
    fn w10_brackets_cache_retained_bytes_bounded() {
        // W10 opt #2: the per-revision bracket cache must be
        // byte-bounded like the token cache, not grow with every
        // bracket in a pathological document.
        let source = "()".repeat(60_000);
        let doc = json_doc(&source);
        let pair = doc.brackets_at(0).unwrap().unwrap();
        assert_eq!(pair.0.start, 0);
        assert_eq!(pair.1.start, 1);
        let cache = doc.brackets_cache.borrow();
        let retained = cache.as_ref().map_or(0, CachedBrackets::retained_bytes);
        assert!(
            retained <= 1024 * 1024,
            "brackets cache retained {retained} bytes exceeds 1MiB bound"
        );
    }

    #[test]
    fn overlapping_node_count_caps_on_deep_tree() {
        // The preflight count must stop at the cap on a deep
        // tree and stay exact/small on a shallow one.
        let deep = json_doc(&format!("{}1", "[".repeat(20_000)));
        let root = deep.tree.as_ref().unwrap().root_node();
        assert!(!segment_query_bounded(root, 0, 4096));
        let shallow = json_doc("{\"a\":[1,2]}");
        let root = shallow.tree.as_ref().unwrap().root_node();
        assert!(segment_query_bounded(root, 0, shallow.len_bytes() as usize));
        assert!((overlapping_node_count_capped(root, 0, shallow.len_bytes() as usize, 8192) > 0));
    }
    /// Pre-fix (W13 F1) ancestry oracle: smallest named node at
    /// the offset, then a parent() walk to the root. Test-only;
    /// parent() re-descends from the root per call, so this is
    /// only run on small fixtures.
    fn inside_string_or_comment_parent_walk(root: Node<'_>, pos: usize) -> bool {
        let Some(mut node) = root.named_descendant_for_byte_range(pos, pos + 1) else {
            return false;
        };
        loop {
            if STRING_OR_COMMENT_KINDS.contains(&node.kind()) {
                return true;
            }
            match node.parent() {
                Some(parent) => node = parent,
                None => return false,
            }
        }
    }

    #[test]
    fn inside_string_or_comment_matches_parent_walk() {
        // W13 F1 equivalence guard: the descend-from-root ancestry
        // check must agree with the old parent-walk at every byte
        // offset of string/comment-heavy and error-tree fixtures.
        let rust_fixtures = [
            "fn main() { let s = \"(x)\"; let c = '('; let r = r#\"[y]\"#; // (z)\n /* [w] */ let y = (1); }\n",
            "fn f() { let s = \"a\\\"(b\"; /* multi\n[line] */ let x = [1, 2]; }\n",
            "f fn n f() { let s =xotacket)\";}//\u{00e9} )//c\ncomment (\n let[ = (1 + (2 * 3));let  }\n",
            "fn outer() { fn inner() { \"(((\\\"\" } } // )))\n",
        ];
        for source in rust_fixtures {
            let doc = rust_doc(source);
            let root = doc.tree.as_ref().unwrap().root_node();
            for pos in 0..=source.len() {
                assert_eq!(
                    inside_string_or_comment(root, pos),
                    inside_string_or_comment_parent_walk(root, pos),
                    "ancestry mismatch at byte {pos} of {source:?}"
                );
            }
        }
        let json_fixtures = [
            "{\"a\": [\"(x)\", {\"b\": \"/*[\"}], \"c\": 1}",
            "[[\"(\"], \")\", []]",
            "{\"k\": \"v\\\"(\"}",
        ];
        for source in json_fixtures {
            let doc = json_doc(source);
            let root = doc.tree.as_ref().unwrap().root_node();
            for pos in 0..=source.len() {
                assert_eq!(
                    inside_string_or_comment(root, pos),
                    inside_string_or_comment_parent_walk(root, pos),
                    "ancestry mismatch at byte {pos} of {source:?}"
                );
            }
        }
    }

    #[test]
    fn scanner_skips_strings_and_comments() {
        let source = b"(a) \"(b\" // (c\n /* (d */ [e]";
        let tokens = scan_bracket_tokens(source);
        let bytes: Vec<(u8, bool)> = tokens.iter().map(|t| (t.byte, t.open)).collect();
        assert_eq!(
            bytes,
            vec![(b'(', true), (b')', false), (b'[', true), (b']', false)]
        );
        let pair = match_bracket_pair(&tokens, 0).unwrap();
        assert_eq!(
            pair,
            (
                ByteRange { start: 0, end: 1 },
                ByteRange { start: 2, end: 3 }
            )
        );
        let pair = match_bracket_pair(&tokens, 3).unwrap();
        assert_eq!(pair.0.start, pair.1.start.saturating_sub(2));
    }
}
