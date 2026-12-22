//! Text edits and document deltas.
//!
//! Edits use half-open ranges in the coordinates of the document
//! *before* the edit (UTF-16 for [`TextEdit`], bytes for
//! [`ByteEdit`]). A [`DocDelta`] carries a list of such edits in
//! ascending, non-overlapping order plus the post-edit full length.

use crate::error::{ScodeError, ScodeResult};
use crate::id::{DocId, Revision};
use crate::position::{ByteRange, Utf16Range};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::sync::Arc;

/// Counts UTF-16 code units in `text`, saturating at `u32::MAX`.
///
/// ASCII is a fast path (one unit per byte). Short strings use a
/// scalar loop; longer strings use SWAR over 8-byte chunks:
/// units = bytes - continuation_bytes + four_byte_leads, since a
/// 4-byte lead byte yields a surrogate pair (2 units) and each
/// continuation byte yields none. No `unsafe` is needed.
fn utf16_len(text: &str) -> u32 {
    let bytes = text.as_bytes();
    if text.is_ascii() {
        return u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    }
    if bytes.len() < 32 {
        let mut units = 0u32;
        for &b in bytes {
            units += u32::from((b & 0xC0) != 0x80) + u32::from(b >= 0xF0);
        }
        return units;
    }
    let mut units: usize = 0;
    let (chunks, remainder) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let x = u64::from_le_bytes(*chunk);
        // Continuation bytes (10xxxxxx): 0x80 flag per such byte.
        let cont = (x & 0x8080_8080_8080_8080) & !((x & 0x4040_4040_4040_4040) << 1);
        // Four-byte leads (11110xxx): high nibble 0xF per byte. Fold
        // any set bit of each low nibble of `nib` to its bit 0; a
        // zero nibble there is a four-byte lead.
        let nib = ((x >> 4) & 0x0F0F_0F0F_0F0F_0F0F) ^ 0x0F0F_0F0F_0F0F_0F0F;
        let any = (nib | (nib >> 1) | (nib >> 2) | (nib >> 3)) & 0x1111_1111_1111_1111;
        let four_byte_leads = 8 - any.count_ones() as usize;
        units += 8 - cont.count_ones() as usize + four_byte_leads;
    }
    for &b in remainder {
        units += (u32::from((b & 0xC0) != 0x80) + u32::from(b >= 0xF0)) as usize;
    }
    u32::try_from(units).unwrap_or(u32::MAX)
}

/// `{what} start {start} > end {end}` as `E_PARSE` (cold error path).
#[cold]
fn inverted_err(what: &str, start: u32, end: u32) -> ScodeError {
    ScodeError::invalid_range(format!("{what} start {start} > end {end}"))
}

/// `{what} end {end} exceeds document length {doc_len}` (cold).
#[cold]
fn out_of_bounds_err(what: &str, end: u32, doc_len: u32) -> ScodeError {
    ScodeError::out_of_bounds(format!(
        "{what} end {end} exceeds document length {doc_len}"
    ))
}

/// Replaces `[start_utf16, end_utf16)` with `new_text` (UTF-16 coordinates).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextEdit {
    /// Start UTF-16 offset in the pre-edit document (inclusive).
    pub start_utf16: u32,
    /// End UTF-16 offset in the pre-edit document (exclusive).
    pub end_utf16: u32,
    /// Replacement text for the replaced span.
    pub new_text: Arc<str>,
}

impl TextEdit {
    /// Creates an insertion of `text` at `at_utf16`.
    #[inline]
    pub fn insert(at_utf16: u32, text: impl Into<Arc<str>>) -> Self {
        Self {
            start_utf16: at_utf16,
            end_utf16: at_utf16,
            new_text: text.into(),
        }
    }

    /// Creates a deletion of `[start_utf16, end_utf16)`.
    ///
    /// Rejects `start_utf16 > end_utf16` with `E_PARSE`.
    #[inline]
    pub fn delete(start_utf16: u32, end_utf16: u32) -> ScodeResult<Self> {
        if start_utf16 > end_utf16 {
            return Err(inverted_err("text edit", start_utf16, end_utf16));
        }
        Ok(Self {
            start_utf16,
            end_utf16,
            new_text: Arc::from(""),
        })
    }

