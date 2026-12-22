//! The shared-document abstraction of ADR-0013: ordered byte
//! batches, immutable revisioned snapshots, and the nsh-free
//! source/sink traits a document owner implements.

use crate::edit::ByteEdit;
use crate::error::{ScodeError, ScodeResult};
use crate::id::Revision;
use crate::position::LineColByte;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::fmt;
use std::sync::Arc;

/// One ordered change inside an [`EditBatch`]: replace
/// `[start_byte, end_byte_exclusive)` with `inserted` (UTF-8).
/// Changes apply in order, each against the result of the
/// preceding changes, so offsets are sequential, not base-relative.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByteChange {
    /// Start byte offset in the document as left by preceding changes.
    pub start_byte: u32,
    /// End byte offset (exclusive) in that same document.
    pub end_byte_exclusive: u32,
    /// Replacement UTF-8 text.
    pub inserted: Box<str>,
}

impl ByteChange {
    /// Creates a change, rejecting `start_byte > end` with `E_PARSE`.
    pub fn new(
        start_byte: u32,
        end_byte_exclusive: u32,
        inserted: impl Into<Box<str>>,
    ) -> ScodeResult<Self> {
        let change = Self {
            start_byte,
            end_byte_exclusive,
            inserted: inserted.into(),
        };
        change.validate()?;
        Ok(change)
    }

    /// Creates an insertion of `inserted` at `at_byte`.
    #[inline]
    pub fn insert(at_byte: u32, inserted: impl Into<Box<str>>) -> Self {
        Self {
            start_byte: at_byte,
            end_byte_exclusive: at_byte,
            inserted: inserted.into(),
        }
    }

    /// Creates a deletion of `[start_byte, end)`.
    ///
    /// Rejects `start_byte > end` with `E_PARSE`.
    #[inline]
    pub fn delete(start_byte: u32, end_byte_exclusive: u32) -> ScodeResult<Self> {
        Self::new(start_byte, end_byte_exclusive, "")
    }

    /// Creates a replacement of `[start_byte, end)` with `inserted`.
    ///
    /// Rejects `start_byte > end` with `E_PARSE`.
    #[inline]
    pub fn replace(
        start_byte: u32,
        end_byte_exclusive: u32,
        inserted: impl Into<Box<str>>,
    ) -> ScodeResult<Self> {
        Self::new(start_byte, end_byte_exclusive, inserted)
    }

    /// The replaced span length in bytes (`0` if inverted).
    #[must_use]
    #[inline]
    pub fn old_len_bytes(&self) -> u32 {
        self.end_byte_exclusive.saturating_sub(self.start_byte)
    }

    /// The inserted length in bytes, saturating at `u32::MAX`.
    #[must_use]
    #[inline]
    pub fn new_len_bytes(&self) -> u32 {
        u32::try_from(self.inserted.len()).unwrap_or(u32::MAX)
    }

    /// Whether this change does nothing (empty span, empty text).
    #[must_use]
    #[inline]
    pub fn is_noop(&self) -> bool {
        self.start_byte == self.end_byte_exclusive && self.inserted.is_empty()
    }

    /// Rejects `start_byte > end` with `E_PARSE`. Bounds and char
    /// boundaries depend on the receiving document and are checked
    /// by the [`DocumentSink`] against each preceding result.
    pub fn validate(&self) -> ScodeResult<()> {
        if self.start_byte > self.end_byte_exclusive {
            return Err(ScodeError::invalid_range(format!(
                "byte change start {} > end {}",
                self.start_byte, self.end_byte_exclusive
            )));
        }
        Ok(())
    }

    /// The same span as a base-relative [`ByteEdit`], for callers
    /// that apply one change at a time.
    #[must_use]
    pub fn to_byte_edit(&self) -> ByteEdit {
        ByteEdit {
            start_byte: self.start_byte,
            end_byte: self.end_byte_exclusive,
            new_text: Arc::from(&*self.inserted),
        }
    }
}

impl From<&ByteEdit> for ByteChange {
    fn from(edit: &ByteEdit) -> Self {
        Self {
            start_byte: edit.start_byte,
            end_byte_exclusive: edit.end_byte,
            inserted: Box::from(&*edit.new_text),
        }
    }
}

