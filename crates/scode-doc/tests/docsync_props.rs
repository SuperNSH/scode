//! Property suites mirroring `specs/tla/DocSync.tla` actions
//! (`Observe` / `Drain` / `Resync` / `Send`), plus a deterministic
//! randomized reference-model run and large-file diff checks.
//!
//! Everything is compared against naive `String`/`char` reference
//! implementations written independently of the rope code.

use std::sync::Arc;

use proptest::prelude::*;
use scode_doc::{
    DiffScratch, DocCoords, Rope, ShadowDoc, apply_byte_edits_to_string, apply_edits_to_string,
    count_exotic_breaks_str, detect_eol_str, diff_ropes, hash_rope, rope_is_ascii, utf16_len_str,
};
use scode_proto::{ChangeOrigin, DocId, DocumentConfig, ErrorCode, LineCol, Revision, TextEdit};

// ---------- naive reference helpers ----------

fn naive_utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn naive_byte_to_utf16(s: &str, byte: usize) -> usize {
    s[..byte].encode_utf16().count()
}

fn naive_utf16_to_byte(s: &str, utf16: usize) -> Option<usize> {
    let mut units = 0usize;
    for (idx, ch) in s.char_indices() {
        if units == utf16 {
            return Some(idx);
        }
        if units + ch.len_utf16() > utf16 {
            return None;
        }
        units += ch.len_utf16();
    }
    if units == utf16 { Some(s.len()) } else { None }
}

fn naive_line_starts(s: &str) -> Vec<u32> {
    let mut starts = vec![0u32];
    let mut chars = s.chars().peekable();
    let mut pos = 0usize;
    while let Some(ch) = chars.next() {
        pos += ch.len_utf8();
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                pos += 1;
                chars.next();
            }
            starts.push(pos as u32);
        } else if ch == '\n' {
            starts.push(pos as u32);
        }
    }
    starts
}

fn char_boundary_bytes(s: &str) -> Vec<u32> {
    let mut out: Vec<u32> = s.char_indices().map(|(i, _)| i as u32).collect();
    out.push(s.len() as u32);
    out
}

fn utf16_boundary_offsets(s: &str) -> Vec<u32> {
    let mut out = vec![0u32];
    let mut units = 0u32;
    for ch in s.chars() {
        units += ch.len_utf16() as u32;
        out.push(units);
    }
    out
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
        0..48,
    )
    .prop_map(|chars| chars.into_iter().collect())
}

// ---------- property suites ----------