    /// Creates a replacement of `[start_utf16, end_utf16)` with `text`.
    ///
    /// Rejects `start_utf16 > end_utf16` with `E_PARSE`.
    #[inline]
    pub fn replace(
        start_utf16: u32,
        end_utf16: u32,
        text: impl Into<Arc<str>>,
    ) -> ScodeResult<Self> {
        if start_utf16 > end_utf16 {
            return Err(inverted_err("text edit", start_utf16, end_utf16));
        }
        Ok(Self {
            start_utf16,
            end_utf16,
            new_text: text.into(),
        })
    }

    /// Length of the replaced span in UTF-16 code units (`0` if inverted).
    #[must_use]
    #[inline]
    pub fn old_len_utf16(&self) -> u32 {
        self.end_utf16.saturating_sub(self.start_utf16)
    }

    /// Length of `new_text` in UTF-16 code units. Surrogate pairs
    /// (e.g. most emoji) count as 2; CJK code points count as 1.
    #[must_use]
    #[inline]
    pub fn new_len_utf16(&self) -> u32 {
        utf16_len(&self.new_text)
    }

    /// Whether this edit changes nothing (empty span, empty text).
    #[must_use]
    #[inline]
    pub fn is_noop(&self) -> bool {
        self.old_len_utf16() == 0 && self.new_text.is_empty()
    }

    /// The replaced span as a [`Utf16Range`].
    ///
    /// Built by struct literal so an inverted edit (constructible
    /// via the pub fields) yields the inverted range instead of
    /// panicking on a debug assertion.
    #[must_use]
    #[inline]
    pub fn range(&self) -> Utf16Range {
        Utf16Range {
            start: self.start_utf16,
            end: self.end_utf16,
        }
    }

    /// Validates order and bounds against a pre-edit document length
    /// in UTF-16 code units. Never panics; failures are `E_PARSE`.
    pub fn validate(&self, doc_len_utf16: u32) -> ScodeResult<()> {
        if self.start_utf16 > self.end_utf16 {
            return Err(inverted_err("text edit", self.start_utf16, self.end_utf16));
        }
        if self.end_utf16 > doc_len_utf16 {
            return Err(out_of_bounds_err(
                "text edit",
                self.end_utf16,
                doc_len_utf16,
            ));
        }
        Ok(())
    }
}

/// Replaces `[start_byte, end_byte)` with `new_text` (byte coordinates).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByteEdit {
    /// Start byte offset in the pre-edit document (inclusive).
    pub start_byte: u32,
    /// End byte offset in the pre-edit document (exclusive).
    pub end_byte: u32,
    /// Replacement text for the replaced span.
    pub new_text: Arc<str>,
}

impl ByteEdit {
    /// Creates an insertion of `text` at `at_byte`.
    #[inline]
    pub fn insert(at_byte: u32, text: impl Into<Arc<str>>) -> Self {
        Self {
            start_byte: at_byte,
            end_byte: at_byte,
            new_text: text.into(),
        }
    }

    /// Creates a deletion of `[start_byte, end_byte)`.
    ///
    /// Rejects `start_byte > end_byte` with `E_PARSE`.
    #[inline]
    pub fn delete(start_byte: u32, end_byte: u32) -> ScodeResult<Self> {
        if start_byte > end_byte {
            return Err(inverted_err("byte edit", start_byte, end_byte));
        }
        Ok(Self {
            start_byte,
            end_byte,
            new_text: Arc::from(""),
        })
    }

    /// Creates a replacement of `[start_byte, end_byte)` with `text`.
    ///
    /// Rejects `start_byte > end_byte` with `E_PARSE`.
    #[inline]
    pub fn replace(start_byte: u32, end_byte: u32, text: impl Into<Arc<str>>) -> ScodeResult<Self> {
        if start_byte > end_byte {
            return Err(inverted_err("byte edit", start_byte, end_byte));
        }
        Ok(Self {
            start_byte,
            end_byte,
            new_text: text.into(),
        })
    }

