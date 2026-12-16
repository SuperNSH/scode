use crate::SharedSink;
use scode_doc::ShadowDoc;
use scode_proto::{
    ByteChange, DocId, DocumentSink, DocumentSource, EditBatch, ErrorCode, Revision, ScodeError,
    ScodeResult, Subscription, TextEdit, TextSnapshot,
};
use std::sync::{Arc, Mutex};

/// A `ShadowDoc`-backed shared document for tests and benches: one
/// mirror behind `Arc<Mutex<_>>`, implementing both sides of the
/// ADR-0013 abstraction. Typing helpers publish batches exactly
/// like an editor mutation site.
pub struct ShadowFakeDocument {
    inner: Arc<Mutex<ShadowDoc>>,
}

impl Clone for ShadowFakeDocument {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl ShadowFakeDocument {
    /// Creates a fake shared document holding `text` at revision zero.
    #[must_use]
    pub fn new(doc_id: DocId, text: &str) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ShadowDoc::new(doc_id, text))),
        }
    }

    /// The current full text (explicit read for tests).
    #[must_use]
    pub fn text(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .text()
    }

    /// Inserts `text` at a UTF-16 offset, publishing one batch.
    pub fn insert_utf16(&self, at_utf16: u32, text: &str) -> ScodeResult<()> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.apply_local(&[TextEdit::insert(at_utf16, text)])?;
        Ok(())
    }

    /// Deletes `len_utf16` units at a UTF-16 offset, publishing one batch.
    pub fn delete_utf16(&self, at_utf16: u32, len_utf16: u32) -> ScodeResult<()> {
        let edit = TextEdit::delete(at_utf16, at_utf16.saturating_add(len_utf16))?;
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.apply_local(&[edit])?;
        Ok(())
    }
}

impl DocumentSource for ShadowFakeDocument {
    fn id(&self) -> u64 {
        u64::from(
            self.inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .doc_id
                .as_u32(),
        )
    }

    fn revision(&self) -> Revision {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .rev
    }

    fn snapshot(&self) -> TextSnapshot {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        <ShadowDoc as DocumentSource>::snapshot(&*guard)
    }

    fn subscribe(&self, callback: Box<dyn Fn(&EditBatch) + Send + Sync>) -> Subscription {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .subscribe(callback)
    }

    fn is_dirty(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_dirty()
    }

    fn saved_revision(&self) -> Revision {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .saved_rev
    }

    fn note_saved(&self, rev: Revision) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ShadowDoc::mark_saved(&mut guard, rev);
    }
}

impl DocumentSink for ShadowFakeDocument {
    fn edit(&mut self, batch: EditBatch) -> ScodeResult<()> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        <ShadowDoc as DocumentSink>::edit(&mut *guard, batch)
    }
}

/// Builds a source/sink pair over one [`ShadowFakeDocument`].
#[must_use]
pub fn shadow_fake_pair(doc_id: DocId, text: &str) -> (Arc<dyn DocumentSource>, SharedSink) {
    let fake = ShadowFakeDocument::new(doc_id, text);
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let sink: SharedSink = Arc::new(Mutex::new(fake));
    (source, sink)
}

fn conformance_err(message: String) -> ScodeError {
    ScodeError::new(
        ErrorCode::Internal,
        format!("document source conformance: {message}"),
    )
}

fn naive_points(text: &str) -> Vec<(u32, u32)> {
    let mut points = vec![(0u32, 0u32)];
    let mut byte = 0u32;
    let mut utf16 = 0u32;
    for ch in text.chars() {
        byte += ch.len_utf8() as u32;
        utf16 += ch.len_utf16() as u32;
        points.push((byte, utf16));
    }
    points
}

fn naive_line_col_byte(text: &str, byte: u32) -> (u32, u32) {
    let mut starts: Vec<u32> = vec![0];
    let mut chars = text.chars().peekable();
    let mut pos = 0u32;
    while let Some(ch) = chars.next() {
        pos += ch.len_utf8() as u32;
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                pos += 1;
                chars.next();
            }
            starts.push(pos);
        } else if ch == '\n' {
            starts.push(pos);
        }
    }
    let line = starts.iter().rposition(|&start| start <= byte).unwrap_or(0) as u32;
    (line, byte - starts[line as usize])
}

fn apply_changes_naive(text: &str, changes: &[ByteChange]) -> String {
    let mut result = text.to_string();
    for change in changes {
        result.replace_range(
            change.start_byte as usize..change.end_byte_exclusive as usize,
            &change.inserted,
        );
    }
    result
}