proptest! {
    /// `Observe`/`Drain`: deferred-observe then catch up, over
    /// arbitrary ASCII/CJK/emoji/CRLF/exotic-break texts.
    #[test]
    fn observe_props(old in text_strategy(), new in text_strategy()) {
        let mut doc = ShadowDoc::new(DocId(1), &old);
        doc.assert_invariants();
        let new_utf16 = naive_utf16_len(&new) as u32;
        doc.observe_pending(new_utf16);
        prop_assert!(doc.pending);
        prop_assert_eq!(doc.editor_len_utf16, new_utf16);
        prop_assert_eq!(doc.prepare_send(), None);

        let use_drain = old.len() % 2 == 0;
        let result = if use_drain {
            doc.drain(&new)?
        } else {
            doc.observe(&new)?
        };
        if old == new {
            prop_assert!(result.is_none());
            prop_assert_eq!(doc.rev, Revision::ZERO);
        } else {
            let delta = result.expect("changed value must produce a delta");
            prop_assert_eq!(delta.from, Revision::ZERO);
            prop_assert_eq!(delta.to, Revision(1));
            let applied = apply_edits_to_string(&old, &delta.edits)?;
            prop_assert_eq!(applied, new.clone());
            prop_assert_eq!(delta.full_len_utf16, new_utf16);
        }
        prop_assert!(!doc.pending);
        prop_assert_eq!(doc.text(), new.clone());
        prop_assert_eq!(doc.mirror_len_utf16(), new_utf16);
        prop_assert_eq!(doc.editor_len_utf16, new_utf16);
        doc.assert_invariants();

        // Re-observing the same value is a no-op (no double delta).
        prop_assert!(doc.observe(&new)?.is_none());
        prop_assert_eq!(doc.text(), new);
    }

    /// `apply_local` + echo reconciliation, mismatch handling,
    /// `prepare_send`/`mark_sent` (`SendWasSynced`) and rejection of
    /// out-of-order sends.
    #[test]
    fn delta_props(old in text_strategy(), insert_text in text_strategy()) {
        let mut doc = ShadowDoc::new(DocId(2), &old);
        let boundaries = utf16_boundary_offsets(&old);
        let at = boundaries[insert_text.len() % boundaries.len()];
        let edit = TextEdit::insert(at, insert_text.clone());
        let delta = doc.apply_local(&[edit])?;
        let at_byte = naive_utf16_to_byte(&old, at as usize).expect("boundary");
        let mut expected = old.clone();
        expected.insert_str(at_byte, &insert_text);
        prop_assert_eq!(apply_edits_to_string(&old, &delta.edits)?, expected.clone());
        prop_assert_eq!(doc.text(), expected.clone());
        doc.assert_invariants();

        if insert_text.is_empty() {
            // No-op batch: no revision bump, nothing to send, no echo.
            prop_assert_eq!(doc.rev, Revision::ZERO);
            prop_assert_eq!(doc.prepare_send(), None);
            prop_assert!(doc.observe(&expected)?.is_none());
            prop_assert_eq!(doc.metrics.echo_hits, 0);
        } else {
            prop_assert_eq!(doc.rev, Revision(1));
            // Echo reconciles without a second delta.
            let hits_before = doc.metrics.echo_hits;
            prop_assert!(doc.observe(&expected)?.is_none());
            prop_assert_eq!(doc.metrics.echo_hits, hits_before + 1);
            prop_assert_eq!(doc.rev, Revision(1));
            // Send cycle.
            let prepared = doc.prepare_send().expect("synced and unsent");
            doc.mark_sent(prepared)?;
            prop_assert_eq!(doc.server_rev, prepared);
            prop_assert_eq!(doc.prepare_send(), None);
            // Stale re-mark is a harmless no-op; future rev is rejected.
            doc.mark_sent(prepared)?;
            prop_assert!(doc.mark_sent(Revision(prepared.as_u64() + 100)).is_err());
        }

        // Mismatched next value: mirror follows the Editor by diff,
        // queued echoes are superseded (cleared).
        let mut diverged = expected.clone();
        diverged.push('!');
        let delta2 = doc.observe(&diverged)?.expect("diverged delta");
        prop_assert_eq!(apply_edits_to_string(&expected, &delta2.edits)?, diverged.clone());
        prop_assert_eq!(doc.text(), diverged.clone());
        prop_assert!(doc.pending_local.is_empty());
        doc.assert_invariants();

        // While pending, sending is gated off; after drain it opens.
        doc.observe_pending(naive_utf16_len(&diverged) as u32);
        prop_assert_eq!(doc.prepare_send(), None);
        prop_assert!(doc.drain(&diverged)?.is_none());
        if doc.rev > doc.server_rev {
            let prepared = doc.prepare_send().expect("sendable after drain");
            doc.mark_sent(prepared)?;
            prop_assert_eq!(doc.server_rev, prepared);
        } else {
            prop_assert_eq!(doc.prepare_send(), None);
        }
        doc.assert_invariants();
    }

    /// Every conversion round-trips and matches the naive reference
    /// on ASCII, CJK, 4-byte emoji, CRLF and exotic breaks.
    #[test]
    fn coord_roundtrip_props(text in text_strategy()) {
        let doc = ShadowDoc::new(DocId(3), &text);
        let coords = DocCoords::new(&text);
        let starts = naive_line_starts(&text);
        prop_assert_eq!(doc.line_starts(), starts.as_slice());
        prop_assert_eq!(doc.exotic_breaks, count_exotic_breaks_str(&text));
        prop_assert_eq!(doc.is_ascii, rope_is_ascii(&doc.rope));
        prop_assert_eq!(doc.detect_eol(), detect_eol_str(&text));
        prop_assert_eq!(doc.len_lines(), starts.len());

        for byte in char_boundary_bytes(&text) {
            let units = doc.byte_to_utf16(byte)?;
            prop_assert_eq!(units as usize, naive_byte_to_utf16(&text, byte as usize));
            prop_assert_eq!(coords.byte_to_utf16(byte)?, units);
            prop_assert_eq!(doc.utf16_to_byte(units)?, byte);

            let line = starts.partition_point(|&s| s <= byte) - 1;
            let line_start = starts[line];
            let expected_lc = LineCol {
                line: line as u32,
                column_utf16: (units - naive_byte_to_utf16(&text, line_start as usize) as u32),
            };
            let lc = doc.byte_to_line_col(byte)?;
            prop_assert_eq!(lc, expected_lc);
            prop_assert_eq!(doc.line_col_to_byte(lc)?, byte);
            prop_assert_eq!(doc.utf16_to_line_col(units)?, lc);
            prop_assert_eq!(doc.line_col_to_utf16(lc)?, units);

            let lcb = doc.byte_to_line_col_byte(byte)?;
            prop_assert_eq!(lcb.line, line as u32);
            prop_assert_eq!(lcb.column_byte, byte - line_start);
            prop_assert_eq!(doc.line_col_byte_to_byte(lcb)?, byte);
        }

        // Invalid inputs are errors, never panics.
        for (byte_idx, ch) in text.char_indices() {
            if ch.len_utf8() > 1 {
                for inner in byte_idx + 1..byte_idx + ch.len_utf8() {
                    prop_assert!(doc.byte_to_utf16(inner as u32).is_err());
                }
            }
            if ch.len_utf16() == 2 {
                let unit = naive_byte_to_utf16(&text, byte_idx) as u32;
                prop_assert!(doc.utf16_to_byte(unit + 1).is_err());
            }
        }
        prop_assert!(doc.byte_to_utf16(u32::MAX).is_err());
        prop_assert!(doc.utf16_to_byte(u32::MAX).is_err());
        prop_assert!(doc.line_col_to_byte(LineCol::new(u32::MAX, 0)).is_err());
        prop_assert!(doc.line_col_to_byte(LineCol::new(0, u32::MAX)).is_err());
        prop_assert!(doc.byte_to_line_col(u32::MAX).is_err());
        doc.assert_invariants();
    }

    /// Sorted and unsorted batch conversions match single
    /// conversions exactly, including the empty batch.
    #[test]
    fn batch_coord_equivalence(text in text_strategy(), pick in text_strategy()) {
        let doc = ShadowDoc::new(DocId(4), &text);
        let bytes = char_boundary_bytes(&text);
        let pick_idx = |n: usize| -> usize {
            if n == 0 { return 0; }
            let mut acc = 0usize;
            for b in pick.bytes() { acc = acc.wrapping_mul(31).wrapping_add(b as usize + 1); }
            acc % n
        };
        let mut byte_offsets: Vec<u32> = (0..bytes.len().saturating_mul(2))
            .map(|i| bytes[(pick_idx(bytes.len()) + i) % bytes.len()])
            .collect();
        byte_offsets.push(0);
        byte_offsets.push(*bytes.last().unwrap());
        byte_offsets.sort_unstable();
        byte_offsets.dedup();
        let mut shuffled = byte_offsets.clone();
        shuffled.reverse();

        // byte -> utf16
        let single_u: Vec<u32> = byte_offsets.iter().map(|&b| doc.byte_to_utf16(b).unwrap()).collect();
        let mut out_u = vec![999u32];
        doc.batch_byte_to_utf16(&byte_offsets, &mut out_u).unwrap();
        prop_assert_eq!(&out_u, &single_u);
        let single_u_rev: Vec<u32> = shuffled.iter().map(|&b| doc.byte_to_utf16(b).unwrap()).collect();
        doc.batch_byte_to_utf16(&shuffled, &mut out_u).unwrap();
        prop_assert_eq!(&out_u, &single_u_rev);

        // utf16 -> byte
        let utf_offsets: Vec<u32> = byte_offsets.iter().map(|&b| doc.byte_to_utf16(b).unwrap()).collect();
        let single_b: Vec<u32> = utf_offsets.iter().map(|&u| doc.utf16_to_byte(u).unwrap()).collect();
        let mut out_b = vec![999u32];
        doc.batch_utf16_to_byte(&utf_offsets, &mut out_b).unwrap();
        prop_assert_eq!(&out_b, &single_b);
        prop_assert_eq!(&out_b, &byte_offsets);

        // byte -> linecol and back
        let single_lc: Vec<LineCol> = byte_offsets.iter().map(|&b| doc.byte_to_line_col(b).unwrap()).collect();
        let mut out_lc = vec![LineCol::new(999, 999)];
        doc.batch_byte_to_line_col(&byte_offsets, &mut out_lc).unwrap();
        prop_assert_eq!(&out_lc, &single_lc);
        doc.batch_line_col_to_byte(&single_lc, &mut out_b).unwrap();
        prop_assert_eq!(&out_b, &byte_offsets);
        let mut rev_lc = single_lc.clone();
        rev_lc.reverse();
        doc.batch_line_col_to_byte(&rev_lc, &mut out_b).unwrap();
        let expected_rev: Vec<u32> = rev_lc.iter().map(|&p| doc.line_col_to_byte(p).unwrap()).collect();
        prop_assert_eq!(&out_b, &expected_rev);
        doc.batch_byte_to_line_col(&shuffled, &mut out_lc).unwrap();
        let expected_shuffled: Vec<LineCol> = shuffled.iter().map(|&b| doc.byte_to_line_col(b).unwrap()).collect();
        prop_assert_eq!(&out_lc, &expected_shuffled);

        // Empty batches clear the output.
        doc.batch_byte_to_utf16(&[], &mut out_u).unwrap();
        prop_assert!(out_u.is_empty());
        doc.batch_byte_to_line_col(&[], &mut out_lc).unwrap();
        prop_assert!(out_lc.is_empty());
    }
}