    /// Length of the replaced span in bytes (`0` if inverted).
    #[must_use]
    #[inline]
    pub fn old_len_bytes(&self) -> u32 {
        self.end_byte.saturating_sub(self.start_byte)
    }

    /// Length of `new_text` in UTF-8 bytes, saturating at `u32::MAX`.
    #[must_use]
    #[inline]
    pub fn new_len_bytes(&self) -> u32 {
        u32::try_from(self.new_text.len()).unwrap_or(u32::MAX)
    }

    /// Length of `new_text` in UTF-16 code units.
    #[must_use]
    #[inline]
    pub fn new_len_utf16(&self) -> u32 {
        utf16_len(&self.new_text)
    }

    /// Whether this edit changes nothing (empty span, empty text).
    #[must_use]
    #[inline]
    pub fn is_noop(&self) -> bool {
        self.old_len_bytes() == 0 && self.new_text.is_empty()
    }

    /// The replaced span as a [`ByteRange`].
    ///
    /// Built by struct literal so an inverted edit (constructible
    /// via the pub fields) yields the inverted range instead of
    /// panicking on a debug assertion.
    #[must_use]
    #[inline]
    pub fn range(&self) -> ByteRange {
        ByteRange {
            start: self.start_byte,
            end: self.end_byte,
        }
    }

    /// Validates order and bounds against a pre-edit document length
    /// in bytes. Never panics; failures are `E_PARSE`.
    pub fn validate(&self, doc_len_bytes: u32) -> ScodeResult<()> {
        if self.start_byte > self.end_byte {
            return Err(inverted_err("byte edit", self.start_byte, self.end_byte));
        }
        if self.end_byte > doc_len_bytes {
            return Err(out_of_bounds_err("byte edit", self.end_byte, doc_len_bytes));
        }
        Ok(())
    }
}

/// Where a document change originated.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangeOrigin {
    /// Typed by the user in the Editor.
    #[default]
    UserTyping,
    /// Applied programmatically (formatter, LSP edit, extension, …).
    Programmatic,
    /// The file was reloaded from disk, replacing the whole buffer.
    ExternalReload,
    /// The mirror resynced from the Editor's whole value.
    Resync,
}

/// Inline-first list of [`TextEdit`]s: up to 2 edits without allocating.
pub type EditList = SmallVec<[TextEdit; 2]>;

/// Inline-first list of [`ByteEdit`]s: up to 2 edits without allocating.
pub type ByteEditList = SmallVec<[ByteEdit; 2]>;

/// Merges adjacent/contiguous [`TextEdit`]s in `edits`.
///
/// Two edits merge when the first is well-ordered, the second starts
/// exactly where the first ends (`prev.end_utf16 == next.start_utf16`)
/// and the second is well-ordered; the merged edit spans both and
/// concatenates their replacement texts. Overlapping or out-of-order
/// pairs are left untouched (use [`DocDelta::validate_edits`] to
/// reject them) — coalescing never reorders, drops, or panics.
/// Runs of three or more adjacent edits collapse into one.
pub fn coalesce_edits(edits: &mut EditList) {
    fn mergeable(prev: &TextEdit, next: &TextEdit) -> bool {
        prev.start_utf16 <= prev.end_utf16
            && next.start_utf16 <= next.end_utf16
            && prev.end_utf16 == next.start_utf16
    }
    if edits.len() < 2 || !edits.windows(2).any(|pair| mergeable(&pair[0], &pair[1])) {
        return;
    }
    // Write-index compaction in place: `write` slots hold finished
    // output, `read` walks the original run heads. Each run builds
    // at most one `String` (sized by its non-empty pieces), so text
    // is copied once per run rather than once per merge.
    let mut write = 0usize;
    let mut read = 0usize;
    while read < edits.len() {
        if write != read {
            edits.swap(write, read);
        }
        let mut run_end = read + 1;
        let mut end = edits[write].end_utf16;
        let mut nonempty_count = 0usize;
        let mut nonempty_len = 0usize;
        let mut first_nonempty: Option<usize> = None;
        if edits[write].start_utf16 <= edits[write].end_utf16 {
            if !edits[write].new_text.is_empty() {
                nonempty_count = 1;
                nonempty_len = edits[write].new_text.len();
                first_nonempty = Some(write);
            }
            while run_end < edits.len() {
                let next = &edits[run_end];
                if next.start_utf16 > next.end_utf16 || end != next.start_utf16 {
                    break;
                }
                end = next.end_utf16;
                if !next.new_text.is_empty() {
                    nonempty_count += 1;
                    nonempty_len = nonempty_len.saturating_add(next.new_text.len());
                    if first_nonempty.is_none() {
                        first_nonempty = Some(run_end);
                    }
                }
                run_end += 1;
            }
        }
        if run_end > read + 1 {
            let storage = |pos: usize| if pos == read { write } else { pos };
            edits[write].end_utf16 = end;
            if nonempty_count == 1 {
                if let Some(idx) = first_nonempty
                    && idx != write
                {
                    let text = edits[idx].new_text.clone();
                    edits[write].new_text = text;
                }
            } else if nonempty_count > 1 {
                let mut text = String::with_capacity(nonempty_len);
                for pos in read..run_end {
                    let piece = &edits[storage(pos)].new_text;
                    if !piece.is_empty() {
                        text.push_str(piece);
                    }
                }
                edits[write].new_text = Arc::from(text);
            }
        }
        write += 1;
        read = run_end;
    }
    edits.truncate(write);
}

