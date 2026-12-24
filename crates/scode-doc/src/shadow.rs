//! `ShadowDoc`: the rope mirror of the Editor buffer, implementing
//! the `specs/tla/DocSync.tla` actions (`Observe`, `Drain`,
//! `Resync`, `Send`) on top of the multi-tier diff engine.
//!
//! Invariants mirrored from the spec and checked by
//! [`ShadowDoc::assert_invariants`]:
//! - `server_rev <= rev` (`ServerNotAhead`)
//! - `saved_rev <= rev`
//! - `!pending => mirror_len_utf16 == editor_len_utf16`
//!   (`GapImpliesPending`, contrapositive)
//! - `content_hash == hash_rope(&rope)`, `is_ascii` and
//!   `exotic_breaks` accurate, line-start table exact
//!
//! `mark_sent` only succeeds in a synced state, which is the Rust
//! enforcement of `SendWasSynced` (`sendOk => mirrorLen == editorLen`);
//! the last successful send is tracked in `last_send_was_synced` and
//! cleared by every edit/`observe_pending`.
//!
//! Line starts and the content hash are lazy (`OnceLock`): edits on
//! documents with no exotic breaks neither rebuild the line table
//! nor rehash the rope (ropey's native line index is used instead),
//! and snapshots copy those caches in O(1). Exotic-break counts are
//! maintained incrementally over the changed bytes only.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use smallvec::SmallVec;

use ropey::Rope;
use scode_proto::{
    ByteChange, ByteEdit, ByteRange, ChangeOrigin, DocDelta, DocId, DocumentConfig, DocumentSink,
    DocumentSource, EditBatch, EditList, EolKind, LineCol, LineColByte, Revision, ScodeError,
    ScodeResult, Subscription, TextEdit, TextSnapshot, TextSnapshotBackend, Utf16Range,
};

use crate::coords;
use crate::diff::{self, DiffScratch};
use crate::hash;

type SubscriberCallback = Arc<dyn Fn(&EditBatch) + Send + Sync>;

struct SubscriberRegistry {
    next_id: AtomicU64,
    callbacks: Mutex<Vec<(u64, SubscriberCallback)>>,
}

impl SubscriberRegistry {
    fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            callbacks: Mutex::new(Vec::new()),
        }
    }

    fn lock_callbacks(&self) -> std::sync::MutexGuard<'_, Vec<(u64, SubscriberCallback)>> {
        self.callbacks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SnapshotSegment {
    Original { start: u32, end: u32 },
    Inserted { change: usize, start: u32, end: u32 },
}

fn segment_len(segment: &SnapshotSegment) -> u32 {
    match *segment {
        SnapshotSegment::Original { start, end } | SnapshotSegment::Inserted { start, end, .. } => {
            end.saturating_sub(start)
        }
    }
}

fn split_segment(segment: SnapshotSegment, at_offset: u32) -> (SnapshotSegment, SnapshotSegment) {
    match segment {
        SnapshotSegment::Original { start, end } => (
            SnapshotSegment::Original {
                start,
                end: start + at_offset,
            },
            SnapshotSegment::Original {
                start: start + at_offset,
                end,
            },
        ),
        SnapshotSegment::Inserted { change, start, end } => (
            SnapshotSegment::Inserted {
                change,
                start,
                end: start + at_offset,
            },
            SnapshotSegment::Inserted {
                change,
                start: start + at_offset,
                end,
            },
        ),
    }
}

/// Index of the first segment at or after byte `at`, splitting
/// the segment that straddles it. Scanning starts at `from_index`,
/// which must begin exactly at byte `from_pos`.
fn split_segments_from(
    segments: &mut Vec<SnapshotSegment>,
    at: u32,
    from_index: usize,
    from_pos: u32,
) -> usize {
    let mut pos = from_pos;
    for index in from_index..segments.len() {
        let len = segment_len(&segments[index]);
        if at == pos {
            return index;
        }
        if at > pos && at < pos.saturating_add(len) {
            let (left, right) = split_segment(segments[index], at - pos);
            segments[index] = left;
            segments.insert(index + 1, right);
            return index + 1;
        }
        pos = pos.saturating_add(len);
    }
    segments.len()
}

fn split_segments_at(segments: &mut Vec<SnapshotSegment>, at: u32) -> usize {
    split_segments_from(segments, at, 0, 0)
}

/// Whether every change starts at or after the end of the text
/// the previous change inserted, so no settled segment is ever
/// revisited.
fn changes_are_ascending(changes: &[ByteChange]) -> bool {
    changes.windows(2).all(|pair| {
        pair[1].start_byte
            >= pair[0]
                .start_byte
                .saturating_add(hash::u32_saturating(pair[0].inserted.len()))
    })
}

/// Applies `changes` in order to `work`, tracking `segments` (in
/// `work` coordinates) for the net-edit derivation. With
/// `ascending`, segment scans resume where the previous change
/// settled instead of restarting from the first segment.
fn apply_changes_to_work(
    work: &mut Rope,
    segments: &mut Vec<SnapshotSegment>,
    changes: &[ByteChange],
    mut exotic_breaks: usize,
    ascending: bool,
) -> ScodeResult<(usize, usize)> {
    let mut sample_byte = 0usize;
    let mut settled = (0usize, 0u32);
    for (index, change) in changes.iter().enumerate() {
        if index == 0 {
            sample_byte = change.start_byte as usize;
        }
        let start_char = coords::validate_byte(work, change.start_byte as usize)?;
        let end_char = coords::validate_byte(work, change.end_byte_exclusive as usize)?;
        if exotic_breaks > 0 {
            let removed = count_exotic_breaks_in_range(
                work,
                change.start_byte as usize,
                change.end_byte_exclusive as usize,
            );
            exotic_breaks = exotic_breaks.saturating_sub(removed);
        }
        exotic_breaks =
            exotic_breaks.saturating_add(count_exotic_breaks_bytes(change.inserted.as_bytes()));
        if end_char > start_char {
            work.try_remove(start_char..end_char).map_err(|e| {
                ScodeError::invalid_range(format!("removing edited range failed: {e}"))
            })?;
        }
        if !change.inserted.is_empty() {
            work.try_insert(start_char, &change.inserted).map_err(|e| {
                ScodeError::invalid_range(format!("inserting edited text failed: {e}"))
            })?;
        }
        let (start_index, at_start) = if ascending {
            let i = split_segments_from(segments, change.start_byte, settled.0, settled.1);
            (i, change.start_byte)
        } else {
            (
                split_segments_at(segments, change.start_byte),
                change.start_byte,
            )
        };
        let end_index =
            split_segments_from(segments, change.end_byte_exclusive, start_index, at_start);
        segments.drain(start_index..end_index);
        if !change.inserted.is_empty() {
            segments.insert(
                start_index,
                SnapshotSegment::Inserted {
                    change: index,
                    start: 0,
                    end: hash::u32_saturating(change.inserted.len()),
                },
            );
            settled = (
                start_index + 1,
                change
                    .start_byte
                    .saturating_add(hash::u32_saturating(change.inserted.len())),
            );
        } else {
            settled = (start_index, change.start_byte);
        }
    }
    Ok((exotic_breaks, sample_byte))
}

fn net_byte_edits(
    segments: &[SnapshotSegment],
    changes: &[ByteChange],
    original_len: u32,
) -> Vec<ByteEdit> {
    let mut edits = Vec::new();
    let mut cursor = 0u32;
    let mut pending = String::new();
    let mut has_pending = false;
    for segment in segments {
        match *segment {
            SnapshotSegment::Inserted { change, start, end } => {
                has_pending = true;
                pending.push_str(&changes[change].inserted[start as usize..end as usize]);
            }
            SnapshotSegment::Original { start, end } => {
                if start > cursor || has_pending {
                    let gap_end = start.max(cursor);
                    if gap_end > cursor || has_pending {
                        edits.push(ByteEdit {
                            start_byte: cursor,
                            end_byte: gap_end,
                            new_text: Arc::from(std::mem::take(&mut pending)),
                        });
                    }
                    has_pending = false;
                }
                cursor = end;
            }
        }
    }
    if cursor < original_len || has_pending {
        edits.push(ByteEdit {
            start_byte: cursor,
            end_byte: original_len,
            new_text: Arc::from(std::mem::take(&mut pending)),
        });
    }
    edits
}

fn sequential_changes(byte_edits: &[ByteEdit]) -> SmallVec<[ByteChange; 4]> {
    let mut out: SmallVec<[ByteChange; 4]> = SmallVec::new();
    let mut shift: i64 = 0;
    for edit in byte_edits {
        let start = i64::from(edit.start_byte) + shift;
        let end = i64::from(edit.end_byte) + shift;
        let clamp = |value: i64| u32::try_from(value).unwrap_or(u32::MAX);
        out.push(ByteChange {
            start_byte: clamp(start),
            end_byte_exclusive: clamp(end),
            inserted: Box::from(&*edit.new_text),
        });
        shift += i64::try_from(edit.new_text.len()).unwrap_or(i64::MAX)
            - i64::from(edit.old_len_bytes());
    }
    out
}

struct RopeSnapshotData {
    snapshot: DocSnapshot,
    text_cache: OnceLock<Arc<str>>,
}

impl TextSnapshotBackend for RopeSnapshotData {
    fn document_id(&self) -> u64 {
        u64::from(self.snapshot.doc_id.as_u32())
    }

    fn revision(&self) -> Revision {
        self.snapshot.rev
    }

    fn len_utf8(&self) -> usize {
        self.snapshot.len_bytes
    }

    fn len_utf16(&self) -> u32 {
        self.snapshot.len_utf16
    }

    fn byte_to_utf16(&self, offset: u32) -> ScodeResult<u32> {
        self.snapshot.byte_to_utf16(offset)
    }

    fn utf16_to_byte(&self, offset: u32) -> ScodeResult<u32> {
        self.snapshot.utf16_to_byte(offset)
    }

    fn line_col_byte(&self, offset: u32) -> ScodeResult<LineColByte> {
        self.snapshot.byte_to_line_col_byte(offset)
    }

    fn text(&self) -> &str {
        self.text_cache
            .get_or_init(|| Arc::from(rope_text(&self.snapshot.rope)))
    }
}