/// One accepted revision of a document, published to subscribers
/// and consumed by [`DocumentSink::edit`]. Revisions are raw
/// numbers so the batch crosses bridges as named fields, numbers
/// and strings only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditBatch {
    /// Owning document number.
    pub document_id: u64,
    /// Revision before this batch.
    pub base_revision: u64,
    /// Revision after this batch: exactly `base_revision + 1` for
    /// an effective batch, or `base_revision` for a no-op batch.
    pub new_revision: u64,
    /// Ordered changes, applied against each preceding result.
    pub changes: SmallVec<[ByteChange; 4]>,
}

impl EditBatch {
    /// Creates a batch and validates it (see [`validate`](Self::validate)).
    pub fn new(
        document_id: u64,
        base_revision: u64,
        new_revision: u64,
        changes: SmallVec<[ByteChange; 4]>,
    ) -> ScodeResult<Self> {
        let batch = Self {
            document_id,
            base_revision,
            new_revision,
            changes,
        };
        batch.validate()?;
        Ok(batch)
    }

    /// Whether every change is a no-op (including an empty list).
    #[must_use]
    pub fn is_noop(&self) -> bool {
        self.changes.iter().all(ByteChange::is_noop)
    }

    /// Checks change order and the revision step, independent of
    /// any document: malformed shapes are `E_PARSE`, revision
    /// violations are `E_CONFLICT`.
    pub fn validate(&self) -> ScodeResult<()> {
        for change in &self.changes {
            change.validate()?;
        }
        if self.new_revision < self.base_revision {
            return Err(ScodeError::conflict(format!(
                "edit batch revision moved backwards for document {}: {} -> {}",
                self.document_id, self.base_revision, self.new_revision
            )));
        }
        let expected = self.base_revision.checked_add(1);
        let step_ok = if self.is_noop() {
            self.new_revision == self.base_revision || Some(self.new_revision) == expected
        } else {
            Some(self.new_revision) == expected
        };
        if !step_ok {
            return Err(ScodeError::conflict(format!(
                "edit batch for document {} must advance {} by one revision, got {}",
                self.document_id, self.base_revision, self.new_revision
            )));
        }
        Ok(())
    }
}

/// The backing store of a [`TextSnapshot`]: an immutable,
/// revisioned view of one document version. Implementations hold
/// no reference to the live document, so a snapshot keeps its
/// version after later edits.
pub trait TextSnapshotBackend: Send + Sync {
    /// Owning document number.
    fn document_id(&self) -> u64;
    /// Revision of the snapshotted version.
    fn revision(&self) -> Revision;
    /// Document length in UTF-8 bytes.
    fn len_utf8(&self) -> usize;
    /// Document length in UTF-16 code units.
    fn len_utf16(&self) -> u32;
    /// Converts a byte offset; `E_PARSE` out of bounds or off a
    /// char boundary.
    fn byte_to_utf16(&self, offset: u32) -> ScodeResult<u32>;
    /// Converts a UTF-16 offset; `E_PARSE` out of bounds or
    /// splitting a surrogate pair.
    fn utf16_to_byte(&self, offset: u32) -> ScodeResult<u32>;
    /// Converts a byte offset to a 0-based `(line, column_byte)`
    /// with `\n` / `\r\n` / `\r` line semantics.
    fn line_col_byte(&self, offset: u32) -> ScodeResult<LineColByte>;
    /// The whole text. This materializes the full value and must
    /// never be called on a typing path; it is the explicit
    /// full-value fallback for consumers that need the string.
    fn text(&self) -> &str;
}

/// Cheap-to-clone immutable snapshot of one document version.
/// Cloning shares the backend; coordinate conversions allocate
/// nothing on success.
#[derive(Clone)]
pub struct TextSnapshot {
    inner: Arc<dyn TextSnapshotBackend>,
}

impl TextSnapshot {
    /// Wraps a backend in a shared snapshot.
    #[must_use]
    pub fn new(backend: impl TextSnapshotBackend + 'static) -> Self {
        Self {
            inner: Arc::new(backend),
        }
    }