/// `revision moved backwards ...` as `E_CONFLICT` (cold error path).
#[cold]
fn backwards_err(doc: DocId, from: Revision, to: Revision) -> ScodeError {
    ScodeError::conflict(format!(
        "revision moved backwards for {doc}: {from} -> {to}"
    ))
}

/// `revision did not advance ...` as `E_CONFLICT` (cold error path).
#[cold]
fn stuck_err(doc: DocId, from: Revision) -> ScodeError {
    ScodeError::conflict(format!("revision did not advance for {doc} at {from}"))
}

/// Inverted edit inside a delta, as `E_PARSE` (cold error path).
#[cold]
fn edit_inverted_err(index: usize, start: u32, end: u32) -> ScodeError {
    ScodeError::invalid_range(format!("edit {index}: start {start} > end {end}"))
}

/// Overlapping edit inside a delta, as `E_PARSE` (cold error path).
#[cold]
fn edit_overlap_err(index: usize, start: u32, prev_end: u32) -> ScodeError {
    ScodeError::invalid_range(format!(
        "edit {index}: start {start} overlaps previous end {prev_end} \
         (edits must be ascending and non-overlapping)"
    ))
}

/// One atomic mirror change: `from` → `to` revision with its edits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocDelta {
    /// Document this delta belongs to.
    pub doc: DocId,
    /// Revision before the change.
    pub from: Revision,
    /// Revision after the change (must advance; see
    /// [`validate_monotonic`](Self::validate_monotonic)).
    pub to: Revision,
    /// Where the change originated.
    pub origin: ChangeOrigin,
    /// Edits in pre-edit UTF-16 coordinates, ascending and
    /// non-overlapping (adjacent spans are allowed).
    pub edits: EditList,
    /// Full document length in UTF-16 code units after the change.
    pub full_len_utf16: u32,
}

impl DocDelta {
    /// Creates a delta from its parts.
    #[inline]
    pub fn new(
        doc: DocId,
        from: Revision,
        to: Revision,
        origin: ChangeOrigin,
        edits: EditList,
        full_len_utf16: u32,
    ) -> Self {
        Self {
            doc,
            from,
            to,
            origin,
            edits,
            full_len_utf16,
        }
    }

