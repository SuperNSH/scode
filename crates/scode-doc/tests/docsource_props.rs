use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;
use std::sync::{Arc, Mutex};

use proptest::prelude::*;
use scode_doc::{
    ShadowDoc, apply_edits_to_string, byte_to_line_col_byte, byte_to_utf16, utf16_to_byte,
};
use scode_proto::{
    ByteChange, DocId, DocumentSink, DocumentSource, EditBatch, ErrorCode, Revision, TextEdit,
};

thread_local! {
    static ALLOC_MEASURING: Cell<bool> = const { Cell::new(false) };
    static ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
    static ALLOC_BYTES: Cell<usize> = const { Cell::new(0) };
}

struct CountingAllocator;

fn alloc_measuring() -> bool {
    ALLOC_MEASURING.try_with(|c| c.get()).unwrap_or(false)
}

fn record_counted_alloc(size: usize) {
    if alloc_measuring() {
        let _ = ALLOC_COUNT.try_with(|c| c.set(c.get() + 1));
        let _ = ALLOC_BYTES.try_with(|c| c.set(c.get() + size));
    }
}

fn counted_alloc_snapshot() -> (usize, usize) {
    (
        ALLOC_COUNT.try_with(|c| c.get()).unwrap_or(0),
        ALLOC_BYTES.try_with(|c| c.get()).unwrap_or(0),
    )
}

fn set_alloc_measuring(on: bool) {
    let _ = ALLOC_MEASURING.try_with(|c| c.set(on));
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_counted_alloc(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() && new_size > layout.size() {
            record_counted_alloc(new_size - layout.size());
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL_ALLOCATOR: CountingAllocator = CountingAllocator;

fn naive_utf16_len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

fn char_points(s: &str) -> Vec<(u32, u32)> {
    let mut points: Vec<(u32, u32)> = vec![(0, 0)];
    let mut byte = 0u32;
    let mut utf16 = 0u32;
    for ch in s.chars() {
        byte += ch.len_utf8() as u32;
        utf16 += ch.len_utf16() as u32;
        points.push((byte, utf16));
    }
    points
}

fn naive_line_col_byte(s: &str, byte: u32) -> (u32, u32) {
    let points = char_points(s);
    let mut starts: Vec<u32> = vec![0];
    let mut chars = s.chars().peekable();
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
    let _ = points;
    (line, byte - starts[line as usize])
}

fn text_strategy() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            4 => Just('a'),
            2 => Just('b'),
            2 => Just(' '),
            3 => Just('\n'),
            2 => Just('\r'),
            1 => Just('\t'),
            1 => Just('é'),
            2 => Just('\u{4e2d}'),
            1 => Just('\u{6587}'),
            2 => Just('\u{1f980}'),
            1 => Just('\u{b}'),
            1 => Just('\u{c}'),
            1 => Just('\u{85}'),
            1 => Just('\u{2028}'),
            1 => Just('\u{2029}'),
            2 => Just('x'),
        ],
        0..28,
    )
    .prop_map(|chars| chars.into_iter().collect())
}

fn insert_strategy() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            3 => Just('a'),
            2 => Just('\n'),
            1 => Just('\r'),
            2 => Just('\u{4e2d}'),
            2 => Just('\u{1f980}'),
            1 => Just('é'),
            1 => Just('x'),
        ],
        1..7,
    )
    .prop_map(|chars| chars.into_iter().collect())
}

fn op_range(model: &str, start_pick: usize, len_pick: usize) -> (u32, u32, u32, u32) {
    let points = char_points(model);
    let count = points.len() - 1;
    let start_char = if count == 0 {
        0
    } else {
        start_pick % (count + 1)
    };
    let max_len = count - start_char.min(count);
    let take = if max_len == 0 {
        0
    } else {
        len_pick % (max_len + 1)
    };
    let (start_byte, start_utf16) = points[start_char];
    let (end_byte, end_utf16) = points[start_char + take];
    (start_byte, end_byte, start_utf16, end_utf16)
}

fn apply_op_to_model(model: &mut String, start_byte: u32, end_byte: u32, inserted: &str) {
    model.replace_range(start_byte as usize..end_byte as usize, inserted);
}