/// Per-document counters for the mirror's hot paths.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DocMetrics {
    /// `observe` / `observe_pending` calls.
    pub observe_calls: u64,
    /// Programmatic-edit echoes recognised without a second delta.
    pub echo_hits: u64,
    /// Full resyncs from the Editor whole value.
    pub resync_count: u64,
    /// Deltas produced by the prefix/suffix fast path.
    pub fast_path_diffs: u64,
    /// Deltas produced by the `imara-diff` line tier.
    pub imara_diffs: u64,
    /// Deltas produced by the large-file block tier.
    pub block_diffs: u64,
    /// `apply_local` calls.
    pub apply_local_calls: u64,
    /// Successful `mark_sent` advances.
    pub send_count: u64,
}

/// A queued programmatic edit whose Editor `onChange` echo has not
/// yet been reconciled. The expected post-edit lengths plus a fast
/// O(1) three-point sample fingerprint (first 32 B, 32 B at the edit
/// site, last 32 B) identify the echo without hashing the whole
/// document; exact content equality is still verified before an
/// echo hit is counted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingLocalEcho {
    /// Expected document length in bytes after the edit.
    pub expected_len_bytes: usize,
    /// Expected document length in UTF-16 code units after the edit.
    pub expected_len_utf16: u32,
    /// Fast three-point fingerprint of the post-edit text.
    pub expected_fingerprint: u64,
    /// Byte offset of the edit site sampled by the fingerprint.
    pub sample_byte: usize,
    /// Revision produced by the `apply_local` call.
    pub rev: Revision,
}

/// Cheap immutable snapshot of a [`ShadowDoc`]: an O(1) cloned rope
/// (ropey shares structure) plus the line-start table and scalar
/// lengths, with the same coordinate conversions as the document.
#[derive(Clone, Debug)]
pub struct DocSnapshot {
    /// Document this snapshot belongs to.
    pub doc_id: DocId,
    /// Revision at snapshot time.
    pub rev: Revision,
    /// The mirrored text (shared structure with the document).
    pub rope: Rope,
    /// Length in UTF-8 bytes.
    pub len_bytes: usize,
    /// Length in chars.
    pub len_chars: usize,
    /// Length in UTF-16 code units.
    pub len_utf16: u32,
    /// Number of lines (`\n` / `\r\n` / `\r` semantics; at least 1).
    pub len_lines: usize,
    /// Whether the text is all ASCII.
    pub is_ascii: bool,
    /// Number of exotic Unicode line-break chars in the text.
    pub exotic_breaks: usize,
    content_hash_cache: OnceLock<u64>,
    pub(crate) line_starts: OnceLock<Arc<[u32]>>,
}

macro_rules! coord_methods {
    () => {
        /// Converts a byte offset to a UTF-16 offset (O(1) if ASCII).
        pub fn byte_to_utf16(&self, byte_offset: u32) -> ScodeResult<u32> {
            coords::byte_to_utf16_with(&self.rope, self.is_ascii, byte_offset)
        }

        /// Converts a UTF-16 offset to a byte offset (O(1) if ASCII).
        pub fn utf16_to_byte(&self, utf16_offset: u32) -> ScodeResult<u32> {
            coords::utf16_to_byte_with(&self.rope, self.is_ascii, utf16_offset)
        }

        /// Converts a byte offset to `(line, column_utf16)`.
        pub fn byte_to_line_col(&self, byte_offset: u32) -> ScodeResult<LineCol> {
            if self.exotic_breaks == 0 && self.line_starts.get().is_none() {
                rope_byte_to_line_col(&self.rope, self.is_ascii, byte_offset)
            } else {
                coords::byte_to_line_col_with(
                    &self.rope,
                    self.is_ascii,
                    self.line_starts(),
                    byte_offset,
                )
            }
        }

        /// Converts `(line, column_utf16)` to a byte offset.
        pub fn line_col_to_byte(&self, pos: LineCol) -> ScodeResult<u32> {
            if self.exotic_breaks == 0 && self.line_starts.get().is_none() {
                rope_line_col_to_byte(&self.rope, self.is_ascii, pos)
            } else {
                coords::line_col_to_byte_with(&self.rope, self.is_ascii, self.line_starts(), pos)
            }
        }

        /// Converts a UTF-16 offset to `(line, column_utf16)`.
        pub fn utf16_to_line_col(&self, utf16_offset: u32) -> ScodeResult<LineCol> {
            if self.exotic_breaks == 0 && self.line_starts.get().is_none() {
                let byte = coords::utf16_to_byte_with(&self.rope, self.is_ascii, utf16_offset)?;
                rope_byte_to_line_col(&self.rope, self.is_ascii, byte)
            } else {
                coords::utf16_to_line_col_with(
                    &self.rope,
                    self.is_ascii,
                    self.line_starts(),
                    utf16_offset,
                )
            }
        }

        /// Converts `(line, column_utf16)` to a UTF-16 offset.
        pub fn line_col_to_utf16(&self, pos: LineCol) -> ScodeResult<u32> {
            if self.exotic_breaks == 0 && self.line_starts.get().is_none() {
                let byte = rope_line_col_to_byte(&self.rope, self.is_ascii, pos)?;
                coords::byte_to_utf16_with(&self.rope, self.is_ascii, byte)
            } else {
                coords::line_col_to_utf16_with(&self.rope, self.is_ascii, self.line_starts(), pos)
            }
        }

        /// Converts a byte offset to `(line, column_byte)`.
        pub fn byte_to_line_col_byte(&self, byte_offset: u32) -> ScodeResult<LineColByte> {
            if self.exotic_breaks == 0 && self.line_starts.get().is_none() {
                rope_byte_to_line_col_byte(&self.rope, byte_offset)
            } else {
                coords::byte_to_line_col_byte_with(&self.rope, self.line_starts(), byte_offset)
            }
        }

        /// Converts `(line, column_byte)` to a byte offset.
        pub fn line_col_byte_to_byte(&self, pos: LineColByte) -> ScodeResult<u32> {
            if self.exotic_breaks == 0 && self.line_starts.get().is_none() {
                rope_line_col_byte_to_byte(&self.rope, pos)
            } else {
                coords::line_col_byte_to_byte_with(&self.rope, self.line_starts(), pos)
            }
        }

        /// Detects the dominant line ending.
        #[must_use]
        pub fn detect_eol(&self) -> EolKind {
            coords::detect_eol_rope(&self.rope)
        }

        /// Batch byte -> `(line, column_utf16)`; sorted inputs take
        /// one forward pass, unsorted fall back to per-item lookup.
        /// `out` is cleared first; on error it holds the results
        /// before the failing item.
        pub fn batch_byte_to_line_col(
            &self,
            sorted_byte_offsets: &[u32],
            out: &mut Vec<LineCol>,
        ) -> ScodeResult<()> {
            coords::batch_byte_to_line_col_with(
                &self.rope,
                self.is_ascii,
                self.line_starts(),
                sorted_byte_offsets,
                out,
            )
        }

        /// Batch `(line, column_utf16)` -> byte. See
        /// `batch_byte_to_line_col` for semantics.
        pub fn batch_line_col_to_byte(
            &self,
            sorted_positions: &[LineCol],
            out: &mut Vec<u32>,
        ) -> ScodeResult<()> {
            coords::batch_line_col_to_byte_with(
                &self.rope,
                self.is_ascii,
                self.line_starts(),
                sorted_positions,
                out,
            )
        }

        /// Batch byte -> UTF-16. See `batch_byte_to_line_col`.
        pub fn batch_byte_to_utf16(
            &self,
            sorted_byte_offsets: &[u32],
            out: &mut Vec<u32>,
        ) -> ScodeResult<()> {
            coords::batch_byte_to_utf16_with(
                &self.rope,
                self.is_ascii,
                self.line_starts(),
                sorted_byte_offsets,
                out,
            )
        }

        /// Batch UTF-16 -> byte. See `batch_byte_to_line_col`.
        pub fn batch_utf16_to_byte(
            &self,
            sorted_utf16_offsets: &[u32],
            out: &mut Vec<u32>,
        ) -> ScodeResult<()> {
            coords::batch_utf16_to_byte_with(
                &self.rope,
                self.is_ascii,
                self.line_starts(),
                sorted_utf16_offsets,
                out,
            )
        }
    };
}

fn slice_line_text(rope: &Rope, line_starts: &[u32], line: u32) -> ScodeResult<String> {
    let start = line_starts.get(line as usize).map_or_else(
        || {
            Err(ScodeError::out_of_bounds(format!(
                "line {line} exceeds document line count {}",
                line_starts.len()
            )))
        },
        |&s| Ok(s as usize),
    )?;
    let end = line_starts
        .get(line as usize + 1)
        .map_or(rope.len_bytes(), |&s| s as usize);
    let segment = rope.byte_slice(start..end).to_string();
    // Strip the line break that terminates this segment, if any
    // (the final line has none).
    let content = segment
        .strip_suffix("\r\n")
        .or_else(|| segment.strip_suffix('\n'))
        .or_else(|| segment.strip_suffix('\r'))
        .unwrap_or(&segment);
    Ok(content.to_owned())
}

fn rope_text(rope: &Rope) -> String {
    let mut out = String::with_capacity(rope.len_bytes());
    for chunk in rope.chunks() {
        out.push_str(chunk);
    }
    out
}

fn slice_byte_range(rope: &Rope, start: u32, end: u32) -> ScodeResult<String> {
    if start > end {
        return Err(ScodeError::invalid_range(format!(
            "slice start {start} > end {end}"
        )));
    }
    coords::validate_byte(rope, start as usize)?;
    coords::validate_byte(rope, end as usize)?;
    let mut out = String::with_capacity(end as usize - start as usize);
    for chunk in rope.byte_slice(start as usize..end as usize).chunks() {
        out.push_str(chunk);
    }
    Ok(out)
}

fn is_continuation_byte(b: u8) -> bool {
    (b & 0xC0) == 0x80
}

/// Counts exotic Unicode line breaks in a byte slice. Exotic chars
/// are U+000B/U+000C (single bytes), U+0085 (C2 85) and
/// U+2028/U+2029 (E2 80 A8/A9); none of those byte patterns can occur
/// inside a different char, so a memchr scan over candidate bytes is
/// exact (and a multi-byte char never straddles a rope chunk).
fn count_exotic_breaks_bytes(bytes: &[u8]) -> usize {
    if bytes.is_ascii() {
        return memchr::memchr2_iter(0x0B, 0x0C, bytes).count();
    }
    let mut count = memchr::memchr3_iter(0x0B, 0x0C, 0xC2, bytes)
        .filter(|&i| bytes[i] != 0xC2 || bytes.get(i + 1) == Some(&0x85))
        .count();
    count += memchr::memchr_iter(0xE2, bytes)
        .filter(|&i| {
            bytes.get(i + 1) == Some(&0x80) && matches!(bytes.get(i + 2), Some(&0xA8) | Some(&0xA9))
        })
        .count();
    count
}

