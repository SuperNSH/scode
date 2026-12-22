//! Divan benchmarks for `scode-doc` hot paths (see
//! `docs/prd/040-editor-substrate.md` §8 budgets). Compile with
//! `cargo bench -p scode-doc --no-run`; run with `cargo bench -p
//! scode-doc`. Toggle benches alternate between two texts so the
//! mirror always has a real edit to apply.

use scode_doc::{DiffScratch, Rope, ShadowDoc, diff_ropes};
use scode_proto::{DocId, DocumentConfig, TextEdit};

fn main() {
    divan::main();
}

/// Multi-line ASCII text of at most `target` bytes (line-aligned).
fn make_text(target: usize) -> String {
    let mut text = String::with_capacity(target);
    let mut i = 0usize;
    loop {
        let line = format!("line {i:06} some reasonably ordinary content\n");
        if text.len() + line.len() > target {
            break;
        }
        text.push_str(&line);
        i += 1;
    }
    text
}

/// Multi-line text mixing CJK and 4-byte emoji, at most `target` bytes.
fn make_unicode_text(target: usize) -> String {
    let mut text = String::with_capacity(target);
    let mut i = 0usize;
    loop {
        let line = format!("行 {i:06} \u{1f980} some \u{4e2d}\u{6587} content\n");
        if text.len() + line.len() > target {
            break;
        }
        text.push_str(&line);
        i += 1;
    }
    text
}

/// Text identical to `text` except one char near the middle.
fn single_char_variant(text: &str) -> String {
    let mut variant = text.to_owned();
    let mut at = variant.len() / 2;
    while at > 0 && !variant.is_char_boundary(at) {
        at -= 1;
    }
    let ch = variant[at..].chars().next().expect("non-empty half");
    let replacement = if ch == 'Z' { "Y" } else { "Z" };
    variant.replace_range(at..at + ch.len_utf8(), replacement);
    variant
}

/// Text identical to `text` except five scattered word changes.
fn scattered_variant(text: &str) -> String {
    let mut variant = text.to_owned();
    for fraction in [1usize, 3, 5, 7, 9] {
        let from = variant.len() * fraction / 10;
        if let Some(rel) = variant[from..].find("some") {
            let at = from + rel;
            variant.replace_range(at..at + 4, "s0me");
        }
    }
    variant
}

#[divan::bench(args = [1_024, 65_536, 262_144, 1_048_576])]
fn observe_single_char(bencher: divan::Bencher, size: usize) {
    let text_a = make_text(size);
    let text_b = single_char_variant(&text_a);
    let mut doc = ShadowDoc::new(DocId(1), &text_a);
    let mut show_b = true;
    bencher.bench_local(move || {
        let target = if show_b { &text_b } else { &text_a };
        show_b = !show_b;
        divan::black_box(doc.observe(target).unwrap());
    });
}

#[divan::bench(args = [65_536, 262_144])]
fn observe_scattered_edits(bencher: divan::Bencher, size: usize) {
    let text_a = make_text(size);
    let text_b = scattered_variant(&text_a);
    let mut doc = ShadowDoc::new(DocId(2), &text_a);
    let mut show_b = true;
    bencher.bench_local(move || {
        let target = if show_b { &text_b } else { &text_a };
        show_b = !show_b;
        divan::black_box(doc.observe(target).unwrap());
    });
}

#[divan::bench(args = [65_536, 262_144])]
fn observe_echo_reconcile(bencher: divan::Bencher, size: usize) {
    let text_a = make_text(size);
    let mut at_byte = text_a.len() / 2;
    while at_byte > 0 && !text_a.is_char_boundary(at_byte) {
        at_byte -= 1;
    }
    let mut text_b = text_a.clone();
    text_b.insert(at_byte, 'Z');
    let mut doc = ShadowDoc::new(DocId(3), &text_a);
    let at_utf16 = doc.byte_to_utf16(at_byte as u32).unwrap();
    let mut show_b = true;
    bencher.bench_local(move || {
        if show_b {
            // Programmatic insert, then the Editor echo of it.
            divan::black_box(doc.apply_local(&[TextEdit::insert(at_utf16, "Z")]).unwrap());
            divan::black_box(doc.observe(&text_b).unwrap());
        } else {
            // Programmatic delete of that char, then its echo.
            let delete = TextEdit::replace(at_utf16, at_utf16 + 1, "").unwrap();
            divan::black_box(doc.apply_local(&[delete]).unwrap());
            divan::black_box(doc.observe(&text_a).unwrap());
        }
        show_b = !show_b;
    });
}

#[divan::bench(args = [1_048_576, 10_485_760])]
fn diff_block_mode(bencher: divan::Bencher, size: usize) {
    let text_a = make_text(size);
    let text_b = scattered_variant(&text_a);
    let rope_a = Rope::from_str(&text_a);
    let rope_b = Rope::from_str(&text_b);
    let config = DocumentConfig::default();
    let mut scratch = DiffScratch::new();
    let mut show_b = true;
    bencher.bench_local(move || {
        let result = if show_b {
            diff_ropes(&rope_a, &text_b, &config, &mut scratch)
        } else {
            diff_ropes(&rope_b, &text_a, &config, &mut scratch)
        };
        show_b = !show_b;
        divan::black_box(result);
    });
}

#[divan::bench]
fn coords_utf16_ascii(bencher: divan::Bencher) {
    let text = make_text(262_144);
    let doc = ShadowDoc::new(DocId(4), &text);
    let offsets: Vec<u32> = (0..text.len() as u32).step_by(977).collect();
    bencher.bench_local(move || {
        let mut acc = 0u32;
        for &byte in &offsets {
            acc ^= doc.byte_to_utf16(byte).unwrap();
            acc ^= doc.utf16_to_byte(byte).unwrap();
        }
        divan::black_box(acc);
    });
}

#[divan::bench]
fn coords_utf16_unicode(bencher: divan::Bencher) {
    let text = make_unicode_text(262_144);
    let doc = ShadowDoc::new(DocId(5), &text);
    let mut offsets: Vec<u32> = text
        .char_indices()
        .enumerate()
        .filter(|(index, _)| index % 251 == 0)
        .map(|(_, (byte, _))| byte as u32)
        .collect();
    offsets.push(text.len() as u32);
    bencher.bench_local(move || {
        let mut acc = 0u32;
        for &byte in &offsets {
            acc ^= doc.byte_to_utf16(byte).unwrap();
            let units = doc.byte_to_utf16(byte).unwrap();
            acc ^= doc.utf16_to_byte(units).unwrap();
        }
        divan::black_box(acc);
    });
}

#[divan::bench]
fn batch_5k_diagnostics_coords(bencher: divan::Bencher) {
    let text = make_text(262_144);
    let doc = ShadowDoc::new(DocId(6), &text);
    let starts = doc.line_starts();
    let step = (starts.len() / 5000).max(1);
    let offsets: Vec<u32> = starts.iter().step_by(step).take(5000).copied().collect();
    let mut out: Vec<scode_proto::LineCol> = Vec::with_capacity(offsets.len());
    bencher.bench_local(move || {
        doc.batch_byte_to_line_col(&offsets, &mut out).unwrap();
        divan::black_box(&out);
    });
}

#[divan::bench]
fn snapshot_clone(bencher: divan::Bencher) {
    let text = make_text(262_144);
    let doc = ShadowDoc::new(DocId(7), &text);
    bencher.bench_local(move || {
        divan::black_box(doc.snapshot());
    });
}