// ---------- deterministic randomized reference model ----------

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }
}

const ALPHABET: &[char] = &[
    'a',
    'b',
    'c',
    ' ',
    '\n',
    '\r',
    '\t',
    'é',
    '\u{4e2d}',
    '\u{6587}',
    '\u{1f980}',
    '\u{b}',
    '\u{85}',
    '\u{2028}',
    '\u{2029}',
    'x',
    'y',
];

fn random_text(rng: &mut Rng, max_chars: usize) -> String {
    let len = rng.below(max_chars + 1);
    (0..len)
        .map(|_| ALPHABET[rng.below(ALPHABET.len())])
        .collect()
}

/// One random non-noop edit against `text`, plus the expected
/// result computed by naive byte splicing.
fn random_edit(text: &str, rng: &mut Rng) -> (TextEdit, String) {
    let boundaries = utf16_boundary_offsets(text);
    let start_idx = rng.below(boundaries.len());
    // At EOF only insertion is possible.
    let op = if start_idx + 1 >= boundaries.len() {
        0
    } else {
        rng.below(3)
    };
    let start = boundaries[start_idx];
    let (end, insert) = match op {
        0 => {
            let inserted: String = (0..1 + rng.below(8))
                .map(|_| ALPHABET[rng.below(ALPHABET.len())])
                .collect();
            (start, inserted)
        }
        _ => {
            let mut end_idx = start_idx + rng.below(boundaries.len() - start_idx);
            if end_idx == start_idx && boundaries.len() > 1 {
                end_idx = start_idx + 1;
            }
            let inserted = if op == 1 {
                String::new()
            } else {
                (0..rng.below(6))
                    .map(|_| ALPHABET[rng.below(ALPHABET.len())])
                    .collect()
            };
            (boundaries[end_idx], inserted)
        }
    };
    let start_byte = naive_utf16_to_byte(text, start as usize).expect("boundary");
    let end_byte = naive_utf16_to_byte(text, end as usize).expect("boundary");
    let mut expected = String::with_capacity(text.len());
    expected.push_str(&text[..start_byte]);
    expected.push_str(&insert);
    expected.push_str(&text[end_byte..]);
    (
        TextEdit {
            start_utf16: start,
            end_utf16: end,
            new_text: Arc::from(insert.as_str()),
        },
        expected,
    )
}