    /// Whether this delta changes nothing (no edits, or only no-ops).
    #[must_use]
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.edits.iter().all(TextEdit::is_noop)
    }

    /// The edits as a slice (inline SmallVec storage when short).
    #[must_use]
    #[inline]
    pub fn edits_slice(&self) -> &[TextEdit] {
        &self.edits
    }

    /// Checks revision monotonicity: `to` must not move backwards,
    /// and an effective change must advance the revision.
    ///
    /// An empty delta may keep `from == to`; a backwards or stuck
    /// revision on a real change is `E_CONFLICT`.
    pub fn validate_monotonic(&self) -> ScodeResult<()> {
        if self.to.as_u64() < self.from.as_u64() {
            return Err(backwards_err(self.doc, self.from, self.to));
        }
        if self.to == self.from && !self.is_empty() {
            return Err(stuck_err(self.doc, self.from));
        }
        Ok(())
    }

    /// Checks that every edit is ordered and that edits are in
    /// ascending, non-overlapping order (adjacent spans allowed).
    /// Failures are `E_PARSE`.
    pub fn validate_edits(&self) -> ScodeResult<()> {
        let mut prev_end: Option<u32> = None;
        for (index, edit) in self.edits.iter().enumerate() {
            if edit.start_utf16 > edit.end_utf16 {
                return Err(edit_inverted_err(index, edit.start_utf16, edit.end_utf16));
            }
            if let Some(end) = prev_end
                && edit.start_utf16 < end
            {
                return Err(edit_overlap_err(index, edit.start_utf16, end));
            }
            prev_end = Some(edit.end_utf16);
        }
        Ok(())
    }

    /// Merges adjacent edits in this delta; see [`coalesce_edits`].
    #[inline]
    pub fn coalesce(&mut self) {
        coalesce_edits(&mut self.edits);
    }

    /// Merges adjacent edits in `edits`; see the free [`coalesce_edits`].
    #[inline]
    pub fn coalesce_edits(edits: &mut EditList) {
        crate::edit::coalesce_edits(edits);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    fn delta(from: u64, to: u64, edits: EditList) -> DocDelta {
        DocDelta {
            doc: DocId(1),
            from: Revision(from),
            to: Revision(to),
            origin: ChangeOrigin::UserTyping,
            edits,
            full_len_utf16: 0,
        }
    }

    #[test]
    fn text_edit_constructors() {
        let ins = TextEdit::insert(5, "hi");
        assert_eq!((ins.start_utf16, ins.end_utf16), (5, 5));
        assert_eq!(&*ins.new_text, "hi");
        let del = TextEdit::delete(2, 5).unwrap();
        assert_eq!(del.new_text.len(), 0);
        let rep = TextEdit::replace(2, 5, "xyz").unwrap();
        assert_eq!(&*rep.new_text, "xyz");
        assert_eq!(TextEdit::delete(5, 2).unwrap_err().code, ErrorCode::Parse);
        assert_eq!(
            TextEdit::replace(5, 2, "x").unwrap_err().code,
            ErrorCode::Parse
        );
        assert_eq!(
            TextEdit::delete(u32::MAX, 0).unwrap_err().code,
            ErrorCode::Parse
        );
        // `String` and `Arc<str>` also convert.
        let owned = TextEdit::insert(0, String::from("owned"));
        assert_eq!(&*owned.new_text, "owned");
    }

    #[test]
    fn text_edit_lengths_ascii_cjk_and_emoji() {
        assert_eq!(TextEdit::insert(0, "hello").new_len_utf16(), 5);
        // CJK code points are one UTF-16 unit each.
        assert_eq!(
            TextEdit::insert(0, "\u{4e2d}\u{6587}\u{65e5}").new_len_utf16(),
            3
        );
        // Emoji outside the BMP are surrogate pairs: 2 units, 4 bytes.
        let crab = TextEdit::insert(0, "\u{1f980}");
        assert_eq!(crab.new_len_utf16(), 2);
        assert_eq!(crab.new_text.len(), 4);
        // Mixed: a(1) + CJK(1) + crab(2) + e-acute precomposed(1) = 5.
        assert_eq!(
            TextEdit::insert(0, "a\u{4e2d}\u{1f980}\u{e9}").new_len_utf16(),
            5
        );
        // Combining sequence: e + combining acute = 2 units.
        assert_eq!(TextEdit::insert(0, "e\u{301}").new_len_utf16(), 2);
        assert_eq!(TextEdit::replace(3, 10, "x").unwrap().old_len_utf16(), 7);
        assert_eq!(
            TextEdit {
                start_utf16: 9,
                end_utf16: 3,
                new_text: Arc::from("")
            }
            .old_len_utf16(),
            0
        );
    }

    #[test]
    fn text_edit_noop_range_and_validate() {
        assert!(TextEdit::insert(4, "").is_noop());
        assert!(TextEdit::delete(4, 4).unwrap().is_noop());
        assert!(!TextEdit::insert(4, "x").is_noop());
        assert!(!TextEdit::delete(4, 5).unwrap().is_noop());
        let edit = TextEdit::replace(2, 6, "y").unwrap();
        assert_eq!(edit.range(), Utf16Range { start: 2, end: 6 });
        assert!(edit.validate(6).is_ok());
        assert!(edit.validate(5).is_err());
        assert!(edit.validate(u32::MAX).is_ok());
        let inverted = TextEdit {
            start_utf16: 6,
            end_utf16: 2,
            new_text: Arc::from("y"),
        };
        assert_eq!(
            inverted.validate(u32::MAX).unwrap_err().code,
            ErrorCode::Parse
        );
        let at_max = TextEdit::insert(u32::MAX, "x");
        assert!(at_max.validate(u32::MAX).is_ok());
        assert!(at_max.validate(u32::MAX - 1).is_err());
    }

    #[test]
    fn byte_edit_mirrors_text_edit() {
        let ins = ByteEdit::insert(3, "\u{4e2d}");
        assert_eq!(ins.new_len_bytes(), 3);
        assert_eq!(ins.new_len_utf16(), 1);
        let crab = ByteEdit::replace(0, 4, "\u{1f980}").unwrap();
        assert_eq!(crab.old_len_bytes(), 4);
        assert_eq!(crab.new_len_bytes(), 4);
        assert_eq!(crab.new_len_utf16(), 2);
        assert_eq!(crab.range(), ByteRange { start: 0, end: 4 });
        assert!(crab.validate(4).is_ok());
        assert!(crab.validate(3).is_err());
        assert!(ByteEdit::insert(2, "").is_noop());
        assert_eq!(ByteEdit::delete(9, 1).unwrap_err().code, ErrorCode::Parse);
        assert_eq!(
            ByteEdit::replace(9, 1, "x").unwrap_err().code,
            ErrorCode::Parse
        );
    }

    #[test]
    fn range_on_inverted_edits_never_panics() {
        let text = TextEdit {
            start_utf16: 9,
            end_utf16: 3,
            new_text: Arc::from("x"),
        };
        assert_eq!(text.range(), Utf16Range { start: 9, end: 3 });
        assert_eq!(text.range().len(), 0);
        assert!(text.range().is_empty());
        assert!(!text.range().contains(5));
        let byte = ByteEdit {
            start_byte: 9,
            end_byte: 3,
            new_text: Arc::from("x"),
        };
        assert_eq!(byte.range(), ByteRange { start: 9, end: 3 });
        assert_eq!(byte.range().len(), 0);
        assert!(byte.range().is_empty());
        assert!(!byte.range().contains(5));
    }

    #[test]
    fn utf16_len_matches_std_on_long_and_boundary_strings() {
        let cases: Vec<String> = vec![
            "a".repeat(4096),
            "\u{4e2d}".repeat(1365),
            "\u{1f980}".repeat(1024),
            "a\u{4e2d}\u{1f980}\u{e9}".repeat(1000),
        ];
        for text in cases {
            let expected = u32::try_from(text.encode_utf16().count()).unwrap();
            assert_eq!(TextEdit::insert(0, text.clone()).new_len_utf16(), expected);
            assert_eq!(ByteEdit::insert(0, text).new_len_utf16(), expected);
        }
        // Sweep lengths so every chunk tail and alignment occurs.
        let pieces = ["a", "\u{4e2d}", "\u{1f980}", "\u{e9}", "b"];
        for n in 0..300usize {
            let mut text = String::new();
            for i in 0..n {
                text.push_str(pieces[i % pieces.len()]);
            }
            let expected = u32::try_from(text.encode_utf16().count()).unwrap();
            assert_eq!(TextEdit::insert(0, text).new_len_utf16(), expected);
        }
    }

    #[test]
    fn coalesce_handles_empty_pieces_and_mixed_runs() {
        // Empty pieces in a run contribute no text but advance the span.
        let mut edits: EditList = [
            TextEdit::insert(5, "a"),
            TextEdit::insert(5, ""),
            TextEdit::insert(5, "b"),
            TextEdit::delete(5, 8).unwrap(),
        ]
        .into_iter()
        .collect();
        coalesce_edits(&mut edits);
        assert_eq!(edits.len(), 1);
        assert_eq!((edits[0].start_utf16, edits[0].end_utf16), (5, 8));
        assert_eq!(&*edits[0].new_text, "ab");
        // A run whose only text is a later piece takes that piece.
        let mut edits: EditList = [
            TextEdit::delete(0, 2).unwrap(),
            TextEdit::insert(2, "x"),
            TextEdit::insert(2, ""),
        ]
        .into_iter()
        .collect();
        coalesce_edits(&mut edits);
        assert_eq!(edits.len(), 1);
        assert_eq!((edits[0].start_utf16, edits[0].end_utf16), (0, 2));
        assert_eq!(&*edits[0].new_text, "x");
        // A mergeable run after a disjoint/inverted head still merges.
        let mut edits: EditList = [
            TextEdit {
                start_utf16: 9,
                end_utf16: 3,
                new_text: Arc::from("bad"),
            },
            TextEdit::insert(5, "a"),
            TextEdit::insert(5, "b"),
        ]
        .into_iter()
        .collect();
        coalesce_edits(&mut edits);
        assert_eq!(edits.len(), 2);
        assert_eq!(&*edits[0].new_text, "bad");
        assert_eq!(&*edits[1].new_text, "ab");
    }

    #[test]
    fn coalesce_merges_adjacent_runs() {
        let mut edits: EditList = [
            TextEdit::insert(5, "a"),
            TextEdit::insert(5, "b"),
            TextEdit::replace(5, 8, "c").unwrap(),
            TextEdit::insert(20, "z"),
        ]
        .into_iter()
        .collect();
        coalesce_edits(&mut edits);
        assert_eq!(edits.len(), 2);
        assert_eq!((edits[0].start_utf16, edits[0].end_utf16), (5, 8));
        assert_eq!(&*edits[0].new_text, "abc");
        assert_eq!(&*edits[1].new_text, "z");
        // Associated-function spelling agrees.
        let mut more: EditList = [TextEdit::delete(0, 2).unwrap(), TextEdit::insert(2, "x")]
            .into_iter()
            .collect();
        DocDelta::coalesce_edits(&mut more);
        assert_eq!(more.len(), 1);
        assert_eq!(&*more[0].new_text, "x");
        assert_eq!((more[0].start_utf16, more[0].end_utf16), (0, 2));
    }

    #[test]
    fn coalesce_leaves_non_adjacent_overlapping_and_inverted_alone() {
        let disjoint: EditList = [TextEdit::insert(0, "a"), TextEdit::insert(3, "b")]
            .into_iter()
            .collect();
        let mut edits = disjoint.clone();
        coalesce_edits(&mut edits);
        assert_eq!(edits, disjoint);

        let overlapping: EditList = [
            TextEdit::replace(0, 5, "a").unwrap(),
            TextEdit::replace(3, 9, "b").unwrap(),
        ]
        .into_iter()
        .collect();
        let mut edits = overlapping.clone();
        coalesce_edits(&mut edits);
        assert_eq!(edits, overlapping);

        // Out-of-order pair is not merged across the disorder.
        let descending: EditList = [
            TextEdit::replace(10, 12, "a").unwrap(),
            TextEdit::replace(5, 7, "b").unwrap(),
        ]
        .into_iter()
        .collect();
        let mut edits = descending.clone();
        coalesce_edits(&mut edits);
        assert_eq!(edits, descending);

        // Empty and single lists are untouched and never panic.
        let mut empty: EditList = EditList::new();
        coalesce_edits(&mut empty);
        assert!(empty.is_empty());
        let mut single: EditList = [TextEdit::insert(u32::MAX, "x")].into_iter().collect();
        coalesce_edits(&mut single);
        assert_eq!(single.len(), 1);
    }

    #[test]
    fn delta_is_empty_and_edits_slice() {
        assert!(delta(1, 2, EditList::new()).is_empty());
        assert!(delta(1, 2, [TextEdit::insert(0, "")].into_iter().collect()).is_empty());
        let d = delta(1, 2, [TextEdit::insert(0, "x")].into_iter().collect());
        assert!(!d.is_empty());
        assert_eq!(d.edits_slice(), d.edits.as_slice());
        assert_eq!(d.edits_slice().len(), 1);
        assert!(!d.edits.is_empty());
    }

    #[test]
    fn delta_validate_monotonic_rules() {
        let real: EditList = [TextEdit::insert(0, "x")].into_iter().collect();
        assert!(delta(1, 2, real.clone()).validate_monotonic().is_ok());
        assert!(delta(1, 99, real.clone()).validate_monotonic().is_ok());
        assert!(delta(1, 1, EditList::new()).validate_monotonic().is_ok());
        let stuck = delta(1, 1, real.clone()).validate_monotonic().unwrap_err();
        assert_eq!(stuck.code, ErrorCode::Conflict);
        let backwards = delta(2, 1, real).validate_monotonic().unwrap_err();
        assert_eq!(backwards.code, ErrorCode::Conflict);
        // Backwards is rejected even with no edits.
        assert!(delta(2, 1, EditList::new()).validate_monotonic().is_err());
    }

    #[test]
    fn delta_validate_edits_rules() {
        let adjacent: EditList = [
            TextEdit::replace(0, 3, "a").unwrap(),
            TextEdit::replace(3, 5, "b").unwrap(),
        ]
        .into_iter()
        .collect();
        assert!(delta(0, 1, adjacent).validate_edits().is_ok());
        let overlapping: EditList = [
            TextEdit::replace(0, 4, "a").unwrap(),
            TextEdit::replace(3, 5, "b").unwrap(),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            delta(0, 1, overlapping).validate_edits().unwrap_err().code,
            ErrorCode::Parse
        );
        let inverted: EditList = [TextEdit {
            start_utf16: 4,
            end_utf16: 2,
            new_text: Arc::from(""),
        }]
        .into_iter()
        .collect();
        assert!(delta(0, 1, inverted).validate_edits().is_err());
        assert!(delta(0, 1, EditList::new()).validate_edits().is_ok());
    }

    #[test]
    fn delta_coalesce_method_and_smallvec_inline() {
        let mut d = delta(
            0,
            1,
            [TextEdit::insert(1, "a"), TextEdit::insert(1, "b")]
                .into_iter()
                .collect(),
        );
        // Two edits fit the inline capacity.
        assert_eq!(d.edits.capacity(), 2);
        d.coalesce();
        assert_eq!(d.edits.len(), 1);
        assert_eq!(&*d.edits[0].new_text, "ab");
        // Many edits spill to the heap but stay correct.
        let many: EditList = (0..10).map(|i| TextEdit::insert(i, "x")).collect();
        let d = delta(0, 1, many);
        assert_eq!(d.edits.len(), 10);
    }

    #[test]
    fn edits_and_delta_round_trip_through_json() {
        let d = delta(
            3,
            4,
            [TextEdit::replace(1, 2, "\u{1f980}").unwrap()]
                .into_iter()
                .collect(),
        );
        let json = serde_json::to_string(&d).unwrap();
        assert!(json.contains("\"full_len_utf16\":0"), "{json}");
        assert_eq!(serde_json::from_str::<DocDelta>(&json).unwrap(), d);
        let be = ByteEdit::insert(2, "hi");
        assert_eq!(
            serde_json::from_str::<ByteEdit>(&serde_json::to_string(&be).unwrap()).unwrap(),
            be
        );
    }
}