fn count_exotic_breaks_in_rope(rope: &Rope) -> usize {
    rope.chunks()
        .map(|chunk| count_exotic_breaks_bytes(chunk.as_bytes()))
        .sum()
}

fn count_exotic_breaks_in_range(rope: &Rope, start: usize, end: usize) -> usize {
    if start >= end {
        return 0;
    }
    rope.byte_slice(start..end)
        .chunks()
        .map(|chunk| count_exotic_breaks_bytes(chunk.as_bytes()))
        .sum()
}

fn sample_ranges(len: usize, site: usize) -> [(usize, usize); 3] {
    let mid_start = site.min(len);
    [
        (0, len.min(32)),
        (mid_start, mid_start.saturating_add(32).min(len)),
        (len.saturating_sub(32), len),
    ]
}

fn floor_boundary_rope(rope: &Rope, pos: usize) -> usize {
    let mut p = pos.min(rope.len_bytes());
    while p > 0 && rope.get_byte(p).is_some_and(is_continuation_byte) {
        p -= 1;
    }
    p
}

fn ceil_boundary_rope(rope: &Rope, pos: usize) -> usize {
    let len = rope.len_bytes();
    let mut p = pos.min(len);
    while p < len && rope.get_byte(p).is_some_and(is_continuation_byte) {
        p += 1;
    }
    p
}

fn floor_boundary_bytes(bytes: &[u8], pos: usize) -> usize {
    let mut p = pos.min(bytes.len());
    while p > 0 && bytes.get(p).is_some_and(|&b| is_continuation_byte(b)) {
        p -= 1;
    }
    p
}

fn ceil_boundary_bytes(bytes: &[u8], pos: usize) -> usize {
    let mut p = pos.min(bytes.len());
    while p < bytes.len() && bytes.get(p).is_some_and(|&b| is_continuation_byte(b)) {
        p += 1;
    }
    p
}

fn fingerprint_rope(rope: &Rope, site: usize) -> u64 {
    let len = rope.len_bytes();
    let mut hasher = hash::FastHasher64::new();
    hasher.write_u64(len as u64);
    for (raw_start, raw_end) in sample_ranges(len, site) {
        // Align to char boundaries so byte_slice never panics on a
        // sample end inside a multi-byte char (identical alignment
        // on the string side for identical bytes).
        let start = floor_boundary_rope(rope, raw_start);
        let end = ceil_boundary_rope(rope, raw_end).max(start);
        hasher.write_u64((end - start) as u64);
        if start < end {
            for chunk in rope.byte_slice(start..end).chunks() {
                hasher.write(chunk.as_bytes());
            }
        }
    }
    hasher.finish()
}

fn fingerprint_str(value: &str, site: usize) -> u64 {
    let bytes = value.as_bytes();
    let mut hasher = hash::FastHasher64::new();
    hasher.write_u64(bytes.len() as u64);
    for (raw_start, raw_end) in sample_ranges(bytes.len(), site) {
        let start = floor_boundary_bytes(bytes, raw_start);
        let end = ceil_boundary_bytes(bytes, raw_end).max(start);
        hasher.write_u64((end - start) as u64);
        hasher.write(&bytes[start..end]);
    }
    hasher.finish()
}

/// Common prefix length of rope and string, aligned back to a char
/// boundary in both (chunk-wise memcmp forward).
fn common_prefix_len(rope: &Rope, new: &str) -> usize {
    let new_bytes = new.as_bytes();
    let mut prefix = 0usize;
    for chunk in rope.chunks() {
        if prefix >= new_bytes.len() {
            break;
        }
        let chunk_bytes = chunk.as_bytes();
        let avail = &new_bytes[prefix..];
        if avail.len() >= chunk_bytes.len() && &avail[..chunk_bytes.len()] == chunk_bytes {
            prefix += chunk_bytes.len();
            continue;
        }
        let n = chunk_bytes.len().min(avail.len());
        prefix += chunk_bytes[..n]
            .iter()
            .zip(&avail[..n])
            .take_while(|(a, b)| a == b)
            .count();
        break;
    }
    while prefix > 0
        && ((prefix < new_bytes.len() && is_continuation_byte(new_bytes[prefix]))
            || rope.get_byte(prefix).is_some_and(is_continuation_byte))
    {
        prefix -= 1;
    }
    prefix
}

/// Mid-size threshold for the single-edit fast path (mirrors the
/// diff engine's Tier 1 bound).
const TIER1_MAX_BYTES: usize = 4096;

/// Old-document start of the common suffix given the common prefix,
/// found with ONE forward shifted scan (old[i] vs new[i+delta]):
/// the suffix starts just after the last shifted mismatch, which
/// avoids a backward chunk_at_byte walk. Returns usize::MAX as a
/// sentinel once a mismatch proves the middle exceeds the Tier 1
/// bound on both sides, so the caller falls back to the diff engine.
fn suffix_start_after_prefix(rope: &Rope, new: &str, prefix: usize) -> usize {
    let old_len = rope.len_bytes();
    let new_len = new.len();
    let delta = new_len as isize - old_len as isize;
    let scan_start_signed = (prefix as isize).max(prefix as isize - delta);
    if scan_start_signed >= old_len as isize {
        return old_len;
    }
    let scan_start = scan_start_signed as usize;
    let new_bytes = new.as_bytes();
    let mut last_mismatch: Option<usize> = None;
    let mut old_offset = 0usize;
    for chunk in rope.chunks() {
        let chunk_bytes = chunk.as_bytes();
        let chunk_start = old_offset;
        let chunk_end = old_offset + chunk_bytes.len();
        old_offset = chunk_end;
        if chunk_end <= scan_start {
            continue;
        }
        let seg_start = chunk_start.max(scan_start);
        let seg_old = &chunk_bytes[(seg_start - chunk_start)..(chunk_end - chunk_start)];
        let new_start = (seg_start as isize + delta) as usize;
        let seg_new = &new_bytes[new_start..new_start + seg_old.len()];
        if seg_old == seg_new {
            continue;
        }
        let mut mismatch = seg_start;
        for (j, (&a, &b)) in seg_old.iter().zip(seg_new.iter()).enumerate() {
            if a != b {
                mismatch = seg_start + j;
            }
        }
        last_mismatch = Some(mismatch);
        if mismatch >= prefix.saturating_add(TIER1_MAX_BYTES) {
            return usize::MAX;
        }
    }
    let mut suffix_start = last_mismatch.map_or(scan_start, |m| m + 1);
    while suffix_start < old_len {
        let new_idx = (suffix_start as isize + delta) as usize;
        let bad_old = rope
            .get_byte(suffix_start)
            .is_some_and(is_continuation_byte);
        let bad_new = new_bytes
            .get(new_idx)
            .is_some_and(|&b| is_continuation_byte(b));
        if !bad_old && !bad_new {
            break;
        }
        suffix_start += 1;
    }
    suffix_start
}

fn rope_line_count_checked(rope: &Rope, line: u32) -> ScodeResult<usize> {
    let count = rope.len_lines();
    if line as usize >= count {
        return Err(ScodeError::out_of_bounds(format!(
            "line {line} exceeds document line count {count}"
        )));
    }
    Ok(count)
}

fn rope_line_bound(rope: &Rope, line: usize, line_count: usize) -> usize {
    if line + 1 < line_count {
        rope.line_to_byte(line + 1)
    } else {
        rope.len_bytes()
    }
}

/// Native ropey `byte_to_line_col` (only used when there are no
/// exotic breaks, where ropey lines are exactly ours, including the
/// mid-CRLF position staying on the terminated line).
fn rope_byte_to_line_col(rope: &Rope, is_ascii: bool, byte_offset: u32) -> ScodeResult<LineCol> {
    let byte = byte_offset as usize;
    coords::validate_byte(rope, byte)?;
    let line = rope.byte_to_line(byte);
    let start = rope.line_to_byte(line);
    let col_at_byte = coords::byte_to_utf16_usize(rope, is_ascii, byte)?;
    let col_at_start = coords::byte_to_utf16_usize(rope, is_ascii, start)?;
    Ok(LineCol {
        line: coords::u32_from_usize(line, "line")?,
        column_utf16: coords::u32_from_usize(col_at_byte - col_at_start, "column")?,
    })
}

fn rope_line_col_to_byte(rope: &Rope, is_ascii: bool, pos: LineCol) -> ScodeResult<u32> {
    let line_count = rope_line_count_checked(rope, pos.line)?;
    let line = pos.line as usize;
    let start_byte = rope.line_to_byte(line);
    let bound = rope_line_bound(rope, line, line_count);
    let start_utf16 = coords::byte_to_utf16_usize(rope, is_ascii, start_byte)?;
    let bound_utf16 = coords::byte_to_utf16_usize(rope, is_ascii, bound)?;
    let target = start_utf16
        .checked_add(pos.column_utf16 as usize)
        .ok_or_else(|| ScodeError::invalid_range("line column overflow".to_string()))?;
    if target > bound_utf16 {
        return Err(ScodeError::out_of_bounds(format!(
            "column {} exceeds length of line {}",
            pos.column_utf16, pos.line
        )));
    }
    let byte = coords::utf16_to_byte_usize(rope, is_ascii, target)?;
    if byte > bound {
        return Err(ScodeError::out_of_bounds(format!(
            "column {} exceeds length of line {}",
            pos.column_utf16, pos.line
        )));
    }
    coords::u32_from_usize(byte, "byte offset")
}

fn rope_byte_to_line_col_byte(rope: &Rope, byte_offset: u32) -> ScodeResult<LineColByte> {
    let byte = byte_offset as usize;
    coords::validate_byte(rope, byte)?;
    let line = rope.byte_to_line(byte);
    let start = rope.line_to_byte(line);
    Ok(LineColByte {
        line: coords::u32_from_usize(line, "line")?,
        column_byte: coords::u32_from_usize(byte - start, "column")?,
    })
}