#[test]
fn randomized_100_edit_reference_model() {
    let mut rng = Rng(0xc0de_1234_5678_9abc);
    let mut reference = random_text(&mut rng, 40);
    let mut doc = ShadowDoc::new(DocId(9), &reference);
    let mut apply_local_calls = 0u64;

    for _step in 0..220 {
        let previous = reference.clone();
        match rng.below(10) {
            // Programmatic edit + editor echo.
            0..=4 => {
                let (edit, expected) = random_edit(&reference, &mut rng);
                let delta = doc.apply_local(&[edit]).unwrap();
                assert_eq!(
                    apply_edits_to_string(&previous, &delta.edits).unwrap(),
                    expected
                );
                reference = expected;
                apply_local_calls += 1;
                // The ensuing Editor echo must reconcile silently.
                assert!(doc.observe(&reference).unwrap().is_none());
            }
            // Deferred observe + drain.
            8 => {
                let (_edit, expected) = random_edit(&reference, &mut rng);
                doc.observe_pending(naive_utf16_len(&expected) as u32);
                assert!(doc.pending);
                assert_eq!(doc.prepare_send(), None);
                let result = doc.drain(&expected).unwrap();
                if previous == expected {
                    assert!(result.is_none());
                } else {
                    let delta = result.expect("drain delta");
                    assert_eq!(
                        apply_edits_to_string(&previous, &delta.edits).unwrap(),
                        expected
                    );
                }
                reference = expected;
            }
            // Occasional wholesale resync.
            9 if rng.below(3) == 0 => {
                let fresh = random_text(&mut rng, 30);
                let delta = doc.resync(&fresh, ChangeOrigin::Resync);
                assert_eq!(
                    apply_edits_to_string(&previous, &delta.edits).unwrap(),
                    fresh
                );
                reference = fresh;
            }
            // Plain user typing via observe.
            _ => {
                let (_edit, expected) = random_edit(&reference, &mut rng);
                let result = doc.observe(&expected).unwrap();
                if previous == expected {
                    assert!(result.is_none());
                } else {
                    let delta = result.expect("typing delta");
                    assert_eq!(
                        apply_edits_to_string(&previous, &delta.edits).unwrap(),
                        expected
                    );
                }
                reference = expected;
            }
        }

        assert_eq!(doc.text(), reference);
        assert_eq!(doc.len_utf16() as usize, naive_utf16_len(&reference));
        assert_eq!(doc.mirror_len_utf16() as usize, naive_utf16_len(&reference));
        assert_eq!(doc.editor_len_utf16, doc.mirror_len_utf16());
        assert!(!doc.pending);
        assert_eq!(doc.content_hash(), hash_rope(&doc.rope));
        assert_eq!(doc.is_ascii, rope_is_ascii(&doc.rope));
        assert_eq!(doc.len_lines(), naive_line_starts(&reference).len());
        doc.assert_invariants();
    }

    assert_eq!(doc.metrics.apply_local_calls, apply_local_calls);
    assert!(doc.metrics.echo_hits > 0, "expected echo reconciliations");
    assert!(doc.metrics.observe_calls > 0);
}

