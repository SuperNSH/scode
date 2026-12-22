//! Divan benchmarks for scode-syntax against the budgets in
//! docs/prd/050-syntax-intel.md section 8. Fixtures are generated
//! in-crate (deterministic 1k/10k-line Rust sources); grammars and
//! packs come from the real scode-languages builtin packs via the
//! dev-dependency edge (see Cargo.toml). Run:
//!   cargo bench -p scode-syntax
//! Input construction is hoisted out of timed loops: `with_inputs`
//! factories prepare a fresh document per iteration untimed, so
//! each timed body is only the measured operation.

use divan::Bencher;
use scode_syntax::{ByteRange, Document, Pack, Registry, input_edit};
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

fn main() {
    divan::main();
}

/// Registry with the real builtin packs (rust, json).
fn builtin_registry() -> Registry {
    let mut registry = Registry::new();
    scode_languages::register_all(&mut registry).unwrap();
    registry
}

/// Deterministic Rust source with exactly `lines` lines (6-line
/// functions plus trailing comment padding for the remainder).
fn rust_source(lines: usize) -> String {
    let mut out = String::with_capacity(lines * 40);
    let functions = lines / 6;
    for i in 0..functions {
        out.push_str(&format!(
            "fn function_{i:04}() -> i32 {{\n    let value_{i} = {i};\n    let text = \"generated bench source {i}\";\n    // comment {i}\n    value_{i}\n}}\n"
        ));
    }
    for _ in functions * 6..lines {
        out.push_str("// bench padding\n");
    }
    out
}

/// 100 byte positions spread over `text`, snapped down to char
/// boundaries.
fn spread_positions(text: &str) -> Vec<u32> {
    (0..100)
        .map(|k| {
            let mut pos = text.len() * k / 101;
            while pos > 0 && !text.is_char_boundary(pos) {
                pos -= 1;
            }
            u32::try_from(pos).unwrap_or(u32::MAX)
        })
        .collect()
}

/// Initial highlight of a 1k-line file: open + parse + highlight
/// the full range. Budget: <= 30 ms (050 section 8).
#[divan::bench]
fn initial_highlight_1k_lines(bencher: Bencher) {
    let registry = builtin_registry();
    let rust = registry.by_name("rust").unwrap();
    let text = rust_source(1_000);
    bencher.bench_local(move || {
        let doc = Document::open(&registry, rust, &text).unwrap();
        let batch = doc.highlight(
            ByteRange {
                start: 0,
                end: doc.len_bytes(),
            },
            Duration::from_secs(60),
        );
        black_box(batch.tokens.len())
    });
}

/// Incremental reparse after a 1-character insert, over 100 edit
/// positions cycled via with_inputs (each iteration gets a fresh
/// parsed document from the untimed factory). Budget: <= 8 ms p95.
#[divan::bench]
fn incremental_reparse_1char_1k(bencher: Bencher) {
    let registry = Arc::new(builtin_registry());
    let rust = registry.by_name("rust").unwrap();
    let text = rust_source(1_000);
    let positions = Arc::new(spread_positions(&text));
    let counter = Arc::new(AtomicUsize::new(0));
    bencher
        .with_inputs(move || {
            let n = counter.fetch_add(1, Ordering::Relaxed);
            let pos = positions[n % positions.len()];
            let mut new_text = text.clone();
            new_text.insert(pos as usize, 'x');
            let edit = input_edit(
                &text,
                ByteRange {
                    start: pos,
                    end: pos,
                },
                "x",
            )
            .unwrap();
            let doc = Document::open(&registry, rust, &text).unwrap();
            (doc, new_text, edit)
        })
        .bench_local_values(|(mut doc, new_text, edit)| {
            doc.edited(black_box(&[edit]));
            let changed = doc.reparse(&new_text).unwrap();
            black_box(changed.len())
        });
}