fn check_snapshot_against_coords(doc: &ShadowDoc, model: &str) -> Result<(), TestCaseError> {
    let snap = DocumentSource::snapshot(doc);
    prop_assert_eq!(snap.document_id(), 7);
    prop_assert_eq!(snap.revision(), doc.rev);
    prop_assert_eq!(snap.len_utf8(), model.len());
    prop_assert_eq!(snap.len_utf16(), naive_utf16_len(model));
    prop_assert_eq!(snap.text(), model);
    let points = char_points(model);
    for &(byte, utf16) in &points {
        prop_assert_eq!(
            snap.byte_to_utf16(byte)?,
            byte_to_utf16(&doc.rope, doc.is_ascii, byte)?
        );
        prop_assert_eq!(
            snap.utf16_to_byte(utf16)?,
            utf16_to_byte(&doc.rope, doc.is_ascii, utf16)?
        );
        let want = byte_to_line_col_byte(&doc.rope, byte)?;
        prop_assert_eq!(snap.line_col_byte(byte)?, want);
        prop_assert_eq!(snap.byte_to_line_col_byte(byte)?, want);
        let (line, col_byte) = naive_line_col_byte(model, byte);
        prop_assert_eq!((want.line, want.column_byte), (line, col_byte));
    }
    prop_assert_eq!(
        snap.byte_to_utf16((model.len() + 1) as u32)
            .unwrap_err()
            .code,
        ErrorCode::Parse
    );
    prop_assert_eq!(
        snap.utf16_to_byte(naive_utf16_len(model) + 1)
            .unwrap_err()
            .code,
        ErrorCode::Parse
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(5000))]

    #[test]
    fn docsource_differential(
        initial in text_strategy(),
        steps in prop::collection::vec(
            (0..16usize, 0..8usize, insert_strategy(), 0..16usize, 0..8usize, insert_strategy()),
            0..5,
        ),
    ) {
        let mut sink_doc = ShadowDoc::new(DocId(7), &initial);
        let mut local_doc = ShadowDoc::new(DocId(7), &initial);
        let seen: Arc<Mutex<Vec<EditBatch>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_writer = Arc::clone(&seen);
        let _subscription = DocumentSource::subscribe(&sink_doc, Box::new(move |batch: &EditBatch| {
            seen_writer.lock().unwrap().push(batch.clone());
        }));
        let mut model = initial.clone();
        check_snapshot_against_coords(&sink_doc, &model)?;

        for (index, (s1, l1, ins1, s2, l2, ins2)) in steps.iter().enumerate() {
            let (b1s, b1e, u1s, u1e) = op_range(&model, *s1, *l1);
            let mut intermediate = model.clone();
            apply_op_to_model(&mut intermediate, b1s, b1e, ins1);
            let (b2s, b2e, u2s, u2e) = op_range(&intermediate, *s2, *l2);
            let mut expected = intermediate.clone();
            apply_op_to_model(&mut expected, b2s, b2e, ins2);

            let base = sink_doc.rev.as_u64();
            prop_assert_eq!(base, index as u64);
            let batch = EditBatch {
                document_id: 7,
                base_revision: base,
                new_revision: base + 1,
                changes: [
                    ByteChange { start_byte: b1s, end_byte_exclusive: b1e, inserted: Box::from(ins1.as_str()) },
                    ByteChange { start_byte: b2s, end_byte_exclusive: b2e, inserted: Box::from(ins2.as_str()) },
                ].into_iter().collect(),
            };
            sink_doc.edit(batch.clone())?;

            local_doc.apply_local(&[TextEdit { start_utf16: u1s, end_utf16: u1e, new_text: Arc::from(ins1.as_str()) }])?;
            local_doc.apply_local(&[TextEdit { start_utf16: u2s, end_utf16: u2e, new_text: Arc::from(ins2.as_str()) }])?;

            prop_assert_eq!(sink_doc.text(), expected.clone());
            prop_assert_eq!(local_doc.text(), expected.clone());
            prop_assert_eq!(sink_doc.rev, Revision(base + 1));
            sink_doc.assert_invariants();
            model = expected;
            check_snapshot_against_coords(&sink_doc, &model)?;
        }

        let batches = seen.lock().unwrap().clone();
        prop_assert_eq!(batches.len(), steps.len());
        for (index, batch) in batches.iter().enumerate() {
            prop_assert_eq!(batch.document_id, 7);
            prop_assert_eq!(batch.base_revision, index as u64);
            prop_assert_eq!(batch.new_revision, index as u64 + 1);
            prop_assert_eq!(batch.changes.len(), 2);
        }
        prop_assert_eq!(DocumentSource::id(&sink_doc), 7);
        prop_assert_eq!(DocumentSource::revision(&sink_doc), sink_doc.rev);
        prop_assert_eq!(DocumentSource::is_dirty(&sink_doc), sink_doc.rev != Revision::ZERO);
        prop_assert_eq!(DocumentSource::saved_revision(&sink_doc), Revision::ZERO);

        let deltas = sink_doc.delta_since(Revision::ZERO).expect("history covers random sequence");
        let mut rebuilt = initial.clone();
        for delta in &deltas {
            rebuilt = apply_edits_to_string(&rebuilt, &delta.edits)?;
        }
        prop_assert_eq!(rebuilt, model);
    }
}