// ---------- W2 DocSync guards (Findings 2, 4, 6) ----------

#[test]
fn apply_local_while_pending_is_e_conflict_finding2() {
    let mut doc = ShadowDoc::new(DocId(20), "abc");
    doc.observe_pending(5);
    assert!(doc.pending);
    assert_eq!(doc.prepare_send(), None);
    let err = doc.apply_local(&[TextEdit::insert(3, "Z")]).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(err.code.as_str(), "E_CONFLICT");
    // The stale mirror and pending state are untouched.
    assert_eq!(doc.text(), "abc");
    assert_eq!(doc.rev, Revision::ZERO);
    assert!(doc.pending);
    assert_eq!(doc.editor_len_utf16, 5);
    // After draining, apply_local works again.
    let delta = doc.drain("abcde").unwrap().expect("drain delta");
    assert_eq!(delta.to, Revision(1));
    assert_eq!(doc.text(), "abcde");
    assert!(!doc.pending);
    let delta = doc.apply_local(&[TextEdit::insert(5, "Z")]).unwrap();
    assert_eq!(doc.text(), "abcdeZ");
    assert_eq!(delta.to, Revision(2));
    doc.assert_invariants();
}

#[test]
fn mark_sent_duplicate_while_pending_is_conflict_finding4() {
    let mut doc = ShadowDoc::new(DocId(21), "abc");
    doc.observe("abcde").unwrap();
    let prepared = doc.prepare_send().expect("sendable");
    doc.mark_sent(prepared).unwrap();
    assert_eq!(doc.server_rev, prepared);
    // Duplicate mark_sent must not return Ok while pending.
    doc.observe_pending(6);
    let err = doc.mark_sent(prepared).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(doc.server_rev, prepared);
    assert!(doc.mark_sent(Revision(99)).is_err());
    // Once synced again a duplicate is a harmless no-op and the new
    // revision can be sent.
    doc.drain("abcdef").unwrap().expect("drain delta");
    assert!(!doc.pending);
    doc.mark_sent(prepared).unwrap();
    let prepared2 = doc.prepare_send().expect("sendable after drain");
    assert_eq!(prepared2, Revision(2));
    doc.mark_sent(prepared2).unwrap();
    assert_eq!(doc.server_rev, prepared2);
    // Length divergence (even without pending) also gates duplicates.
    doc.editor_len_utf16 = 999;
    assert!(doc.mark_sent(prepared2).is_err());
    doc.editor_len_utf16 = doc.mirror_len_utf16();
    doc.assert_invariants();
}