fn rope_line_col_byte_to_byte(rope: &Rope, pos: LineColByte) -> ScodeResult<u32> {
    let line_count = rope_line_count_checked(rope, pos.line)?;
    let line = pos.line as usize;
    let start_byte = rope.line_to_byte(line);
    let bound = rope_line_bound(rope, line, line_count);
    let byte = start_byte
        .checked_add(pos.column_byte as usize)
        .ok_or_else(|| ScodeError::invalid_range("line column overflow".to_string()))?;
    if byte > bound {
        return Err(ScodeError::out_of_bounds(format!(
            "byte column {} exceeds length of line {}",
            pos.column_byte, pos.line
        )));
    }
    coords::validate_byte(rope, byte)?;
    coords::u32_from_usize(byte, "byte offset")
}

fn slice_line_text_rope(rope: &Rope, line: u32) -> ScodeResult<String> {
    let line_count = rope_line_count_checked(rope, line)?;
    let line_usize = line as usize;
    let start = rope.line_to_byte(line_usize);
    let end = rope_line_bound(rope, line_usize, line_count);
    let segment = rope.byte_slice(start..end).to_string();
    let content = segment
        .strip_suffix("\r\n")
        .or_else(|| segment.strip_suffix('\n'))
        .or_else(|| segment.strip_suffix('\r'))
        .unwrap_or(&segment);
    Ok(content.to_owned())
}

impl DocSnapshot {
    /// The whole mirrored text.
    #[must_use]
    pub fn text(&self) -> String {
        rope_text(&self.rope)
    }

    /// The line-start table (`\n` / `\r\n` / `\r` semantics).
    /// Built (and cached in this snapshot) on first use.
    #[must_use]
    pub fn line_starts(&self) -> &[u32] {
        self.line_starts
            .get_or_init(|| Arc::from(coords::line_starts_for_rope(&self.rope)))
    }

    /// Fast content hash of the snapshot text (computed on first use).
    #[must_use]
    pub fn content_hash(&self) -> u64 {
        *self
            .content_hash_cache
            .get_or_init(|| hash::hash_rope(&self.rope))
    }

    /// Text of a byte range. `E_PARSE` on inverted, out-of-bounds
    /// or non-char-boundary ranges.
    pub fn slice_byte(&self, range: ByteRange) -> ScodeResult<String> {
        slice_byte_range(&self.rope, range.start, range.end)
    }

    /// Text of a UTF-16 range. `E_PARSE` on inverted, out-of-bounds
    /// or surrogate-splitting ranges.
    pub fn slice_utf16(&self, range: Utf16Range) -> ScodeResult<String> {
        if range.start > range.end {
            return Err(ScodeError::invalid_range(format!(
                "utf16 slice start {} > end {}",
                range.start, range.end
            )));
        }
        let start = coords::utf16_to_byte_with(&self.rope, self.is_ascii, range.start)?;
        let end = coords::utf16_to_byte_with(&self.rope, self.is_ascii, range.end)?;
        slice_byte_range(&self.rope, start, end)
    }

    /// Text of one line, without its line break.
    pub fn line_text(&self, line: u32) -> ScodeResult<String> {
        if self.exotic_breaks == 0 && self.line_starts.get().is_none() {
            slice_line_text_rope(&self.rope, line)
        } else {
            slice_line_text(&self.rope, self.line_starts(), line)
        }
    }

    coord_methods!();
}

/// The Editor's mirror: a rope plus revision/pending bookkeeping,
/// diff scratch and the coordinate tables. See the module docs for
/// the `DocSync.tla` invariant mapping.
pub struct ShadowDoc {
    /// Document identity.
    pub doc_id: DocId,
    /// Mirrored text.
    pub rope: Rope,
    /// Current mirror revision.
    pub rev: Revision,
    /// Revision as of the last save.
    pub saved_rev: Revision,
    /// Revision last reported sent (e.g. to an LSP server).
    pub server_rev: Revision,
    /// Whether the Editor has advanced past the mirror.
    pub pending: bool,
    /// Editor length in UTF-16 units as last observed.
    pub editor_len_utf16: u32,
    /// Whether the mirrored text is all ASCII.
    pub is_ascii: bool,
    /// Exotic Unicode line-break chars in the mirrored text.
    pub exotic_breaks: usize,
    /// Recent deltas, oldest first, capped at
    /// `config.delta_history_cap`.
    pub delta_history: VecDeque<DocDelta>,
    /// Programmatic edits awaiting their Editor echo.
    pub pending_local: VecDeque<PendingLocalEcho>,
    /// Hot-path counters.
    pub metrics: DocMetrics,
    /// Reusable diff workspace.
    pub scratch: DiffScratch,
    /// Document-engine limits for this mirror.
    pub config: DocumentConfig,
    content_hash_cache: OnceLock<u64>,
    last_send_was_synced: bool,
    pub(crate) line_starts: OnceLock<Arc<[u32]>>,
    subscribers: Arc<SubscriberRegistry>,
    text_snapshot_cache: OnceLock<Arc<dyn TextSnapshotBackend>>,
}

impl ShadowDoc {
    /// Creates a mirror of `initial` with the default config.
    #[must_use]
    pub fn new(doc_id: DocId, initial: &str) -> Self {
        Self::build(doc_id, initial, DocumentConfig::default())
    }

    /// Creates a mirror of `initial` with `config`.
    /// `E_PARSE` when the config fails validation.
    pub fn with_config(doc_id: DocId, initial: &str, config: DocumentConfig) -> ScodeResult<Self> {
        config.validate()?;
        Ok(Self::build(doc_id, initial, config))
    }

    fn build(doc_id: DocId, initial: &str, config: DocumentConfig) -> Self {
        let rope = Rope::from_str(initial);
        let exotic_breaks = count_exotic_breaks_in_rope(&rope);
        let line_starts = if exotic_breaks == 0 {
            OnceLock::new()
        } else {
            OnceLock::from(Arc::from(coords::line_starts_for_rope(&rope)))
        };
        let mut doc = Self {
            doc_id,
            is_ascii: rope.len_bytes() == rope.len_chars(),
            content_hash_cache: OnceLock::new(),
            subscribers: Arc::new(SubscriberRegistry::new()),
            text_snapshot_cache: OnceLock::new(),
            last_send_was_synced: false,
            editor_len_utf16: hash::u32_saturating(rope.len_utf16_cu()),
            rope,
            rev: Revision::ZERO,
            saved_rev: Revision::ZERO,
            server_rev: Revision::ZERO,
            pending: false,
            exotic_breaks,
            line_starts,
            delta_history: VecDeque::new(),
            pending_local: VecDeque::new(),
            metrics: DocMetrics::default(),
            scratch: DiffScratch::new(),
            config,
        };
        doc.editor_len_utf16 = doc.mirror_len_utf16();
        doc
    }

    /// The explicit `\n` / `\r\n` / `\r` line-start table.
    /// Built (and cached) on first use; never built on the typing path.
    #[must_use]
    pub fn line_starts(&self) -> &[u32] {
        self.line_starts
            .get_or_init(|| Arc::from(coords::line_starts_for_rope(&self.rope)))
    }

    /// Fast content hash of the mirrored text (computed lazily on
    /// first use after an edit, then cached until the next edit).
    #[must_use]
    pub fn content_hash(&self) -> u64 {
        *self
            .content_hash_cache
            .get_or_init(|| hash::hash_rope(&self.rope))
    }

    /// Length of the mirrored text in UTF-8 bytes.
    #[must_use]
    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    /// Length of the mirrored text in chars.
    #[must_use]
    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    /// Length of the mirrored text in UTF-16 code units.
    #[must_use]
    pub fn len_utf16(&self) -> u32 {
        self.mirror_len_utf16()
    }

    /// Length of the mirrored text in UTF-16 code units.
    #[must_use]
    pub fn mirror_len_utf16(&self) -> u32 {
        hash::u32_saturating(self.rope.len_utf16_cu())
    }

    /// Number of lines in the mirrored text (at least 1).
    #[must_use]
    pub fn len_lines(&self) -> usize {
        if self.exotic_breaks == 0 {
            if let Some(starts) = self.line_starts.get() {
                starts.len()
            } else {
                self.rope.len_lines()
            }
        } else {
            self.line_starts().len()
        }
    }