#[test]
fn observe_apply_local_resync_and_drain_publish_exactly_once_each() {
    let mut doc = ShadowDoc::new(DocId(9), "héllo");
    let seen: Arc<Mutex<Vec<EditBatch>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_writer = Arc::clone(&seen);
    let _subscription = DocumentSource::subscribe(
        &doc,
        Box::new(move |batch: &EditBatch| {
            seen_writer.lock().unwrap().push(batch.clone());
        }),
    );

    doc.observe("héllo!").unwrap().unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(doc.observe("héllo!").unwrap().is_none());
    assert_eq!(seen.lock().unwrap().len(), 1);

    doc.apply_local(&[TextEdit::insert(6, "?")]).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert!(doc.observe("héllo!?").unwrap().is_none());
    assert_eq!(seen.lock().unwrap().len(), 2, "echo must not republish");

    doc.observe_pending(3);
    doc.drain("h").unwrap().unwrap();
    assert_eq!(seen.lock().unwrap().len(), 3);

    doc.resync("fresh\r\n\u{1f980}", scode_proto::ChangeOrigin::Resync);
    assert_eq!(seen.lock().unwrap().len(), 4);

    let batches = seen.lock().unwrap().clone();
    for (index, batch) in batches.iter().enumerate() {
        assert_eq!(batch.document_id, 9);
        assert_eq!(batch.base_revision, index as u64);
        assert_eq!(batch.new_revision, index as u64 + 1);
    }
    assert_eq!(batches[3].changes[0].start_byte, 0);
    assert_eq!(
        batches[3].changes[0].inserted.as_ref(),
        "fresh\r\n\u{1f980}"
    );
}

#[test]
fn sink_rejects_invalid_batches_without_mutating() {
    let mut doc = ShadowDoc::new(DocId(3), "a\u{1f980}b");
    let seen: Arc<Mutex<Vec<EditBatch>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_writer = Arc::clone(&seen);
    let _subscription = DocumentSource::subscribe(
        &doc,
        Box::new(move |batch: &EditBatch| {
            seen_writer.lock().unwrap().push(batch.clone());
        }),
    );
    let before = doc.text();

    let cases: Vec<EditBatch> = vec![
        EditBatch {
            document_id: 4,
            base_revision: 0,
            new_revision: 1,
            changes: [ByteChange {
                start_byte: 0,
                end_byte_exclusive: 0,
                inserted: Box::from("x"),
            }]
            .into_iter()
            .collect(),
        },
        EditBatch {
            document_id: 3,
            base_revision: 7,
            new_revision: 8,
            changes: [ByteChange {
                start_byte: 0,
                end_byte_exclusive: 0,
                inserted: Box::from("x"),
            }]
            .into_iter()
            .collect(),
        },
        EditBatch {
            document_id: 3,
            base_revision: 0,
            new_revision: 3,
            changes: [ByteChange {
                start_byte: 0,
                end_byte_exclusive: 0,
                inserted: Box::from("x"),
            }]
            .into_iter()
            .collect(),
        },
        EditBatch {
            document_id: 3,
            base_revision: 0,
            new_revision: 1,
            changes: [ByteChange {
                start_byte: 3,
                end_byte_exclusive: 2,
                inserted: Box::from("x"),
            }]
            .into_iter()
            .collect(),
        },
        EditBatch {
            document_id: 3,
            base_revision: 0,
            new_revision: 1,
            changes: [ByteChange {
                start_byte: 0,
                end_byte_exclusive: 99,
                inserted: Box::from("x"),
            }]
            .into_iter()
            .collect(),
        },
        EditBatch {
            document_id: 3,
            base_revision: 0,
            new_revision: 1,
            changes: [ByteChange {
                start_byte: 2,
                end_byte_exclusive: 2,
                inserted: Box::from("x"),
            }]
            .into_iter()
            .collect(),
        },
        EditBatch {
            document_id: 3,
            base_revision: 0,
            new_revision: 1,
            changes: [
                ByteChange {
                    start_byte: 0,
                    end_byte_exclusive: 0,
                    inserted: Box::from("\u{1f980}"),
                },
                ByteChange {
                    start_byte: 2,
                    end_byte_exclusive: 2,
                    inserted: Box::from("x"),
                },
            ]
            .into_iter()
            .collect(),
        },
    ];
    for batch in cases {
        let err = doc.edit(batch).unwrap_err();
        assert!(
            matches!(err.code, ErrorCode::Conflict | ErrorCode::Parse),
            "{err:?}"
        );
        assert_eq!(doc.text(), before);
        assert_eq!(doc.rev, Revision::ZERO);
        assert!(seen.lock().unwrap().is_empty());
    }
    doc.assert_invariants();
}