#[test]
fn drain_and_observe_pending_edge_cases_finding4() {
    // Shrinking Editor: recorded length behind the mirror is a
    // legitimate pending state (spec MirrorNotAhead is growth-only).
    let mut doc = ShadowDoc::new(DocId(22), "abcde");
    doc.observe_pending(2);
    assert!(doc.pending);
    assert_eq!(doc.editor_len_utf16, 2);
    assert_eq!(doc.mirror_len_utf16(), 5);
    assert_eq!(doc.prepare_send(), None);
    assert!(doc.apply_local(&[TextEdit::insert(5, "x")]).is_err());
    let delta = doc.drain("ab").unwrap().expect("shrink drain");
    assert_eq!(doc.text(), "ab");
    assert!(!doc.pending);
    assert_eq!(doc.editor_len_utf16, 2);
    assert_eq!(delta.to, Revision(1));
    doc.assert_invariants();

    // Equal-length pending still gates sending until drained, and
    // draining the equal value does not bump the revision.
    let mut doc2 = ShadowDoc::new(DocId(23), "abc");
    doc2.observe("abcd").unwrap();
    doc2.observe_pending(4);
    assert!(doc2.pending);
    assert_eq!(doc2.prepare_send(), None);
    assert!(doc2.drain("abcd").unwrap().is_none());
    assert_eq!(doc2.rev, Revision(1));
    assert!(!doc2.pending);
    let prepared = doc2.prepare_send().expect("sendable after drain");
    doc2.mark_sent(prepared).unwrap();
    doc2.assert_invariants();

    // Drain without pending (documented Rust catch-up): equal value
    // is a no-op, a different value acts like observe.
    let mut doc3 = ShadowDoc::new(DocId(24), "abc");
    assert!(doc3.drain("abc").unwrap().is_none());
    assert_eq!(doc3.rev, Revision::ZERO);
    let delta = doc3.drain("abcdef").unwrap().expect("catch-up drain");
    assert_eq!(doc3.text(), "abcdef");
    assert_eq!(delta.to, Revision(1));
    assert!(!doc3.pending);
    doc3.assert_invariants();
}

#[test]
fn apply_local_prunes_stale_echoes_finding6() {
    let mut doc = ShadowDoc::new(DocId(25), "abc");
    doc.apply_local(&[TextEdit::insert(3, "A")]).unwrap();
    assert_eq!(doc.pending_local.len(), 1);
    assert_eq!(doc.pending_local[0].rev, Revision(1));
    let text_a = doc.text();
    doc.apply_local(&[TextEdit::insert(4, "B")]).unwrap();
    // Only the latest post-edit echo survives.
    assert_eq!(doc.pending_local.len(), 1);
    assert_eq!(doc.pending_local[0].rev, Revision(2));
    assert_eq!(doc.text(), "abcAB");
    // The stale first echo value diffs back instead of hitting.
    let hits = doc.metrics.echo_hits;
    doc.observe(&text_a).unwrap().expect("stale value diff");
    assert_eq!(doc.text(), text_a);
    assert_eq!(doc.metrics.echo_hits, hits);
    assert!(doc.pending_local.is_empty());
    doc.assert_invariants();

    // A fresh echo reconciles exactly once.
    let mut doc2 = ShadowDoc::new(DocId(26), "abc");
    doc2.apply_local(&[TextEdit::insert(3, "A")]).unwrap();
    let expected = doc2.text();
    assert!(doc2.observe(&expected).unwrap().is_none());
    assert_eq!(doc2.metrics.echo_hits, 1);
    assert!(doc2.observe(&expected).unwrap().is_none());
    assert_eq!(doc2.metrics.echo_hits, 1);
    doc2.assert_invariants();
}