    /// Wraps an already-shared backend, for sources that cache one
    /// backend per revision and hand out clones.
    #[must_use]
    pub fn from_arc(inner: Arc<dyn TextSnapshotBackend>) -> Self {
        Self { inner }
    }

    /// Owning document number.
    #[must_use]
    #[inline]
    pub fn document_id(&self) -> u64 {
        self.inner.document_id()
    }

    /// Revision of the snapshotted version.
    #[must_use]
    #[inline]
    pub fn revision(&self) -> Revision {
        self.inner.revision()
    }

    /// Document length in UTF-8 bytes.
    #[must_use]
    #[inline]
    pub fn len_utf8(&self) -> usize {
        self.inner.len_utf8()
    }

    /// Document length in UTF-8 bytes.
    #[must_use]
    #[inline]
    pub fn len_bytes(&self) -> usize {
        self.inner.len_utf8()
    }

    /// Document length in UTF-16 code units.
    #[must_use]
    #[inline]
    pub fn len_utf16(&self) -> u32 {
        self.inner.len_utf16()
    }

    /// Converts a byte offset to UTF-16.
    pub fn byte_to_utf16(&self, offset: u32) -> ScodeResult<u32> {
        self.inner.byte_to_utf16(offset)
    }

    /// Converts a UTF-16 offset to bytes.
    pub fn utf16_to_byte(&self, offset: u32) -> ScodeResult<u32> {
        self.inner.utf16_to_byte(offset)
    }

    /// Converts a byte offset to `(line, column_byte)`.
    pub fn line_col_byte(&self, offset: u32) -> ScodeResult<LineColByte> {
        self.inner.line_col_byte(offset)
    }

    /// Converts a byte offset to `(line, column_byte)`.
    pub fn byte_to_line_col_byte(&self, offset: u32) -> ScodeResult<LineColByte> {
        self.inner.line_col_byte(offset)
    }

    /// The whole text, materialized once per backend. Explicit
    /// full-value fallback only: never call this on a typing path.
    #[must_use]
    pub fn text(&self) -> &str {
        self.inner.text()
    }
}

impl fmt::Debug for TextSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextSnapshot")
            .field("document_id", &self.document_id())
            .field("revision", &self.revision())
            .field("len_utf8", &self.len_utf8())
            .field("len_utf16", &self.len_utf16())
            .finish()
    }
}

/// Handle for one registered [`EditBatch`] callback. Dropping it
/// unsubscribes; the callback then never fires again.
pub struct Subscription {
    unsubscribe: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl Subscription {
    /// Creates a subscription whose unsubscribe action runs on
    /// drop or on [`unsubscribe`](Self::unsubscribe), exactly once.
    #[must_use]
    pub fn new(unsubscribe: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self {
            unsubscribe: Some(Box::new(unsubscribe)),
        }
    }

    /// Unsubscribes now; dropping afterwards does nothing.
    pub fn unsubscribe(mut self) {
        if let Some(unsubscribe) = self.unsubscribe.take() {
            unsubscribe();
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(unsubscribe) = self.unsubscribe.take() {
            unsubscribe();
        }
    }
}

impl fmt::Debug for Subscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Subscription").finish_non_exhaustive()
    }
}

/// The read side of a shared document (ADR-0013): identity,
/// revision, immutable snapshots and batch subscription.
pub trait DocumentSource: Send + Sync {
    /// Owning document number (the `document_id` of its batches).
    fn id(&self) -> u64;
    /// Current revision.
    fn revision(&self) -> Revision;
    /// Immutable snapshot of the current version. Cheap: sources
    /// hand out a cached backend per revision.
    fn snapshot(&self) -> TextSnapshot;
    /// Registers a callback fired once per accepted revision,
    /// after the edit is applied. The returned [`Subscription`]
    /// unsubscribes on drop.
    fn subscribe(&self, callback: Box<dyn Fn(&EditBatch) + Send + Sync>) -> Subscription;
    /// Whether the current revision differs from the saved one.
    fn is_dirty(&self) -> bool;
    /// Revision as of the last save.
    fn saved_revision(&self) -> Revision;
    /// Records `rev` as the saved revision. The default keeps the
    /// source's existing saved state, for owners that track saves
    /// outside this trait; sources that own saved state override it.
    fn note_saved(&self, _rev: Revision) {}
}