    /// Whether the mirrored text is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rope.len_bytes() == 0
    }

    /// The whole mirrored text.
    #[must_use]
    pub fn text(&self) -> String {
        rope_text(&self.rope)
    }

    /// Text of one mirrored line, without its line break.
    pub fn line_text(&self, line: u32) -> ScodeResult<String> {
        if self.exotic_breaks == 0 && self.line_starts.get().is_none() {
            slice_line_text_rope(&self.rope, line)
        } else {
            slice_line_text(&self.rope, self.line_starts(), line)
        }
    }

    /// Text of a mirrored byte range.
    pub fn slice_byte(&self, range: ByteRange) -> ScodeResult<String> {
        slice_byte_range(&self.rope, range.start, range.end)
    }

    /// Text of a mirrored UTF-16 range.
    pub fn slice_utf16(&self, range: Utf16Range) -> ScodeResult<String> {
        if range.start > range.end {
            return Err(ScodeError::invalid_range(format!(
                "utf16 slice start {} > end {}",
                range.start, range.end
            )));
        }
        let start = coords::utf16_to_byte_with(&self.rope, self.is_ascii, range.start)?;
        let end = coords::utf16_to_byte_with(&self.rope, self.is_ascii, range.end)?;
        slice_byte_range(&self.rope, start, end)
    }

    coord_methods!();

    /// Exotic-break count after applying `edits` (pre-edit byte
    /// coordinates): subtract the exotic breaks removed (skipped
    /// entirely when the old count is zero) and add those inserted.
    /// O(changed bytes), never a whole-document scan.
    fn updated_exotic_breaks(&self, edits: &[ByteEdit]) -> usize {
        let mut removed = 0usize;
        if self.exotic_breaks > 0 {
            for edit in edits {
                removed += count_exotic_breaks_in_range(
                    &self.rope,
                    edit.start_byte as usize,
                    edit.end_byte as usize,
                );
            }
        }
        let added: usize = edits
            .iter()
            .map(|edit| count_exotic_breaks_bytes(edit.new_text.as_bytes()))
            .sum();
        self.exotic_breaks
            .saturating_sub(removed)
            .saturating_add(added)
    }

    /// Drops the lazy caches after a mutation: the hash is always
    /// dropped, and the line table is dropped (kept lazily via the
    /// ropey native index) when no exotic breaks remain; with exotic
    /// breaks the explicit table is rebuilt eagerly, as ropey lines
    /// cannot be trusted to ignore them.
    fn reset_caches(&mut self) {
        self.content_hash_cache = OnceLock::new();
        if self.exotic_breaks == 0 {
            self.line_starts = OnceLock::new();
        } else {
            self.line_starts = OnceLock::from(Arc::from(coords::line_starts_for_rope(&self.rope)));
        }
    }

    /// Post-edit metadata in O(1) plus the exotic delta already
    /// computed by the caller: `is_ascii` from rope counts, caches
    /// reset, and any previous synced-send claim cleared.
    fn finish_edit_metadata(&mut self, new_exotic_breaks: usize) {
        self.text_snapshot_cache = OnceLock::new();
        self.exotic_breaks = new_exotic_breaks;
        self.is_ascii = self.rope.len_bytes() == self.rope.len_chars();
        self.reset_caches();
        self.last_send_was_synced = false;
    }

    fn publish_batch(&self, batch: &EditBatch) {
        let callbacks: Vec<SubscriberCallback> = {
            let guard = self.subscribers.lock_callbacks();
            guard
                .iter()
                .map(|(_, callback)| Arc::clone(callback))
                .collect()
        };
        for callback in &callbacks {
            callback(batch);
        }
    }

    fn publish_byte_edits(&self, from: Revision, to: Revision, byte_edits: &[ByteEdit]) {
        let batch = EditBatch {
            document_id: u64::from(self.doc_id.as_u32()),
            base_revision: from.as_u64(),
            new_revision: to.as_u64(),
            changes: sequential_changes(byte_edits),
        };
        self.publish_batch(&batch);
    }

    fn push_history(&mut self, delta: &DocDelta) {
        let cap = self.config.delta_history_cap.max(1);
        self.delta_history.push_back(delta.clone());
        while self.delta_history.len() > cap {
            self.delta_history.pop_front();
        }
    }

    fn note_diff_tier(&mut self, result: &diff::DiffResult) {
        if result.used_block_mode {
            self.metrics.block_diffs += 1;
        } else if result.used_imara {
            self.metrics.imara_diffs += 1;
        } else {
            self.metrics.fast_path_diffs += 1;
        }
    }

    /// `DocSync` `Observe` (deferred form): records that the Editor
    /// advanced to `editor_len_utf16` while the mirror stays behind.
    /// Cheap enough for large files where diffing the whole value
    /// on every keystroke is not; call [`drain`](Self::drain) (or
    /// `observe`) with the value to catch the mirror up.
    ///
    /// The recorded length may be ahead of the mirror (typing) or
    /// behind it (deletions shrank the Editor): the spec's growth-only
    /// `MirrorNotAhead` does not hold for a shrinking Editor, so the
    /// enforced invariant is `!pending => mirror == editor` instead.
    /// While pending, `prepare_send`/`mark_sent` stay gated off and
    /// `apply_local` is rejected with `E_CONFLICT`.
    pub fn observe_pending(&mut self, editor_len_utf16: u32) {
        self.metrics.observe_calls += 1;
        // An equal-length report is still pending: the Editor may have
        // replaced text without changing length, so the mirror stays gated
        // until a drain proves the value equal (see the length-4 case in
        // `drain_and_observe_pending_edge_cases_finding4`).
        self.pending = true;
        self.editor_len_utf16 = editor_len_utf16;
        self.last_send_was_synced = false;
    }

    /// Finds and removes one pending-local entry matching the
    /// expected post-edit lengths and three-point fingerprint for
    /// `value`, or `None`. Stale entries (rev != current rev) are
    /// pruned first and never match or double-count. No whole-value
    /// hash or UTF-16 rescan is done: the fingerprint is an O(1)
    /// pre-filter and exact equality confirms the hit.
    fn take_matching_echo(&mut self, value: &str) -> bool {
        if self.pending_local.is_empty() {
            return false;
        }
        self.pending_local.retain(|echo| echo.rev == self.rev);
        let mirror_utf16 = self.mirror_len_utf16();
        let Some(position) = self.pending_local.iter().position(|echo| {
            echo.expected_len_bytes == value.len()
                && echo.expected_len_utf16 == mirror_utf16
                && echo.expected_fingerprint == fingerprint_str(value, echo.sample_byte)
        }) else {
            return false;
        };
        // Exact equality guards the fingerprint pre-filter.
        if !coords::rope_equals_str(&self.rope, value) {
            return false;
        }
        let _ = self.pending_local.remove(position);
        true
    }

    /// Shared catch-up core for `observe`/`drain`: brings the mirror
    /// to `value` and returns the delta, or `None` when already equal.
    /// A localized middle (common prefix/suffix in forward memcmp
    /// passes, no line-start or hash scan, no redundant equality
    /// pre-pass) becomes one Tier 1 edit; anything larger falls back
    /// to the diff engine (with the caller's line table only when it
    /// is already cached, otherwise a locally built one unless
    /// either side exceeds the diff byte cap, where tier 2 cannot
    /// run and tier 3 never reads the table).
    fn observe_diff_apply(&mut self, value: &str) -> ScodeResult<Option<DocDelta>> {
        let prefix = common_prefix_len(&self.rope, value);
        let suffix_start = suffix_start_after_prefix(&self.rope, value, prefix);
        if suffix_start != usize::MAX && suffix_start <= self.rope.len_bytes() {
            let delta_len = value.len() as isize - self.rope.len_bytes() as isize;
            let new_mid_end_signed = suffix_start as isize + delta_len;
            if new_mid_end_signed >= 0 {
                let new_mid_end = new_mid_end_signed as usize;
                if suffix_start >= prefix && new_mid_end >= prefix && new_mid_end <= value.len() {
                    let old_mid_len = suffix_start - prefix;
                    let new_mid_len = new_mid_end - prefix;
                    if old_mid_len == 0 && new_mid_len == 0 {
                        self.pending = false;
                        self.editor_len_utf16 = self.mirror_len_utf16();
                        self.pending_local.clear();
                        return Ok(None);
                    }
                    if (old_mid_len <= TIER1_MAX_BYTES && new_mid_len <= TIER1_MAX_BYTES)
                        || old_mid_len == 0
                        || new_mid_len == 0
                    {
                        self.metrics.fast_path_diffs += 1;
                        let new_slice = &value[prefix..new_mid_end];
                        let byte_edit = ByteEdit {
                            start_byte: hash::u32_saturating(prefix),
                            end_byte: hash::u32_saturating(suffix_start),
                            new_text: Arc::from(new_slice),
                        };
                        let new_exotic =
                            self.updated_exotic_breaks(std::slice::from_ref(&byte_edit));
                        let start_utf16 = coords::byte_to_utf16_with(
                            &self.rope,
                            self.is_ascii,
                            byte_edit.start_byte,
                        )?;
                        let end_utf16 = coords::byte_to_utf16_with(
                            &self.rope,
                            self.is_ascii,
                            byte_edit.end_byte,
                        )?;
                        let start_char = coords::validate_byte(&self.rope, prefix)?;
                        let end_char = coords::validate_byte(&self.rope, suffix_start)?;
                        let text_edit = TextEdit {
                            start_utf16,
                            end_utf16,
                            new_text: Arc::clone(&byte_edit.new_text),
                        };
                        if end_char > start_char {
                            self.rope.try_remove(start_char..end_char).map_err(|e| {
                                ScodeError::invalid_range(format!(
                                    "removing edited range failed: {e}"
                                ))
                            })?;
                        }
                        if !new_slice.is_empty() {
                            self.rope.try_insert(start_char, new_slice).map_err(|e| {
                                ScodeError::invalid_range(format!(
                                    "inserting edited text failed: {e}"
                                ))
                            })?;
                        }
                        debug_assert!(
                            coords::rope_equals_str(&self.rope, value),
                            "Tier 1 single edit must reconstruct the value"
                        );
                        let from = self.rev;
                        self.pending_local.clear();
                        self.rev = self.rev.next();
                        self.finish_edit_metadata(new_exotic);
                        self.pending = false;
                        self.editor_len_utf16 = self.mirror_len_utf16();
                        let delta = DocDelta {
                            doc: self.doc_id,
                            from,
                            to: self.rev,
                            origin: ChangeOrigin::UserTyping,
                            edits: EditList::from(vec![text_edit]),
                            full_len_utf16: self.mirror_len_utf16(),
                        };
                        self.push_history(&delta);
                        self.publish_byte_edits(from, self.rev, std::slice::from_ref(&byte_edit));
                        return Ok(Some(delta));
                    }
                }
            }
        }

        let result = if let Some(starts) = self.line_starts.get() {
            let starts = Arc::clone(starts);
            diff::diff_ropes_with_line_starts(
                &self.rope,
                value,
                &self.config,
                &mut self.scratch,
                &starts,
            )
        } else if self.rope.len_bytes() > self.config.diff_byte_cap
            || value.len() > self.config.diff_byte_cap
        {
            diff::diff_ropes_with_line_starts(
                &self.rope,
                value,
                &self.config,
                &mut self.scratch,
                &[],
            )
        } else {
            let starts = coords::line_starts_for_rope(&self.rope);
            diff::diff_ropes_with_line_starts(
                &self.rope,
                value,
                &self.config,
                &mut self.scratch,
                &starts,
            )
        };
        self.note_diff_tier(&result);
        if result.byte_edits.is_empty() {
            self.pending = false;
            self.editor_len_utf16 = self.mirror_len_utf16();
            self.pending_local.clear();
            return Ok(None);
        }
        let new_exotic = self.updated_exotic_breaks(&result.byte_edits);
        let from = self.rev;
        let replaced_old: usize = result
            .byte_edits
            .iter()
            .map(|edit| edit.old_len_bytes() as usize)
            .sum();
        let old_len = self.rope.len_bytes();
        if old_len > 0 && replaced_old.saturating_mul(2) > old_len {
            self.rope = Rope::from_str(value);
        } else {
            diff::apply_byte_edits_to_rope(&mut self.rope, &result.byte_edits)?;
        }
        let mut exotic_recomputed = false;
        if !coords::rope_equals_str(&self.rope, value) {
            // The mirror must equal the Editor value after catch-up;
            // never leave it diverged because of a diff surprise.
            self.rope = Rope::from_str(value);
            exotic_recomputed = true;
        }
        let effective_exotic = if exotic_recomputed {
            count_exotic_breaks_in_rope(&self.rope)
        } else {
            new_exotic
        };
        self.pending_local.clear();
        self.rev = self.rev.next();
        self.finish_edit_metadata(effective_exotic);
        self.pending = false;
        self.editor_len_utf16 = self.mirror_len_utf16();
        let delta = DocDelta {
            doc: self.doc_id,
            from,
            to: self.rev,
            origin: ChangeOrigin::UserTyping,
            edits: result.utf16_edits,
            full_len_utf16: self.mirror_len_utf16(),
        };
        self.push_history(&delta);
        self.publish_byte_edits(from, self.rev, &result.byte_edits);
        Ok(Some(delta))
    }

    /// Editor `onChange({ value })`.
    ///
    /// Echoes of [`apply_local`](Self::apply_local) reconcile with
    /// no delta and no revision bump; a value equal to the mirror
    /// is a no-op; anything else is diffed against the mirror,
    /// applied in place (rebuilt wholesale only when more than half
    /// the document was replaced), and returned as a delta.
    pub fn observe(&mut self, value: &str) -> ScodeResult<Option<DocDelta>> {
        self.metrics.observe_calls += 1;

        if self.take_matching_echo(value) {
            self.metrics.echo_hits += 1;
            self.pending = false;
            self.editor_len_utf16 = self.mirror_len_utf16();
            return Ok(None);
        }

        // No redundant equality pre-pass: the fast path proves
        // equality in its prefix/suffix scan, and the diff engine
        // proves it in its single internal pass.
        self.observe_diff_apply(value)
    }

    /// Applies a programmatic edit batch (LSP `edit()`, formatter)
    /// in UTF-16 coordinates, records the expected post-edit
    /// lengths/fingerprint so the ensuing Editor `onChange` echo reconciles
    /// without double-counting, and returns the delta. No-op edits
    /// are dropped; a batch of only no-ops returns an empty delta
    /// at the current revision. All edits are validated before the
    /// rope is touched. While `pending` (undrained Editor edits) this
    /// returns `E_CONFLICT` and touches nothing: a programmatic edit
    /// must never be computed against a stale mirror.
    pub fn apply_local(&mut self, edits: &[TextEdit]) -> ScodeResult<DocDelta> {
        self.metrics.apply_local_calls += 1;
        if self.pending {
            return Err(ScodeError::conflict(
                "apply_local while Editor edits are pending; drain/observe first".to_string(),
            ));
        }
        let mirror_utf16 = self.mirror_len_utf16();

        let mut prev_end: Option<u32> = None;
        let mut byte_edits: Vec<ByteEdit> = Vec::with_capacity(edits.len());
        let mut kept_edits: Vec<TextEdit> = Vec::with_capacity(edits.len());
        for edit in edits {
            edit.validate(mirror_utf16)?;
            if prev_end.is_some_and(|end| edit.start_utf16 < end) {
                return Err(ScodeError::invalid_range(
                    "apply_local edits must be ascending and non-overlapping".to_string(),
                ));
            }
            prev_end = Some(edit.end_utf16);
            let start_byte =
                coords::utf16_to_byte_with(&self.rope, self.is_ascii, edit.start_utf16)?;
            let end_byte = coords::utf16_to_byte_with(&self.rope, self.is_ascii, edit.end_utf16)?;
            if edit.is_noop() {
                continue;
            }
            byte_edits.push(ByteEdit {
                start_byte,
                end_byte,
                new_text: edit.new_text.clone(),
            });
            kept_edits.push(edit.clone());
        }

        let from = self.rev;
        if byte_edits.is_empty() {
            // Prune stale echoes even on a no-op batch.
            self.pending_local.retain(|echo| echo.rev == self.rev);
            return Ok(DocDelta {
                doc: self.doc_id,
                from,
                to: from,
                origin: ChangeOrigin::Programmatic,
                edits: kept_edits.into_iter().collect(),
                full_len_utf16: mirror_utf16,
            });
        }

        let new_exotic = self.updated_exotic_breaks(&byte_edits);
        let sample_byte = byte_edits[0].start_byte as usize;
        diff::apply_byte_edits_to_rope(&mut self.rope, &byte_edits)?;

        self.rev = self.rev.next();
        self.finish_edit_metadata(new_exotic);
        self.pending = false;
        self.editor_len_utf16 = self.mirror_len_utf16();

        // Keep only the latest post-edit echo: stale entries are
        // pruned so they can never accumulate or double-count.
        self.pending_local.clear();
        let echo = PendingLocalEcho {
            expected_len_bytes: self.rope.len_bytes(),
            expected_len_utf16: self.mirror_len_utf16(),
            expected_fingerprint: fingerprint_rope(&self.rope, sample_byte),
            sample_byte,
            rev: self.rev,
        };
        self.pending_local.push_back(echo);

        let delta = DocDelta {
            doc: self.doc_id,
            from,
            to: self.rev,
            origin: ChangeOrigin::Programmatic,
            edits: kept_edits.into_iter().collect(),
            full_len_utf16: self.mirror_len_utf16(),
        };
        self.push_history(&delta);
        self.publish_byte_edits(from, self.rev, &byte_edits);
        Ok(delta)
    }

    /// `DocSync` `Drain`: brings the mirror into exact agreement
    /// with `value` (typically after [`observe_pending`]), clearing
    /// `pending` and advancing the revision when anything changed.
    /// Works whether or not `pending` was set.
    pub fn drain(&mut self, value: &str) -> ScodeResult<Option<DocDelta>> {
        // Documented edge cases (see tests): draining with the mirror
        // already equal is a no-op with no revision bump; draining
        // after observe_pending with a shrunken value catches the
        // mirror down. The spec's Drain action requires `pending`;
        // this Rust entry point also accepts a catch-up call when
        // `pending` is false (acting as `observe` without echo
        // reconciliation), which is safe because send gating keys on
        // `pending` + lengths, cleared only once synced here.
        self.observe_diff_apply(value)
    }

    /// `DocSync` `Resync`: replaces the mirror with `value`
    /// wholesale, bumps the revision, clears `pending` and any
    /// queued echoes, and returns a full-replace delta.
    /// `resync_count` increments only for `ChangeOrigin::Resync`.
    /// The delta history is dropped: every earlier delta is
    /// superseded by the full replace.
    pub fn resync(&mut self, value: &str, origin: ChangeOrigin) -> DocDelta {
        if origin == ChangeOrigin::Resync {
            self.metrics.resync_count += 1;
        }
        self.delta_history.clear();
        let from = self.rev;
        let old_len_utf16 = self.mirror_len_utf16();
        let old_len_bytes = self.rope.len_bytes();
        let new_exotic = count_exotic_breaks_bytes(value.as_bytes());
        self.rope = Rope::from_str(value);
        self.pending_local.clear();
        self.rev = self.rev.next();
        self.finish_edit_metadata(new_exotic);
        self.pending = false;
        self.editor_len_utf16 = self.mirror_len_utf16();

        let edits = if old_len_utf16 == 0 && value.is_empty() {
            scode_proto::EditList::new()
        } else {
            scode_proto::EditList::from(vec![TextEdit {
                start_utf16: 0,
                end_utf16: old_len_utf16,
                new_text: Arc::from(value),
            }])
        };
        let delta = DocDelta {
            doc: self.doc_id,
            from,
            to: self.rev,
            origin,
            edits,
            full_len_utf16: self.mirror_len_utf16(),
        };
        self.push_history(&delta);
        self.publish_batch(&EditBatch {
            document_id: u64::from(self.doc_id.as_u32()),
            base_revision: from.as_u64(),
            new_revision: self.rev.as_u64(),
            changes: [ByteChange {
                start_byte: 0,
                end_byte_exclusive: hash::u32_saturating(old_len_bytes),
                inserted: Box::from(value),
            }]
            .into_iter()
            .collect(),
        });
        delta
    }

    /// `DocSync` `Send` precondition check: returns the current
    /// revision when it may be reported sent, or `None` while a
    /// drain is pending, the mirror length disagrees with the
    /// editor length, or the revision was already sent.
    pub fn prepare_send(&mut self) -> Option<Revision> {
        if self.pending || self.mirror_len_utf16() != self.editor_len_utf16 {
            return None;
        }
        if self.rev <= self.server_rev {
            return None;
        }
        Some(self.rev)
    }

    /// Records revision `rev` as sent (`SendWasSynced`): requires
    /// the mirror to be synced right now and `rev` to be neither in
    /// the future nor already passed. `server_rev` advances
    /// monotonically, at most to `rev` (which may lag the current
    /// revision if more edits landed after `prepare_send`).
    pub fn mark_sent(&mut self, rev: Revision) -> ScodeResult<()> {
        if rev > self.rev {
            return Err(ScodeError::conflict(format!(
                "mark_sent revision {rev} is ahead of current revision {}",
                self.rev
            )));
        }
        // Synced check BEFORE the duplicate-rev early return: never
        // Ok while pending or diverged, even for an already-sent rev.
        if self.pending || self.mirror_len_utf16() != self.editor_len_utf16 {
            return Err(ScodeError::conflict(
                "mark_sent while the mirror is not synced with the editor".to_string(),
            ));
        }
        if rev <= self.server_rev {
            self.last_send_was_synced = true;
            return Ok(());
        }
        self.server_rev = rev;
        self.last_send_was_synced = true;
        self.metrics.send_count += 1;
        Ok(())
    }

    /// Cheap O(1)-rope snapshot of the current mirror state.
    #[must_use]
    pub fn snapshot(&self) -> DocSnapshot {
        let len_lines = self.len_lines();
        let line_starts = match self.line_starts.get() {
            Some(starts) => OnceLock::from(Arc::clone(starts)),
            None => OnceLock::new(),
        };
        let content_hash_cache = match self.content_hash_cache.get() {
            Some(&h) => OnceLock::from(h),
            None => OnceLock::new(),
        };
        DocSnapshot {
            doc_id: self.doc_id,
            rev: self.rev,
            rope: self.rope.clone(),
            len_bytes: self.rope.len_bytes(),
            len_chars: self.rope.len_chars(),
            len_utf16: self.mirror_len_utf16(),
            len_lines,
            content_hash_cache,
            is_ascii: self.is_ascii,
            exotic_breaks: self.exotic_breaks,
            line_starts,
        }
    }

    /// The contiguous delta chain from `from` to the current
    /// revision, or `None` when `from` is in the future or its
    /// deltas have aged out of the bounded history.
    #[must_use]
    pub fn delta_since(&self, from: Revision) -> Option<Vec<DocDelta>> {
        if from == self.rev {
            return Some(Vec::new());
        }
        if from > self.rev {
            return None;
        }
        let start = self.delta_history.iter().position(|d| d.from == from)?;
        let mut out = Vec::new();
        let mut expected = from;
        for delta in self.delta_history.iter().skip(start) {
            if delta.from != expected {
                return None;
            }
            expected = delta.to;
            out.push(delta.clone());
        }
        if expected != self.rev {
            return None;
        }
        Some(out)
    }

    /// Marks `rev` as the saved revision (monotonic; future
    /// revisions clamp to the current revision).
    pub fn mark_saved(&mut self, rev: Revision) {
        let target = rev.min(self.rev);
        if target > self.saved_rev {
            self.saved_rev = target;
        }
    }

    /// Whether unsaved changes exist (`rev != saved_rev`).
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.rev != self.saved_rev
    }

    /// Debug/test helper verifying every `DocSync.tla` invariant
    /// plus metadata accuracy. Panics on the first violated
    /// invariant — this is an internal consistency check, not an
    /// input-validation path.
    pub fn assert_invariants(&self) {
        assert!(
            self.server_rev <= self.rev,
            "ServerNotAhead violated: server_rev {} > rev {}",
            self.server_rev,
            self.rev
        );
        assert!(
            self.saved_rev <= self.rev,
            "saved_rev {} > rev {}",
            self.saved_rev,
            self.rev
        );
        assert!(
            self.pending || self.mirror_len_utf16() == self.editor_len_utf16,
            "GapImpliesPending violated: !pending but mirror len {} != editor len {}",
            self.mirror_len_utf16(),
            self.editor_len_utf16
        );
        assert!(
            !self.last_send_was_synced
                || (!self.pending && self.mirror_len_utf16() == self.editor_len_utf16),
            "SendWasSynced violated: last send reported synced but pending={} mirror len {} != editor len {}",
            self.pending,
            self.mirror_len_utf16(),
            self.editor_len_utf16
        );
        assert_eq!(
            self.content_hash(),
            hash::hash_rope(&self.rope),
            "content_hash does not match rope"
        );
        assert_eq!(
            self.is_ascii,
            coords::rope_is_ascii(&self.rope),
            "is_ascii is inaccurate"
        );
        assert_eq!(
            self.exotic_breaks,
            coords::count_exotic_breaks_rope(&self.rope),
            "exotic_breaks is inaccurate"
        );
        let expected_starts = coords::line_starts_for_rope(&self.rope);
        assert_eq!(
            self.line_starts(),
            expected_starts.as_slice(),
            "line_starts table is inaccurate"
        );
        assert_eq!(
            self.len_lines(),
            expected_starts.len(),
            "len_lines is inaccurate"
        );
        assert!(self.config.validate().is_ok(), "config is invalid");
        let mut expected_from: Option<Revision> = None;
        for delta in &self.delta_history {
            assert_eq!(delta.doc, self.doc_id, "history delta for wrong doc");
            assert!(
                delta.from < delta.to,
                "history delta does not advance revision: {delta:?}"
            );
            if let Some(expected) = expected_from {
                assert_eq!(delta.from, expected, "history chain is broken");
            }
            expected_from = Some(delta.to);
        }
        if let Some(last_to) = expected_from {
            assert_eq!(last_to, self.rev, "history does not reach current rev");
        }
        for echo in &self.pending_local {
            assert!(
                echo.rev <= self.rev,
                "pending echo rev {} ahead of rev {}",
                echo.rev,
                self.rev
            );
            assert_eq!(
                echo.rev, self.rev,
                "stale pending echo rev {} != current rev {} (prune on apply_local)",
                echo.rev, self.rev
            );
        }
    }
}