#[test]
fn snapshot_lazy_coords_and_exotic_incremental_metadata() {
    for text in ["one\r\ntwo\rthree\nfour", "a \u{1f980} line\nsecond", ""] {
        let doc = ShadowDoc::new(DocId(27), text);
        // No line_starts() call on the doc first: snapshot is lazy.
        let snap = doc.snapshot();
        assert_eq!(snap.len_lines, doc.len_lines());
        assert_eq!(snap.len_lines, naive_line_starts(text).len());
        assert_eq!(snap.content_hash(), hash_rope(&snap.rope));
        for byte in char_boundary_bytes(text) {
            assert_eq!(
                snap.byte_to_line_col(byte).unwrap(),
                doc.byte_to_line_col(byte).unwrap()
            );
            assert_eq!(
                snap.byte_to_line_col_byte(byte).unwrap(),
                doc.byte_to_line_col_byte(byte).unwrap()
            );
        }
        for line in 0..snap.len_lines as u32 {
            assert_eq!(snap.line_text(line).unwrap(), doc.line_text(line).unwrap());
        }
        assert_eq!(snap.line_starts(), naive_line_starts(text).as_slice());
        assert_eq!(snap.text(), text);
    }

    // Exotic count is maintained incrementally across apply_local
    // and observe, snapshot stays independent.
    let text = "a\u{2028}b\r\nc\u{b}d\re\u{85}f";
    let mut doc = ShadowDoc::new(DocId(28), text);
    assert_eq!(doc.exotic_breaks, count_exotic_breaks_str(text));
    let snap = doc.snapshot();
    let at = doc.len_utf16();
    doc.apply_local(&[TextEdit::insert(at, "\u{85}\u{b}")])
        .unwrap();
    assert_eq!(doc.exotic_breaks, count_exotic_breaks_str(&doc.text()));
    assert_eq!(doc.line_starts(), naive_line_starts(&doc.text()).as_slice());
    let mut expected = doc.text();
    expected.push('\u{2029}');
    doc.observe(&expected).unwrap().expect("typing delta");
    assert_eq!(doc.text(), expected);
    assert_eq!(doc.exotic_breaks, count_exotic_breaks_str(&expected));
    assert_eq!(doc.content_hash(), hash_rope(&doc.rope));
    assert_eq!(doc.len_lines(), naive_line_starts(&expected).len());
    assert_eq!(snap.text(), text);
    assert_eq!(snap.exotic_breaks, count_exotic_breaks_str(text));
    doc.assert_invariants();
}

// ---------- large files ----------

fn large_text(target_bytes: usize) -> String {
    let mut text = String::new();
    let mut i = 0usize;
    while text.len() < target_bytes {
        text.push_str(&format!("line {i:06} some reasonably ordinary content\n"));
        i += 1;
    }
    text
}

#[test]
fn large_file_1mb_diff_correctness() {
    let config = DocumentConfig::default();
    let old = large_text(1024 * 1024);
    // One localised change: tier 1 fast path over a 1 MB rope.
    let mut new = old.clone();
    let at = new.find("line 010000").unwrap();
    new.replace_range(at..at + 4, "LINE");
    let rope = Rope::from_str(&old);
    let mut scratch = DiffScratch::new();
    let result = diff_ropes(&rope, &new, &config, &mut scratch);
    assert!(!result.used_imara && !result.used_block_mode);
    assert_eq!(result.byte_edits.len(), 1);
    assert_eq!(
        apply_byte_edits_to_string(&old, &result.byte_edits).unwrap(),
        new
    );
    assert_eq!(
        apply_edits_to_string(&old, &result.utf16_edits).unwrap(),
        new
    );

    // The mirror agrees after observe.
    let mut doc = ShadowDoc::new(DocId(10), &old);
    let delta = doc.observe(&new).unwrap().expect("delta");
    assert_eq!(apply_edits_to_string(&old, &delta.edits).unwrap(), new);
    assert_eq!(doc.text(), new);
}