#[test]
fn dropped_subscription_stops_delivery() {
    let mut doc = ShadowDoc::new(DocId(5), "abc");
    let seen: Arc<Mutex<Vec<EditBatch>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_writer = Arc::clone(&seen);
    let subscription = DocumentSource::subscribe(
        &doc,
        Box::new(move |batch: &EditBatch| {
            seen_writer.lock().unwrap().push(batch.clone());
        }),
    );
    drop(subscription);
    doc.apply_local(&[TextEdit::insert(3, "d")]).unwrap();
    assert!(seen.lock().unwrap().is_empty());
    assert_eq!(doc.text(), "abcd");
}

#[test]
fn snapshot_is_immutable_and_dirty_tracks_saved_revision() {
    let mut doc = ShadowDoc::new(DocId(11), "before");
    let first = DocumentSource::snapshot(&doc);
    doc.apply_local(&[TextEdit::replace(0, 6, "after!").unwrap()])
        .unwrap();
    assert_eq!(first.text(), "before");
    assert_eq!(first.revision(), Revision::ZERO);
    assert_eq!(first.len_utf8(), 6);
    let second = DocumentSource::snapshot(&doc);
    assert_eq!(second.text(), "after!");
    assert_eq!(second.revision(), Revision(1));
    assert!(DocumentSource::is_dirty(&doc));
    doc.mark_saved(Revision(1));
    assert!(!DocumentSource::is_dirty(&doc));
    assert_eq!(DocumentSource::saved_revision(&doc), Revision(1));
}

#[test]
fn snapshot_and_conversions_allocate_zero_after_warmup() {
    let text = "héllo \u{4e2d} \u{1f980} line\r\nnext\rthird\n".repeat(24);
    let mut doc = ShadowDoc::new(DocId(13), &text);
    doc.apply_local(&[TextEdit::insert(0, ">> ")]).unwrap();
    let warmed = DocumentSource::snapshot(&doc);
    let bytes: Vec<u32> = {
        let mut points: Vec<u32> = warmed
            .text()
            .char_indices()
            .map(|(i, _)| i as u32)
            .collect();
        points.push(warmed.text().len() as u32);
        points
    };
    for &byte in &bytes {
        black_box(warmed.byte_to_utf16(byte).unwrap());
        black_box(warmed.line_col_byte(byte).unwrap());
    }
    for &byte in &bytes {
        let utf16 = warmed.byte_to_utf16(byte).unwrap();
        black_box(warmed.utf16_to_byte(utf16).unwrap());
    }

    set_alloc_measuring(true);
    let (count0, bytes0) = counted_alloc_snapshot();
    for _ in 0..200 {
        let snap = DocumentSource::snapshot(&doc);
        black_box(snap.revision());
        black_box(snap.len_utf8());
        black_box(snap.len_utf16());
        drop(snap);
    }
    let (count1, bytes1) = counted_alloc_snapshot();
    set_alloc_measuring(false);
    assert_eq!(
        count1 - count0,
        0,
        "snapshot() allocated after warmup ({} allocs, {} bytes)",
        count1 - count0,
        bytes1 - bytes0
    );
    assert_eq!(bytes1 - bytes0, 0);

    set_alloc_measuring(true);
    let (count0, bytes0) = counted_alloc_snapshot();
    for _ in 0..50 {
        for &byte in &bytes {
            black_box(warmed.byte_to_utf16(byte).unwrap());
            black_box(warmed.line_col_byte(byte).unwrap());
        }
    }
    for &byte in &bytes {
        let utf16 = warmed.byte_to_utf16(byte).unwrap();
        for _ in 0..50 {
            black_box(warmed.utf16_to_byte(utf16).unwrap());
        }
    }
    let (count1, bytes1) = counted_alloc_snapshot();
    set_alloc_measuring(false);
    assert_eq!(
        count1 - count0,
        0,
        "conversions allocated after warmup ({} allocs, {} bytes)",
        count1 - count0,
        bytes1 - bytes0
    );
    assert_eq!(bytes1 - bytes0, 0);
}