impl DocumentSource for ShadowDoc {
    fn id(&self) -> u64 {
        u64::from(self.doc_id.as_u32())
    }

    fn revision(&self) -> Revision {
        self.rev
    }

    fn snapshot(&self) -> TextSnapshot {
        let current = (self.rev, self.rope.len_bytes(), self.mirror_len_utf16());
        if let Some(cached) = self.text_snapshot_cache.get() {
            if (cached.revision(), cached.len_utf8(), cached.len_utf16()) == current {
                return TextSnapshot::from_arc(Arc::clone(cached));
            }
            return TextSnapshot::from_arc(Arc::new(RopeSnapshotData {
                snapshot: ShadowDoc::snapshot(self),
                text_cache: OnceLock::new(),
            }));
        }
        let cached = self.text_snapshot_cache.get_or_init(|| {
            Arc::new(RopeSnapshotData {
                snapshot: ShadowDoc::snapshot(self),
                text_cache: OnceLock::new(),
            }) as Arc<dyn TextSnapshotBackend>
        });
        TextSnapshot::from_arc(Arc::clone(cached))
    }

    fn subscribe(&self, callback: Box<dyn Fn(&EditBatch) + Send + Sync>) -> Subscription {
        let id = self.subscribers.next_id.fetch_add(1, Ordering::Relaxed);
        let callback: SubscriberCallback = Arc::from(callback);
        self.subscribers.lock_callbacks().push((id, callback));
        let registry = Arc::clone(&self.subscribers);
        Subscription::new(move || {
            let mut guard = registry.lock_callbacks();
            guard.retain(|(existing, _)| *existing != id);
        })
    }