#[test]
fn large_file_10mb_diff_correctness() {
    let config = DocumentConfig::default();
    let old = large_text(10 * 1024 * 1024);
    assert!(old.len() >= 10 * 1024 * 1024);
    // Scattered edits: same-line-count replacements, one insertion
    // and one deletion, spread across the whole document.
    let mut new = old.clone();
    for marker in ["line 001000", "line 050000", "line 100000", "line 150000"] {
        let at = new.find(marker).unwrap();
        new.replace_range(at..at + 4, "CHGD");
    }
    let insert_at = new.find("line 077777").unwrap();
    new.insert_str(insert_at, "an inserted line of text\n");
    let delete_at = new.find("line 123456").unwrap();
    let line_end = new[delete_at..].find('\n').unwrap() + delete_at + 1;
    new.replace_range(delete_at..line_end, "");
    assert!(new.len() > config.diff_byte_cap);

    let rope = Rope::from_str(&old);
    let mut scratch = DiffScratch::new();
    let result = diff_ropes(&rope, &new, &config, &mut scratch);
    assert!(result.used_block_mode, "expected block tier: {result:?}");
    assert!(!result.used_imara);
    assert_eq!(
        apply_byte_edits_to_string(&old, &result.byte_edits).unwrap(),
        new
    );
    assert_eq!(
        apply_edits_to_string(&old, &result.utf16_edits).unwrap(),
        new
    );

    let mut doc = ShadowDoc::new(DocId(11), &old);
    let delta = doc.observe(&new).unwrap().expect("delta");
    assert_eq!(doc.metrics.block_diffs, 1);
    assert_eq!(apply_edits_to_string(&old, &delta.edits).unwrap(), new);
    assert_eq!(doc.text(), new);
    assert_eq!(doc.content_hash(), hash_rope(&doc.rope));
    assert_eq!(doc.len_utf16() as usize, utf16_len_str(&new));
}

#[test]
fn diff_matches_on_single_line_megabyte_json() {
    // One huge line with scattered value changes: no line tokens to
    // speak of, block tier must still reconstruct exactly.
    let mut old = String::from("{");
    for i in 0..20_000 {
        old.push_str(&format!("\"key{i}\":{i},"));
    }
    old.push('}');
    let mut new = old.clone();
    for key in ["\"key100\":", "\"key9999\":", "\"key19999\":"] {
        let at = new.find(key).unwrap() + key.len();
        let end = new[at..].find(',').unwrap() + at;
        new.replace_range(at..end, "424242");
    }
    let config = DocumentConfig::default();
    let rope = Rope::from_str(&old);
    let mut scratch = DiffScratch::new();
    let result = diff_ropes(&rope, &new, &config, &mut scratch);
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
fn observe_pending_equal_length_report_still_gates_sends() {
    // W3-review F4 residual, pinned so it is not "fixed" the wrong way:
    // a length report equal to the mirror is NOT a no-op. The Editor may
    // have replaced text without changing length ("abc" -> "abd"), so the
    // mirror must stay pending and gate sends/apply_local until a drain
    // proves the value equal. MirrorNotAhead (growth-only in DocSync.tla)
    // is a documented deviation: shrink reports also set pending.
    let mut doc = ShadowDoc::new(DocId(7), "abc");
    let before = doc.rev;
    doc.observe_pending(3);
    assert!(doc.pending, "equal-length report must set pending");
    assert_eq!(doc.prepare_send(), None, "sends gated while pending");
    assert_eq!(
        doc.apply_local(&[TextEdit::insert(0, "Z")])
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(doc.rev, before, "no revision bump from a length report");
    doc.assert_invariants();

    // Drain proving equality clears pending without a revision bump. The
    // send gate is then open (not pending), though there is nothing new to
    // send until an edit advances the revision.
    assert!(doc.drain("abc").unwrap().is_none());
    assert!(!doc.pending);
    assert_eq!(doc.rev, before);
    assert_eq!(
        doc.prepare_send(),
        None,
        "rev == server_rev: nothing to send"
    );
    doc.observe("abcd").unwrap();
    assert_eq!(
        doc.prepare_send(),
        Some(doc.rev),
        "gate open once an edit lands"
    );
    doc.assert_invariants();

    // Growth, then shrink: both are pending and both drain exactly.
    doc.observe_pending(7);
    assert!(doc.pending);
    assert!(doc.drain("abcdefg").unwrap().is_some());
    doc.assert_invariants();
    doc.observe_pending(2);
    assert!(
        doc.pending,
        "shrink report sets pending (documented MirrorNotAhead deviation)"
    );
    assert!(doc.drain("ab").unwrap().is_some());
    assert_eq!(doc.text(), "ab");
    assert!(!doc.pending);
    doc.assert_invariants();
}