/// The edit side of a shared document: apply one batch.
pub trait DocumentSink {
    /// Validates the whole batch (document, base revision,
    /// sequential bounds and char boundaries) before mutating:
    /// a rejected batch leaves text and revision untouched.
    /// An accepted batch advances the revision to
    /// `batch.new_revision` and publishes it to subscribers.
    fn edit(&mut self, batch: EditBatch) -> ScodeResult<()>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct StubBackend {
        text: Arc<str>,
        revision: Revision,
    }

    impl StubBackend {
        fn points(&self) -> Vec<(u32, u32)> {
            let mut points = vec![(0u32, 0u32)];
            let mut byte = 0u32;
            let mut utf16 = 0u32;
            for ch in self.text.chars() {
                byte += ch.len_utf8() as u32;
                utf16 += ch.len_utf16() as u32;
                points.push((byte, utf16));
            }
            points
        }
    }

    impl TextSnapshotBackend for StubBackend {
        fn document_id(&self) -> u64 {
            42
        }

        fn revision(&self) -> Revision {
            self.revision
        }

        fn len_utf8(&self) -> usize {
            self.text.len()
        }

        fn len_utf16(&self) -> u32 {
            self.text.encode_utf16().count() as u32
        }

        fn byte_to_utf16(&self, offset: u32) -> ScodeResult<u32> {
            self.points()
                .iter()
                .find(|&&(byte, _)| byte == offset)
                .map(|&(_, utf16)| utf16)
                .ok_or_else(|| ScodeError::out_of_bounds(format!("byte offset {offset}")))
        }

        fn utf16_to_byte(&self, offset: u32) -> ScodeResult<u32> {
            self.points()
                .iter()
                .find(|&&(_, utf16)| utf16 == offset)
                .map(|&(byte, _)| byte)
                .ok_or_else(|| ScodeError::out_of_bounds(format!("utf16 offset {offset}")))
        }

        fn line_col_byte(&self, offset: u32) -> ScodeResult<LineColByte> {
            if self.points().iter().all(|&(byte, _)| byte != offset) {
                return Err(ScodeError::out_of_bounds(format!("byte offset {offset}")));
            }
            let mut line = 0u32;
            let mut start = 0u32;
            let mut pos = 0u32;
            let mut chars = self.text.chars().peekable();
            while let Some(ch) = chars.next() {
                let next = pos + ch.len_utf8() as u32;
                if ch == '\r' {
                    let after = if chars.peek() == Some(&'\n') {
                        next + 1
                    } else {
                        next
                    };
                    if offset >= after {
                        line += 1;
                        start = after;
                    }
                    pos = after;
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                } else if ch == '\n' {
                    if offset >= next {
                        line += 1;
                        start = next;
                    }
                    pos = next;
                } else {
                    pos = next;
                }
            }
            let _ = pos;
            Ok(LineColByte {
                line,
                column_byte: offset - start,
            })
        }

        fn text(&self) -> &str {
            &self.text
        }
    }

    fn batch(base: u64, new: u64, changes: Vec<ByteChange>) -> EditBatch {
        EditBatch {
            document_id: 42,
            base_revision: base,
            new_revision: new,
            changes: changes.into_iter().collect(),
        }
    }

    #[test]
    fn byte_change_constructors_validate_order() {
        let ins = ByteChange::insert(3, "x");
        assert_eq!((ins.start_byte, ins.end_byte_exclusive), (3, 3));
        assert!(!ins.is_noop());
        assert!(ByteChange::insert(3, "").is_noop());
        assert_eq!(ByteChange::delete(1, 4).unwrap().old_len_bytes(), 3);
        assert_eq!(
            ByteChange::replace(5, 2, "x").unwrap_err().code,
            ErrorCode::Parse
        );
        assert_eq!(ByteChange::delete(9, 1).unwrap_err().code, ErrorCode::Parse);
        let crab = ByteChange::replace(0, 4, "\u{1f980}").unwrap();
        assert_eq!(crab.new_len_bytes(), 4);
        assert_eq!(crab.to_byte_edit().new_text.as_ref(), "\u{1f980}");
        assert_eq!(ByteChange::from(&crab.to_byte_edit()), crab);
    }