    fn is_dirty(&self) -> bool {
        self.rev != self.saved_rev
    }

    fn saved_revision(&self) -> Revision {
        self.saved_rev
    }
}

impl DocumentSink for ShadowDoc {
    fn edit(&mut self, batch: EditBatch) -> ScodeResult<()> {
        batch.validate()?;
        if batch.document_id != u64::from(self.doc_id.as_u32()) {
            return Err(ScodeError::conflict(format!(
                "edit batch document {} does not match {}",
                batch.document_id, self.doc_id
            )));
        }
        if batch.base_revision != self.rev.as_u64() {
            return Err(ScodeError::conflict(format!(
                "edit batch base revision {} is stale for {} at {}",
                batch.base_revision, self.doc_id, self.rev
            )));
        }
        if batch.is_noop() && batch.new_revision == batch.base_revision {
            return Ok(());
        }
        if Some(batch.new_revision) != self.rev.as_u64().checked_add(1) {
            return Err(ScodeError::conflict(format!(
                "edit batch new revision {} must advance {} by one",
                batch.new_revision, self.rev
            )));
        }
        if self.pending {
            return Err(ScodeError::conflict(
                "edit while Editor edits are pending; drain/observe first".to_string(),
            ));
        }

        let from = self.rev;
        let original_len = hash::u32_saturating(self.rope.len_bytes());
        let mut work = self.rope.clone();
        let mut segments: Vec<SnapshotSegment> = if original_len == 0 {
            Vec::new()
        } else {
            vec![SnapshotSegment::Original {
                start: 0,
                end: original_len,
            }]
        };
        let (exotic_breaks, sample_byte) = apply_changes_to_work(
            &mut work,
            &mut segments,
            &batch.changes,
            self.exotic_breaks,
            changes_are_ascending(&batch.changes),
        )?;

        let net_edits = net_byte_edits(&segments, &batch.changes, original_len);
        let mut text_edits = EditList::new();
        for edit in &net_edits {
            text_edits.push(TextEdit {
                start_utf16: coords::byte_to_utf16_with(
                    &self.rope,
                    self.is_ascii,
                    edit.start_byte,
                )?,
                end_utf16: coords::byte_to_utf16_with(&self.rope, self.is_ascii, edit.end_byte)?,
                new_text: Arc::clone(&edit.new_text),
            });
        }

        self.rope = work;
        self.rev = Revision(batch.new_revision);
        self.finish_edit_metadata(exotic_breaks);
        self.pending = false;
        self.editor_len_utf16 = self.mirror_len_utf16();
        self.pending_local.clear();
        self.pending_local.push_back(PendingLocalEcho {
            expected_len_bytes: self.rope.len_bytes(),
            expected_len_utf16: self.mirror_len_utf16(),
            expected_fingerprint: fingerprint_rope(&self.rope, sample_byte),
            sample_byte,
            rev: self.rev,
        });
        let delta = DocDelta {
            doc: self.doc_id,
            from,
            to: self.rev,
            origin: ChangeOrigin::Programmatic,
            edits: text_edits,
            full_len_utf16: self.mirror_len_utf16(),
        };
        self.push_history(&delta);
        self.publish_batch(&batch);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scode_proto::EditList;

    #[test]
    fn observe_and_echo_lifecycle() {
        let mut doc = ShadowDoc::new(DocId(1), "hello");
        assert_eq!(doc.rev, Revision::ZERO);
        assert!(!doc.is_dirty());

        // Plain typing.
        let delta = doc.observe("hello!").unwrap().expect("delta");
        assert_eq!(delta.from, Revision(0));
        assert_eq!(delta.to, Revision(1));
        assert_eq!(doc.text(), "hello!");
        assert!(doc.is_dirty());
        doc.assert_invariants();

        // No-change observe is a no-op.
        assert!(doc.observe("hello!").unwrap().is_none());
        assert_eq!(doc.rev, Revision(1));

        // Programmatic edit + echo: no double delta.
        let edits = EditList::from(vec![TextEdit::insert(6, "!!")]);
        let delta = doc.apply_local(&edits).unwrap();
        assert_eq!(delta.to, Revision(2));
        assert_eq!(doc.text(), "hello!!!");
        assert!(doc.observe("hello!!!").unwrap().is_none());
        assert_eq!(doc.metrics.echo_hits, 1);
        assert_eq!(doc.rev, Revision(2));
        doc.assert_invariants();

        // Mismatched echo value resyncs the mirror by diff and
        // clears the queued echo.
        let delta = doc
            .apply_local(&EditList::from(vec![TextEdit::insert(8, "?")]))
            .unwrap();
        assert_eq!(doc.text(), "hello!!!?");
        let delta2 = doc.observe("hello!!!?!").unwrap().expect("user delta");
        assert_eq!(doc.text(), "hello!!!?!");
        assert_eq!(delta2.from, delta.to);
        assert_eq!(doc.metrics.echo_hits, 1);
        doc.assert_invariants();
    }

    #[test]
    fn pending_drain_and_send_gating() {
        let mut doc = ShadowDoc::new(DocId(2), "abc");
        doc.observe_pending(5);
        assert!(doc.pending);
        assert_eq!(doc.prepare_send(), None);
        let delta = doc.drain("abcde").unwrap().expect("drain delta");
        assert_eq!(delta.to, Revision(1));
        assert!(!doc.pending);
        doc.assert_invariants();

        let prepared = doc.prepare_send().expect("sendable");
        assert_eq!(prepared, Revision(1));
        doc.mark_sent(prepared).unwrap();
        assert_eq!(doc.server_rev, Revision(1));
        assert_eq!(doc.metrics.send_count, 1);
        // Already sent: nothing new to send; duplicate mark is a no-op.
        assert_eq!(doc.prepare_send(), None);
        doc.mark_sent(prepared).unwrap();
        assert_eq!(doc.metrics.send_count, 1);
        // Future revision is rejected.
        assert!(doc.mark_sent(Revision(42)).is_err());
        doc.assert_invariants();
    }

    #[test]
    fn resync_and_delta_since() {
        let config = DocumentConfig {
            delta_history_cap: 2,
            ..DocumentConfig::default()
        };
        let mut doc = ShadowDoc::with_config(DocId(3), "one", config).unwrap();
        let d0 = doc.rev;
        doc.observe("one two").unwrap();
        doc.observe("one two three").unwrap();
        // History cap 2 keeps both so far.
        assert_eq!(doc.delta_since(d0).unwrap().len(), 2);
        let delta = doc.resync("fresh", ChangeOrigin::Resync);
        assert_eq!(delta.origin, ChangeOrigin::Resync);
        assert_eq!(doc.metrics.resync_count, 1);
        assert_eq!(doc.text(), "fresh");
        assert_eq!(doc.editor_len_utf16, 5);
        // Old revision aged out of the capped history.
        assert_eq!(doc.delta_since(d0), None);
        assert_eq!(doc.delta_since(doc.rev), Some(Vec::new()));
        assert_eq!(doc.delta_since(Revision(999)), None);
        doc.assert_invariants();
    }

    #[test]
    fn resync_clears_stale_history() {
        let mut doc = ShadowDoc::new(DocId(9), &"x".repeat(1_000));
        let d0 = doc.rev;
        let mut from = d0;
        for _ in 0..80 {
            let delta = doc.resync(&"y".repeat(1_000), ChangeOrigin::ExternalReload);
            from = delta.from;
        }
        assert_eq!(
            doc.delta_history.len(),
            1,
            "M33: a full-replace resync must not keep earlier deltas"
        );
        assert_eq!(doc.delta_since(d0), None);
        assert_eq!(doc.delta_since(from).map(|d| d.len()), Some(1));
        doc.assert_invariants();
    }

    #[test]
    fn m34_large_ordered_batch_completes_quickly() {
        let lines = 40_000u32;
        let mut text = String::new();
        let mut changes: SmallVec<[ByteChange; 4]> = SmallVec::new();
        let mut offset = 0u32;
        for i in 0..lines {
            let line = format!("item {i} = a;\n");
            text.push_str(&line);
            let a_at = offset + u32::try_from(line.len() - 3).unwrap();
            changes.push(ByteChange {
                start_byte: a_at,
                end_byte_exclusive: a_at + 1,
                inserted: "b".into(),
            });
            offset += u32::try_from(line.len()).unwrap();
        }
        let mut doc = ShadowDoc::new(DocId(11), &text);
        let batch = EditBatch::new(u64::from(DocId(11).as_u32()), 0, 1, changes).expect("batch");
        let started = std::time::Instant::now();
        DocumentSink::edit(&mut doc, batch).expect("edit");
        let elapsed = started.elapsed();
        assert_eq!(doc.text().matches("= b;").count(), lines as usize);
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "M34: 40k ordered changes took {elapsed:?}"
        );
    }