/// Fold query over a 1k-line file. Budget: <= 1 ms.
#[divan::bench]
fn fold_query_1k(bencher: Bencher) {
    let registry = builtin_registry();
    let rust = registry.by_name("rust").unwrap();
    let text = rust_source(1_000);
    let doc = Document::open(&registry, rust, &text).unwrap();
    bencher.bench_local(|| black_box(doc.folds().unwrap().len()));
}

/// Compiling and registering one builtin pack (rust: grammar
/// queries for highlights, folds and brackets). Budget: <= 5 ms.
#[divan::bench]
fn register_pack(bencher: Bencher) {
    bencher
        .with_inputs(|| scode_languages::builtin_packs().unwrap()[0].clone())
        .bench_local_values(|spec| {
            let (pack, warnings) = Pack::compile(spec).unwrap();
            let mut registry = Registry::new();
            registry.register(pack).unwrap();
            black_box(warnings.len())
        });
}

/// A highlight call with a 1 ms budget over a 10k-line document
/// must return a partial batch quickly (first line guaranteed,
/// continuation via next_from). Budget: 100% of calls return
/// within budget with at least one token (050 section 8); the
/// bench measures the single-slice call latency, the acceptance
/// test in scode-languages proves the progress contract.
#[divan::bench]
fn highlight_slice_budget_respected(bencher: Bencher) {
    let registry = builtin_registry();
    let rust = registry.by_name("rust").unwrap();
    let text = rust_source(10_000);
    let doc = Document::open(&registry, rust, &text).unwrap();
    let full = ByteRange {
        start: 0,
        end: doc.len_bytes(),
    };
    bencher.bench_local(|| {
        let batch = doc.highlight(full, Duration::from_millis(1));
        black_box((batch.tokens.len(), batch.complete, batch.next_from))
    });
}

/// edited() with 100 edits recorded back-to-back: record-only
/// means this is O(edits) tree edits with no parse (see also the
/// parse_count assertion in the acceptance tests).
#[divan::bench]
fn edited_record_only_100(bencher: Bencher) {
    let registry = Arc::new(builtin_registry());
    let rust = registry.by_name("rust").unwrap();
    let text = rust_source(1_000);
    bencher
        .with_inputs(move || {
            let edit = input_edit(&text, ByteRange { start: 0, end: 0 }, "x").unwrap();
            let doc = Document::open(&registry, rust, &text).unwrap();
            (doc, edit)
        })
        .bench_local_values(|(mut doc, edit)| {
            for _ in 0..100 {
                doc.edited(black_box(&[edit]));
            }
            black_box(doc.pending_edit_count())
        });
}

/// brackets_at on a 1k-line document (first '{'). Pre-cache this
/// collected bracket tokens from the whole document per call.
#[divan::bench]
fn brackets_at_1k(bencher: Bencher) {
    let registry = builtin_registry();
    let rust = registry.by_name("rust").unwrap();
    let text = rust_source(1_000);
    let doc = Document::open(&registry, rust, &text).unwrap();
    let offset = text.find('{').unwrap() as u32;
    bencher.bench_local(|| black_box(doc.brackets_at(offset).unwrap().map(|p| p.1.start)));
}

/// input_edit for an insertion at the very end of a 1k-line file:
/// point computation must scan to the end (single pass post-fix).
#[divan::bench]
fn input_edit_at_end_1k(bencher: Bencher) {
    let text = rust_source(1_000);
    let end = text.len() as u32;
    bencher.bench_local(|| {
        let edit = input_edit(&text, ByteRange { start: end, end }, "x").unwrap();
        black_box(edit.new_end_byte)
    });
}

/// folds_in over a 4 KB viewport window of a 1k-line file
/// (W8 opt #4; whole-document folds() is fold_query_1k above).
#[divan::bench]
fn fold_query_1k_viewport(bencher: Bencher) {
    let registry = builtin_registry();
    let rust = registry.by_name("rust").unwrap();
    let text = rust_source(1_000);
    let doc = Document::open(&registry, rust, &text).unwrap();
    let window = ByteRange {
        start: 0,
        end: 4_000,
    };
    bencher.bench_local(|| black_box(doc.folds_in(window).unwrap().len()));
}