    #[test]
    fn edit_batch_validate_revision_rules() {
        let effective = vec![ByteChange::insert(0, "x")];
        assert!(batch(0, 1, effective.clone()).validate().is_ok());
        assert_eq!(
            batch(0, 0, effective.clone()).validate().unwrap_err().code,
            ErrorCode::Conflict
        );
        assert_eq!(
            batch(0, 2, effective.clone()).validate().unwrap_err().code,
            ErrorCode::Conflict
        );
        assert_eq!(
            batch(2, 1, effective).validate().unwrap_err().code,
            ErrorCode::Conflict
        );
        assert!(batch(3, 3, vec![]).validate().is_ok());
        assert!(
            batch(3, 3, vec![ByteChange::insert(1, "")])
                .validate()
                .is_ok()
        );
        assert!(batch(3, 4, vec![]).validate().is_ok());
        assert!(batch(3, 5, vec![]).validate().is_err());
        let inverted = EditBatch {
            document_id: 1,
            base_revision: 0,
            new_revision: 1,
            changes: [ByteChange {
                start_byte: 4,
                end_byte_exclusive: 2,
                inserted: Box::from("x"),
            }]
            .into_iter()
            .collect(),
        };
        assert_eq!(inverted.validate().unwrap_err().code, ErrorCode::Parse);
        assert_eq!(
            EditBatch::new(1, 0, 1, [ByteChange::insert(0, "x")].into_iter().collect())
                .unwrap()
                .new_revision,
            1
        );
    }

    #[test]
    fn edit_batch_round_trips_through_json_with_named_fields() {
        let value = batch(
            2,
            3,
            vec![
                ByteChange::insert(0, "\u{4e2d}"),
                ByteChange::replace(4, 6, "x").unwrap(),
            ],
        );
        let json = serde_json::to_string(&value).unwrap();
        for field in [
            "\"document_id\":42",
            "\"base_revision\":2",
            "\"new_revision\":3",
            "\"changes\"",
            "\"start_byte\":0",
            "\"end_byte_exclusive\":6",
            "\"inserted\"",
        ] {
            assert!(json.contains(field), "{field} missing from {json}");
        }
        assert_eq!(serde_json::from_str::<EditBatch>(&json).unwrap(), value);
    }

    #[test]
    fn text_snapshot_delegates_to_backend() {
        let snap = TextSnapshot::new(StubBackend {
            text: Arc::from("a\u{e9}\r\n\u{1f980}"),
            revision: Revision(9),
        });
        let cloned = snap.clone();
        assert_eq!(snap.document_id(), 42);
        assert_eq!(snap.revision(), Revision(9));
        assert_eq!(snap.len_utf8(), 9);
        assert_eq!(snap.len_utf16(), 6);
        assert_eq!(snap.len_bytes(), 9);
        assert_eq!(snap.text(), "a\u{e9}\r\n\u{1f980}");
        assert_eq!(cloned.text(), snap.text());
        assert_eq!(snap.byte_to_utf16(3).unwrap(), 2);
        assert_eq!(snap.utf16_to_byte(2).unwrap(), 3);
        assert_eq!(snap.utf16_to_byte(4).unwrap(), 5);
        assert_eq!(
            snap.line_col_byte(5).unwrap(),
            LineColByte {
                line: 1,
                column_byte: 0
            }
        );
        assert_eq!(
            snap.byte_to_line_col_byte(3).unwrap(),
            LineColByte {
                line: 0,
                column_byte: 3
            }
        );
        assert_eq!(snap.byte_to_utf16(2).unwrap_err().code, ErrorCode::Parse);
        assert_eq!(snap.utf16_to_byte(5).unwrap_err().code, ErrorCode::Parse);
        assert!(format!("{:?}", snap).contains("TextSnapshot"));
    }

    #[test]
    fn subscription_unsubscribes_exactly_once() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let sub = Subscription::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        sub.unsubscribe();
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let counter = Arc::clone(&calls);
        let sub = Subscription::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        drop(sub);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