fn sink_edit(sink: &SharedSink, batch: EditBatch) -> ScodeResult<()> {
    let mut guard = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.edit(batch)
}

/// Runs the shared-document conformance checks every
/// `DocumentSource`/`DocumentSink` implementation must pass:
/// snapshot conversions on CJK/emoji/CRLF text, contiguous batch
/// revisions, sink validate-before-mutate, and dirty/saved
/// semantics. `factory` builds a fresh source/sink pair per text.
pub fn document_source_conformance<F>(mut factory: F) -> ScodeResult<()>
where
    F: FnMut(&str) -> ScodeResult<(Arc<dyn DocumentSource>, SharedSink)>,
{
    let texts = [
        "",
        "hello\nworld\n",
        "aé中🦀b\nsecond\r\nthird\rfourth\n",
        "\r\n",
        "no-newline é🦀",
    ];
    for text in texts {
        let (source, _sink) = factory(text)?;
        let snapshot = source.snapshot();
        if snapshot.document_id() != source.id() {
            return Err(conformance_err(format!(
                "snapshot document {} != source id {}",
                snapshot.document_id(),
                source.id()
            )));
        }
        if snapshot.revision() != source.revision() {
            return Err(conformance_err(format!(
                "snapshot revision {} != source revision {}",
                snapshot.revision(),
                source.revision()
            )));
        }
        if snapshot.len_utf8() != text.len() {
            return Err(conformance_err(format!(
                "len_utf8 {} != {} for {text:?}",
                snapshot.len_utf8(),
                text.len()
            )));
        }
        let expected_utf16 = text.encode_utf16().count() as u32;
        if snapshot.len_utf16() != expected_utf16 {
            return Err(conformance_err(format!(
                "len_utf16 {} != {expected_utf16} for {text:?}",
                snapshot.len_utf16()
            )));
        }
        for (byte, utf16) in naive_points(text) {
            if snapshot.byte_to_utf16(byte)? != utf16 {
                return Err(conformance_err(format!(
                    "byte_to_utf16({byte}) != {utf16} for {text:?}"
                )));
            }
            if snapshot.utf16_to_byte(utf16)? != byte {
                return Err(conformance_err(format!(
                    "utf16_to_byte({utf16}) != {byte} for {text:?}"
                )));
            }
            let (line, column_byte) = naive_line_col_byte(text, byte);
            let converted = snapshot.line_col_byte(byte)?;
            if converted.line != line || converted.column_byte != column_byte {
                return Err(conformance_err(format!(
                    "line_col_byte({byte}) = ({}, {}) != ({line}, {column_byte}) for {text:?}",
                    converted.line, converted.column_byte
                )));
            }
        }
        if snapshot.byte_to_utf16(text.len() as u32 + 1).is_ok() {
            return Err(conformance_err(format!(
                "byte_to_utf16 beyond end accepted for {text:?}"
            )));
        }
        for (index, ch) in text.char_indices() {
            if ch.len_utf8() > 1 && snapshot.byte_to_utf16(index as u32 + 1).is_ok() {
                return Err(conformance_err(format!(
                    "mid-char byte accepted for {text:?}"
                )));
            }
            if ch.len_utf16() > 1 {
                let utf16_before: u32 = text[..index].encode_utf16().count() as u32;
                if snapshot.utf16_to_byte(utf16_before + 1).is_ok() {
                    return Err(conformance_err(format!(
                        "surrogate-splitting utf16 accepted for {text:?}"
                    )));
                }
            }
        }
    }

    let initial = "hello\nwörld\n";
    let (source, sink) = factory(initial)?;
    let rev0 = source.revision();
    if source.is_dirty() || source.saved_revision() != rev0 {
        return Err(conformance_err(format!(
            "fresh source dirty={} saved={} rev={rev0}",
            source.is_dirty(),
            source.saved_revision()
        )));
    }
    let snapshot_before = source.snapshot();
    let received: Arc<Mutex<Vec<EditBatch>>> = Arc::new(Mutex::new(Vec::new()));
    let received_callback = Arc::clone(&received);
    let subscription = source.subscribe(Box::new(move |batch: &EditBatch| {
        received_callback
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(batch.clone());
    }));
    let mut expected_text = initial.to_string();

    let first_changes = vec![ByteChange::insert(5, "X")];
    let first = EditBatch {
        document_id: source.id(),
        base_revision: rev0.as_u64(),
        new_revision: rev0.as_u64() + 1,
        changes: first_changes.iter().cloned().collect(),
    };
    sink_edit(&sink, first)?;
    expected_text = apply_changes_naive(&expected_text, &first_changes);
    if source.snapshot().text() != expected_text {
        return Err(conformance_err(format!(
            "text after first edit {} != {expected_text}",
            source.snapshot().text()
        )));
    }
    if !source.is_dirty() {
        return Err(conformance_err("source clean after edit".to_string()));
    }
    let rev1 = source.revision();
    let second_changes = vec![
        ByteChange::insert(0, "AA"),
        ByteChange::replace(9, 10, "Z")?,
    ];
    let second = EditBatch {
        document_id: source.id(),
        base_revision: rev1.as_u64(),
        new_revision: rev1.as_u64() + 1,
        changes: second_changes.iter().cloned().collect(),
    };
    sink_edit(&sink, second)?;
    expected_text = apply_changes_naive(&expected_text, &second_changes);
    if source.snapshot().text() != expected_text {
        return Err(conformance_err(format!(
            "text after second edit {} != {expected_text}",
            source.snapshot().text()
        )));
    }

    let rejected: Vec<EditBatch> = vec![
        EditBatch {
            document_id: source.id() + 999,
            base_revision: source.revision().as_u64(),
            new_revision: source.revision().as_u64() + 1,
            changes: vec![ByteChange::insert(0, "q")].into_iter().collect(),
        },
        EditBatch {
            document_id: source.id(),
            base_revision: source.revision().as_u64() + 5,
            new_revision: source.revision().as_u64() + 6,
            changes: vec![ByteChange::insert(0, "q")].into_iter().collect(),
        },
        EditBatch {
            document_id: source.id(),
            base_revision: source.revision().as_u64(),
            new_revision: source.revision().as_u64() + 2,
            changes: vec![ByteChange::insert(0, "q")].into_iter().collect(),
        },
        EditBatch {
            document_id: source.id(),
            base_revision: source.revision().as_u64(),
            new_revision: source.revision().as_u64() + 1,
            changes: vec![ByteChange::insert(10_000, "q")].into_iter().collect(),
        },
        EditBatch {
            document_id: source.id(),
            base_revision: source.revision().as_u64(),
            new_revision: source.revision().as_u64() + 1,
            changes: vec![ByteChange {
                start_byte: 5,
                end_byte_exclusive: 3,
                inserted: Box::from("q"),
            }]
            .into_iter()
            .collect(),
        },
    ];
    for batch in rejected {
        let text_before = source.snapshot().text().to_string();
        let rev_before = source.revision();
        if sink_edit(&sink, batch).is_ok() {
            return Err(conformance_err(format!(
                "invalid batch accepted: text now {}",
                source.snapshot().text()
            )));
        }
        if source.snapshot().text() != text_before || source.revision() != rev_before {
            return Err(conformance_err(
                "rejected batch mutated the document".to_string(),
            ));
        }
    }

    {
        let guard = received
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.len() != 2 {
            return Err(conformance_err(format!(
                "expected 2 published batches, got {}",
                guard.len()
            )));
        }
        let mut expected_base = rev0.as_u64();
        for batch in guard.iter() {
            if batch.document_id != source.id()
                || batch.base_revision != expected_base
                || batch.new_revision != expected_base + 1
            {
                return Err(conformance_err(format!(
                    "non-contiguous batch {batch:?} at base {expected_base}"
                )));
            }
            expected_base = batch.new_revision;
        }
    }
    if snapshot_before.text() != initial || snapshot_before.revision() != rev0 {
        return Err(conformance_err(
            "pre-edit snapshot changed after edits".to_string(),
        ));
    }
    source.note_saved(source.revision());
    if source.is_dirty() || source.saved_revision() != source.revision() {
        return Err(conformance_err(format!(
            "note_saved did not clear dirty: dirty={} saved={} rev={}",
            source.is_dirty(),
            source.saved_revision(),
            source.revision()
        )));
    }
    let received_len = received
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .len();
    drop(subscription);
    let third = EditBatch {
        document_id: source.id(),
        base_revision: source.revision().as_u64(),
        new_revision: source.revision().as_u64() + 1,
        changes: vec![ByteChange::insert(0, "t")].into_iter().collect(),
    };
    sink_edit(&sink, third)?;
    let after_len = received
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .len();
    if after_len != received_len {
        return Err(conformance_err(
            "unsubscribed callback still fired".to_string(),
        ));
    }
    Ok(())
}
