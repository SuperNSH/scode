//! Divan microbenchmarks for `scode-proto` hot paths (100 §4:
//! microbenches explain regressions; they carry no budget numbers).
//!
//! Construction is hoisted out of every timed loop: inputs are
//! built before `bench_local`, or generated untimed per iteration
//! via `with_inputs` where the operation mutates its input
//! (`coalesce_edits`). The loop body is only the measured call.
//!
//! Run: `cargo bench -p scode-proto`

use divan::Bencher;
use scode_proto::*;
use std::hint::black_box;

fn main() {
    divan::main();
}

/// Range validation against a 256 KiB document (the diff cap).
#[divan::bench]
fn range_validation(bencher: Bencher) {
    let range = ByteRange::new_unchecked_ordered(1_000, 2_000);
    bencher.bench_local(move || match black_box(range).validate(256 * 1024) {
        Ok(validated) => black_box(validated.len()),
        Err(_) => 0,
    });
}

fn bench_new_len_utf16(bencher: Bencher, edit: TextEdit) {
    bencher.bench_local(move || black_box(&edit).new_len_utf16());
}

/// UTF-16 length of replacement text with CJK + emoji surrogate pairs
/// (the 23 B mixed fixture below, under its original bench name).
#[divan::bench]
fn text_edit_new_len_utf16(bencher: Bencher) {
    let edit = TextEdit::insert(0, "hello \u{4e16}\u{754c} \u{1f980} scode");
    bench_new_len_utf16(bencher, edit);
}

/// UTF-16 units in 4096 B of ASCII.
#[divan::bench]
fn utf16_len_ascii_4kib(bencher: Bencher) {
    bench_new_len_utf16(bencher, TextEdit::insert(0, "a".repeat(4096)));
}

/// UTF-16 units in ~4 KiB of CJK (1365 x 3 B = 4095 B).
#[divan::bench]
fn utf16_len_cjk_4kib(bencher: Bencher) {
    bench_new_len_utf16(bencher, TextEdit::insert(0, "\u{4e2d}".repeat(1365)));
}

/// UTF-16 units in 4096 B of emoji (1024 x 4 B, surrogate pairs).
#[divan::bench]
fn utf16_len_emoji_4kib(bencher: Bencher) {
    bench_new_len_utf16(bencher, TextEdit::insert(0, "\u{1f980}".repeat(1024)));
}

/// UTF-16 units in the 23 B mixed fixture: ASCII + CJK + emoji.
#[divan::bench]
fn utf16_len_mixed_23b(bencher: Bencher) {
    let edit = TextEdit::insert(0, "hello \u{4e16}\u{754c} \u{1f980} scode");
    bench_new_len_utf16(bencher, edit);
}

fn sample_delta(edits: EditList) -> DocDelta {
    DocDelta::new(
        DocId(1),
        Revision::ZERO,
        Revision::ZERO.next(),
        ChangeOrigin::UserTyping,
        edits,
        100,
    )
}

/// Single-edit delta validation (edit stays in SmallVec inline storage).
#[divan::bench]
fn doc_delta_single_edit(bencher: Bencher) {
    let edits: EditList = [TextEdit::insert(10, "x")].into_iter().collect();
    let delta = sample_delta(edits);
    bencher.bench_local(move || match black_box(&delta).validate_edits() {
        Ok(()) => black_box(delta.edits.len() as u32),
        Err(_) => 0,
    });
}

/// Multi-edit delta validation (edits spill past the 2-slot inline capacity).
#[divan::bench]
fn doc_delta_multi_edit(bencher: Bencher) {
    let edits: EditList = [
        TextEdit::replace(0, 3, "aa").unwrap(),
        TextEdit::insert(10, "bbbb"),
        TextEdit::delete(20, 25).unwrap(),
        TextEdit::insert(30, "\u{1f980}"),
    ]
    .into_iter()
    .collect();
    let delta = sample_delta(edits);
    bencher.bench_local(move || match black_box(&delta).validate_edits() {
        Ok(()) => black_box(delta.edits.len() as u32),
        Err(_) => 0,
    });
}

fn adjacent_edits(k: u32) -> EditList {
    (0..k).map(|_| TextEdit::insert(5, "x")).collect()
}

fn disjoint_edits(k: u32) -> EditList {
    (0..k).map(|i| TextEdit::insert(i * 10, "x")).collect()
}

/// Coalescing 2 adjacent inserts at one offset.
#[divan::bench]
fn coalesce_edits_adjacent_k2(bencher: Bencher) {
    bencher
        .with_inputs(|| adjacent_edits(2))
        .bench_local_values(|mut edits| {
            coalesce_edits(black_box(&mut edits));
            black_box(edits.len())
        });
}

/// Coalescing 10 adjacent inserts at one offset.
#[divan::bench]
fn coalesce_edits_adjacent_k10(bencher: Bencher) {
    bencher
        .with_inputs(|| adjacent_edits(10))
        .bench_local_values(|mut edits| {
            coalesce_edits(black_box(&mut edits));
            black_box(edits.len())
        });
}

/// Coalescing 100 adjacent inserts at one offset (one long run).
#[divan::bench]
fn coalesce_edits_adjacent_k100(bencher: Bencher) {
    bencher
        .with_inputs(|| adjacent_edits(100))
        .bench_local_values(|mut edits| {
            coalesce_edits(black_box(&mut edits));
            black_box(edits.len())
        });
}

/// Coalescing 100 disjoint inserts (no mergeable pair; input untouched).
#[divan::bench]
fn coalesce_edits_disjoint_k100(bencher: Bencher) {
    bencher
        .with_inputs(|| disjoint_edits(100))
        .bench_local_values(|mut edits| {
            coalesce_edits(black_box(&mut edits));
            black_box(edits.len())
        });
}

/// Applying one layered-settings patch to a default configuration.
#[divan::bench]
fn config_merge(bencher: Bencher) {
    let patch = WorkspaceConfigPatch {
        document: Some(DocumentConfigPatch {
            diff_byte_cap: Some(128 * 1024),
            ..DocumentConfigPatch::default()
        }),
        editor: Some(EditorConfigPatch {
            tab_size: Some(2),
            soft_wrap: Some(true),
            ..EditorConfigPatch::default()
        }),
        schema_version: Some(1),
    };
    let mut config = WorkspaceConfig::default();
    bencher.bench_local(move || {
        config.merge_override(black_box(&patch));
        black_box(config.editor.tab_size)
    });
}

/// JSON serialize + parse round-trip of a one-edit delta. The delta
/// and its JSON form are hoisted; the loop parses and re-serializes.
#[divan::bench]
fn json_round_trip_doc_delta(bencher: Bencher) {
    let edits: EditList = [TextEdit::replace(1, 4, "hello").unwrap()]
        .into_iter()
        .collect();
    let delta = sample_delta(edits);
    let json = serde_json::to_string(&delta).unwrap();
    bencher.bench_local(|| {
        let back: DocDelta = serde_json::from_str(black_box(&json)).unwrap();
        black_box(serde_json::to_string(black_box(&back)).unwrap().len())
    });
}