    fn reference_apply(text: &str, changes: &[ByteChange]) -> Option<String> {
        let mut out = text.to_string();
        for change in changes {
            if change.start_byte > change.end_byte_exclusive
                || change.end_byte_exclusive > out.len() as u32
                || !out.is_char_boundary(change.start_byte as usize)
                || !out.is_char_boundary(change.end_byte_exclusive as usize)
            {
                return None;
            }
            out.replace_range(
                change.start_byte as usize..change.end_byte_exclusive as usize,
                &change.inserted,
            );
        }
        Some(out)
    }

    fn run_paths(
        text: &str,
        changes: &[ByteChange],
    ) -> (
        Vec<SnapshotSegment>,
        Vec<ByteEdit>,
        String,
        Vec<SnapshotSegment>,
        Vec<ByteEdit>,
        String,
    ) {
        let segments = || {
            if text.is_empty() {
                Vec::new()
            } else {
                vec![SnapshotSegment::Original {
                    start: 0,
                    end: text.len() as u32,
                }]
            }
        };
        let mut work = Rope::from_str(text);
        let mut segs = segments();
        apply_changes_to_work(&mut work, &mut segs, changes, 0, true).unwrap();
        let fast = (
            segs.clone(),
            net_byte_edits(&segs, changes, text.len() as u32),
            rope_text(&work),
        );
        let mut work = Rope::from_str(text);
        let mut segs = segments();
        apply_changes_to_work(&mut work, &mut segs, changes, 0, false).unwrap();
        let slow = (
            segs.clone(),
            net_byte_edits(&segs, changes, text.len() as u32),
            rope_text(&work),
        );
        (fast.0, fast.1, fast.2, slow.0, slow.1, slow.2)
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(2000))]
        #[test]
        fn m34_fast_path_matches_rescan_path_and_reference(
            chars in proptest::collection::vec("[a-z \n\u{e9}\u{1F600}]", 0..40),
            raw in proptest::collection::vec((0u32..80, 0u32..80, "[a-z\u{e9}]{0,6}"), 0..12),
        ) {
            let text: String = chars.concat();
            let mut changes: Vec<ByteChange> = Vec::new();
            for (start, end, inserted) in raw {
                let candidate = ByteChange { start_byte: start, end_byte_exclusive: end, inserted: inserted.into() };
                let with = |list: &mut Vec<ByteChange>| { let mut c = list.clone(); c.push(candidate.clone()); c };
                let mut next = with(&mut changes);
                if reference_apply(&text, &next).is_some() {
                    changes = next;
                }
            }
            let expected = reference_apply(&text, &changes).unwrap();
            let ascending = changes_are_ascending(&changes);
            let (fsegs, fedits, ftext, ssegs, sedits, stext) = run_paths(&text, &changes);
            proptest::prop_assert_eq!(&stext, &expected, "rescan path must match the reference");
            if ascending {
                proptest::prop_assert_eq!(&ftext, &expected, "fast path must match the reference");
                proptest::prop_assert_eq!(&fsegs, &ssegs);
                proptest::prop_assert_eq!(&fedits, &sedits);
            }
            let applied: String = {
                let mut out = text.clone();
                for e in sedits.iter().rev() {
                    out.replace_range(e.start_byte as usize..e.end_byte as usize, &e.new_text);
                }
                out
            };
            proptest::prop_assert_eq!(&applied, &expected, "net edits must reproduce the batch");
        }
    }

    #[test]
    fn noop_batch_at_same_revision_is_accepted_without_bump() {
        let mut doc = ShadowDoc::new(DocId(12), "hello");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let _sub = DocumentSource::subscribe(
            &doc,
            Box::new(move |batch: &EditBatch| sink.lock().unwrap().push(batch.clone())),
        );
        let base = u64::from(doc.id());
        let batch = EditBatch::new(
            base,
            0,
            0,
            vec![ByteChange {
                start_byte: 2,
                end_byte_exclusive: 2,
                inserted: "".into(),
            }]
            .into(),
        )
        .expect("validate accepts a no-op batch at the same revision");
        DocumentSink::edit(&mut doc, batch).expect("sink must agree with validate");
        assert_eq!(doc.rev, Revision::ZERO);
        assert_eq!(doc.text(), "hello");
        let seen = seen.lock().unwrap();
        assert!(seen.is_empty(), "nothing to publish: {seen:?}");
        doc.assert_invariants();
    }

    #[test]
    fn saved_tracking() {
        let mut doc = ShadowDoc::new(DocId(4), "x");
        assert!(!doc.is_dirty());
        doc.observe("xy").unwrap();
        assert!(doc.is_dirty());
        doc.mark_saved(Revision(1));
        assert!(!doc.is_dirty());
        doc.mark_saved(Revision(0)); // monotonic: no backwards move
        assert_eq!(doc.saved_rev, Revision(1));
        doc.mark_saved(Revision(999)); // clamps to current
        assert_eq!(doc.saved_rev, Revision(1));
    }

    #[test]
    fn apply_local_validation_errors_do_not_mutate() {
        let mut doc = ShadowDoc::new(DocId(5), "a\u{1f980}b");
        let before = doc.text();
        let rev_before = doc.rev;
        // Surrogate-splitting edit (utf16 2 is inside the crab pair).
        assert!(doc.apply_local(&[TextEdit::insert(2, "x")]).is_err());
        // Out of bounds.
        assert!(doc.apply_local(&[TextEdit::insert(99, "x")]).is_err());
        // Overlapping.
        let overlapping = vec![
            TextEdit::replace(0, 2, "x").unwrap(),
            TextEdit::replace(1, 3, "y").unwrap(),
        ];
        assert!(doc.apply_local(&overlapping).is_err());
        assert_eq!(doc.text(), before);
        assert_eq!(doc.rev, rev_before);
        doc.assert_invariants();
    }

    #[test]
    fn snapshot_is_independent() {
        let mut doc = ShadowDoc::new(DocId(6), "snapshot me\nsecond");
        let snap = doc.snapshot();
        doc.observe("snapshot me\nchanged").unwrap();
        assert_eq!(snap.text(), "snapshot me\nsecond");
        assert_eq!(snap.len_lines, 2);
        assert_eq!(snap.line_text(1).unwrap(), "second");
        assert_eq!(
            snap.slice_byte(ByteRange::new(0, 8).unwrap()).unwrap(),
            "snapshot"
        );
        assert_eq!(
            snap.slice_utf16(Utf16Range::new(11, 12).unwrap()).unwrap(),
            "\n"
        );
        assert!(snap.slice_byte(ByteRange::new(0, 999).unwrap()).is_err());
        assert!(snap.line_text(99).is_err());
    }

    #[test]
    fn with_config_rejects_invalid() {
        let bad = DocumentConfig {
            diff_byte_cap: 0,
            ..DocumentConfig::default()
        };
        assert!(ShadowDoc::with_config(DocId(7), "x", bad).is_err());
    }
}
