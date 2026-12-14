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
//! enforcement of `SendWasSynced` (`sendOk => mirrorLen == editorLen`).

use std::collections::VecDeque;
use std::sync::Arc;

use ropey::Rope;
use scode_proto::{
    ByteEdit, ByteRange, ChangeOrigin, DocDelta, DocId, DocumentConfig, EolKind, LineCol,
    LineColByte, Revision, ScodeError, ScodeResult, TextEdit, Utf16Range,
};

use crate::coords;
use crate::diff::{self, DiffScratch};
use crate::hash;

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
/// yet been reconciled. The expected post-edit length/hash identify
/// the echo; exact content equality is still verified before an
/// echo hit is counted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingLocalEcho {
    /// Expected document length in bytes after the edit.
    pub expected_len_bytes: usize,
    /// Expected document length in UTF-16 code units after the edit.
    pub expected_len_utf16: u32,
    /// Expected content hash after the edit.
    pub expected_hash: u64,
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
    /// Content hash at snapshot time.
    pub content_hash: u64,
    /// Whether the text is all ASCII.
    pub is_ascii: bool,
    /// Number of exotic Unicode line-break chars in the text.
    pub exotic_breaks: usize,
    pub(crate) line_starts: Vec<u32>,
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
            coords::byte_to_line_col_with(&self.rope, self.is_ascii, &self.line_starts, byte_offset)
        }

        /// Converts `(line, column_utf16)` to a byte offset.
        pub fn line_col_to_byte(&self, pos: LineCol) -> ScodeResult<u32> {
            coords::line_col_to_byte_with(&self.rope, self.is_ascii, &self.line_starts, pos)
        }

        /// Converts a UTF-16 offset to `(line, column_utf16)`.
        pub fn utf16_to_line_col(&self, utf16_offset: u32) -> ScodeResult<LineCol> {
            coords::utf16_to_line_col_with(
                &self.rope,
                self.is_ascii,
                &self.line_starts,
                utf16_offset,
            )
        }

        /// Converts `(line, column_utf16)` to a UTF-16 offset.
        pub fn line_col_to_utf16(&self, pos: LineCol) -> ScodeResult<u32> {
            coords::line_col_to_utf16_with(&self.rope, self.is_ascii, &self.line_starts, pos)
        }

        /// Converts a byte offset to `(line, column_byte)`.
        pub fn byte_to_line_col_byte(&self, byte_offset: u32) -> ScodeResult<LineColByte> {
            coords::byte_to_line_col_byte_with(&self.rope, &self.line_starts, byte_offset)
        }

        /// Converts `(line, column_byte)` to a byte offset.
        pub fn line_col_byte_to_byte(&self, pos: LineColByte) -> ScodeResult<u32> {
            coords::line_col_byte_to_byte_with(&self.rope, &self.line_starts, pos)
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
                &self.line_starts,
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
                &self.line_starts,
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
                &self.line_starts,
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
                &self.line_starts,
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

fn slice_byte_range(rope: &Rope, start: u32, end: u32) -> ScodeResult<String> {
    if start > end {
        return Err(ScodeError::invalid_range(format!(
            "slice start {start} > end {end}"
        )));
    }
    coords::validate_byte(rope, start as usize)?;
    coords::validate_byte(rope, end as usize)?;
    Ok(rope.byte_slice(start as usize..end as usize).to_string())
}

impl DocSnapshot {
    /// The whole mirrored text.
    #[must_use]
    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// The line-start table (`\n` / `\r\n` / `\r` semantics).
    #[must_use]
    pub fn line_starts(&self) -> &[u32] {
        &self.line_starts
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
        slice_line_text(&self.rope, &self.line_starts, line)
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
    /// Fast content hash of the mirrored text.
    pub content_hash: u64,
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
    pub(crate) line_starts: Vec<u32>,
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
        let scan = coords::scan_rope(&rope);
        let mut doc = Self {
            doc_id,
            is_ascii: coords::rope_is_ascii(&rope),
            content_hash: hash::hash_rope(&rope),
            editor_len_utf16: hash::u32_saturating(rope.len_utf16_cu()),
            rope,
            rev: Revision::ZERO,
            saved_rev: Revision::ZERO,
            server_rev: Revision::ZERO,
            pending: false,
            exotic_breaks: scan.exotic_breaks,
            line_starts: scan.line_starts,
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
    #[must_use]
    pub fn line_starts(&self) -> &[u32] {
        &self.line_starts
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
        self.line_starts.len()
    }

    /// Whether the mirrored text is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rope.len_bytes() == 0
    }

    /// The whole mirrored text.
    #[must_use]
    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// Text of one mirrored line, without its line break.
    pub fn line_text(&self, line: u32) -> ScodeResult<String> {
        slice_line_text(&self.rope, &self.line_starts, line)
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

    fn refresh_metadata(&mut self) {
        let scan = coords::scan_rope(&self.rope);
        self.line_starts = scan.line_starts;
        self.exotic_breaks = scan.exotic_breaks;
        self.is_ascii = coords::rope_is_ascii(&self.rope);
        self.content_hash = hash::hash_rope(&self.rope);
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
    pub fn observe_pending(&mut self, editor_len_utf16: u32) {
        self.metrics.observe_calls += 1;
        self.pending = true;
        self.editor_len_utf16 = editor_len_utf16;
    }

    /// Finds and removes one pending-local entry matching the
    /// expected post-edit length/hash for `value`, or `None`.
    fn take_matching_echo(&mut self, value: &str) -> bool {
        if self.pending_local.is_empty() || value.len() != self.rope.len_bytes() {
            return false;
        }
        if coords::utf16_len_str(value) as u64 != u64::from(self.mirror_len_utf16()) {
            return false;
        }
        let value_hash = hash::hash_bytes(value.as_bytes());
        if value_hash != self.content_hash {
            return false;
        }
        let Some(position) = self.pending_local.iter().position(|echo| {
            echo.expected_len_bytes == value.len()
                && echo.expected_len_utf16 == self.mirror_len_utf16()
                && echo.expected_hash == value_hash
        }) else {
            return false;
        };
        // Exact equality guards the hash pre-filter.
        if !coords::rope_equals_str(&self.rope, value) {
            return false;
        }
        let _ = self.pending_local.remove(position);
        true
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

        if value.len() == self.rope.len_bytes() && coords::rope_equals_str(&self.rope, value) {
            self.pending = false;
            self.editor_len_utf16 = self.mirror_len_utf16();
            self.pending_local.clear();
            return Ok(None);
        }

        let result = diff::diff_ropes_with_line_starts(
            &self.rope,
            value,
            &self.config,
            &mut self.scratch,
            &self.line_starts,
        );
        self.note_diff_tier(&result);
        if result.byte_edits.is_empty() {
            self.pending = false;
            self.editor_len_utf16 = self.mirror_len_utf16();
            return Ok(None);
        }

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
        if !coords::rope_equals_str(&self.rope, value) {
            // The mirror must equal the Editor value after observe;
            // never leave it diverged because of a diff surprise.
            self.rope = Rope::from_str(value);
        }

        self.pending_local.clear();
        self.rev = self.rev.next();
        self.refresh_metadata();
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
        Ok(Some(delta))
    }

    /// Applies a programmatic edit batch (LSP `edit()`, formatter)
    /// in UTF-16 coordinates, records the expected post-edit
    /// length/hash so the ensuing Editor `onChange` echo reconciles
    /// without double-counting, and returns the delta. No-op edits
    /// are dropped; a batch of only no-ops returns an empty delta
    /// at the current revision. All edits are validated before the
    /// rope is touched.
    pub fn apply_local(&mut self, edits: &[TextEdit]) -> ScodeResult<DocDelta> {
        self.metrics.apply_local_calls += 1;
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
            return Ok(DocDelta {
                doc: self.doc_id,
                from,
                to: from,
                origin: ChangeOrigin::Programmatic,
                edits: kept_edits.into_iter().collect(),
                full_len_utf16: mirror_utf16,
            });
        }

        diff::apply_byte_edits_to_rope(&mut self.rope, &byte_edits)?;

        self.rev = self.rev.next();
        self.refresh_metadata();
        self.pending = false;
        self.editor_len_utf16 = self.mirror_len_utf16();

        let echo = PendingLocalEcho {
            expected_len_bytes: self.rope.len_bytes(),
            expected_len_utf16: self.mirror_len_utf16(),
            expected_hash: self.content_hash,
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
        Ok(delta)
    }

    /// `DocSync` `Drain`: brings the mirror into exact agreement
    /// with `value` (typically after [`observe_pending`]), clearing
    /// `pending` and advancing the revision when anything changed.
    /// Works whether or not `pending` was set.
    pub fn drain(&mut self, value: &str) -> ScodeResult<Option<DocDelta>> {
        if coords::rope_equals_str(&self.rope, value) {
            self.pending = false;
            self.editor_len_utf16 = self.mirror_len_utf16();
            self.pending_local.clear();
            return Ok(None);
        }
        let result = diff::diff_ropes_with_line_starts(
            &self.rope,
            value,
            &self.config,
            &mut self.scratch,
            &self.line_starts,
        );
        self.note_diff_tier(&result);
        let from = self.rev;
        diff::apply_byte_edits_to_rope(&mut self.rope, &result.byte_edits)?;
        if !coords::rope_equals_str(&self.rope, value) {
            self.rope = Rope::from_str(value);
        }
        self.pending_local.clear();
        self.rev = self.rev.next();
        self.refresh_metadata();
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
        Ok(Some(delta))
    }

    /// `DocSync` `Resync`: replaces the mirror with `value`
    /// wholesale, bumps the revision, clears `pending` and any
    /// queued echoes, and returns a full-replace delta.
    /// `resync_count` increments only for `ChangeOrigin::Resync`.
    pub fn resync(&mut self, value: &str, origin: ChangeOrigin) -> DocDelta {
        if origin == ChangeOrigin::Resync {
            self.metrics.resync_count += 1;
        }
        let from = self.rev;
        let old_len_utf16 = self.mirror_len_utf16();
        self.rope = Rope::from_str(value);
        self.pending_local.clear();
        self.rev = self.rev.next();
        self.refresh_metadata();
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
        if rev <= self.server_rev {
            return Ok(());
        }
        if self.pending || self.mirror_len_utf16() != self.editor_len_utf16 {
            return Err(ScodeError::conflict(
                "mark_sent while the mirror is not synced with the editor".to_string(),
            ));
        }
        self.server_rev = rev;
        self.metrics.send_count += 1;
        Ok(())
    }

    /// Cheap O(1)-rope snapshot of the current mirror state.
    #[must_use]
    pub fn snapshot(&self) -> DocSnapshot {
        DocSnapshot {
            doc_id: self.doc_id,
            rev: self.rev,
            rope: self.rope.clone(),
            len_bytes: self.rope.len_bytes(),
            len_chars: self.rope.len_chars(),
            len_utf16: self.mirror_len_utf16(),
            len_lines: self.line_starts.len(),
            content_hash: self.content_hash,
            is_ascii: self.is_ascii,
            exotic_breaks: self.exotic_breaks,
            line_starts: self.line_starts.clone(),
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
        assert_eq!(
            self.content_hash,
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
        assert_eq!(
            self.line_starts,
            coords::line_starts_for_rope(&self.rope),
            "line_starts table is inaccurate"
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
        }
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
