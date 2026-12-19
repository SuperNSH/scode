use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use scode_syntax::{ByteRange, ChangedRanges, Document, LanguageId, Registry, input_edit};
use std::time::Duration;

const LANGS: [&str; 3] = ["rust", "typescript", "json"];

const RUST_BASE: &str = "fn alpha(a: i64, b: i64) -> i64 {\n    let value = a + b;\n    if value > 0 {\n        value * 2\n    } else {\n        value - 1\n    }\n}\n\nfn beta(items: &[i64]) -> i64 {\n    let mut total = 0;\n    for item in items {\n        total += *item;\n    }\n    total\n}\n";

const TS_BASE: &str = "function alpha(a: number, b: number): number {\n  const value = a + b;\n  if (value > 0) {\n    return value * 2;\n  }\n  return value - 1;\n}\n\nfunction beta(items: number[]): number {\n  let total = 0;\n  for (const item of items) {\n    total += item;\n  }\n  return total;\n}\n";

const JSON_BASE: &str = "{\n  \"items\": [1, 2, 3],\n  \"meta\": {\n    \"name\": \"fixture\",\n    \"ok\": true\n  }\n}\n";

const BASES: [&str; 3] = [RUST_BASE, TS_BASE, JSON_BASE];

const INSERTS: &[&str] = &[
    "x", "é", "🦀", "\"", "/*", "*/", "//", "(", ")", "{", "}", "[", "]", ";", "\n", " ", "", "fn ",
];

const CASES: usize = 20_000;
const SEED: u64 = 0x5370_2026_1217;

type Batch = Vec<(u16, u8, usize)>;

struct World {
    registry: Registry,
    langs: [LanguageId; 3],
}

fn world() -> World {
    let mut registry = Registry::new();
    let warnings = scode_languages::register_all(&mut registry).expect("register builtin packs");
    assert!(warnings.is_empty(), "builtin warnings: {warnings:?}");
    let langs = LANGS.map(|name| registry.by_name(name).expect("builtin pack"));
    World { registry, langs }
}

fn deterministic_runner() -> TestRunner {
    let seed: Vec<u8> = std::iter::repeat_n(SEED.to_le_bytes(), 4)
        .flatten()
        .collect();
    TestRunner::new_with_rng(
        Config::default(),
        TestRng::from_seed(RngAlgorithm::ChaCha, &seed),
    )
}

#[derive(Clone, Copy, Default)]
struct Stats {
    cases: usize,
    edits: usize,
    reparses: usize,
    from_clean: usize,
    from_error: usize,
    clean_results: usize,
    error_results: usize,
    sexp_divergences: usize,
    stale_errors: usize,
}

fn floor_boundary(text: &str, mut pos: usize) -> usize {
    pos = pos.min(text.len());
    while pos > 0 && !text.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

fn end_boundary(text: &str, start: usize, mut end: usize) -> usize {
    end = end.min(text.len());
    while end > start && !text.is_char_boundary(end) {
        end -= 1;
    }
    end.max(start)
}

fn plan_edit(
    model: &str,
    at_seed: u16,
    remove_seed: u8,
    insert_idx: usize,
) -> (usize, usize, &'static str) {
    let at = floor_boundary(model, (at_seed as usize) % (model.len() + 1));
    let end = end_boundary(model, at, at.saturating_add(remove_seed as usize));
    let insert = INSERTS[insert_idx % INSERTS.len()];
    (at, end, insert)
}

fn check_oracle(
    world: &World,
    lang: usize,
    doc: &Document,
    model: &str,
    previous_had_error: bool,
    stats: &mut Stats,
    first_divergence: &mut Option<String>,
) {
    let fresh = Document::open(&world.registry, world.langs[lang], model).expect("fresh open");
    let nodes = doc.syntax_nodes();
    let fresh_nodes = fresh.syntax_nodes();
    let len = model.len() as u32;
    for node in nodes.iter().chain(fresh_nodes.iter()) {
        assert!(
            node.range.start <= node.range.end && node.range.end <= len,
            "node range outside text for lang {} in {model:?}: {node:?}",
            LANGS[lang]
        );
    }
    stats.reparses += 1;
    if previous_had_error {
        stats.from_error += 1;
    } else {
        stats.from_clean += 1;
    }
    if !doc.has_error() {
        stats.clean_results += 1;
        assert!(
            !fresh.has_error(),
            "error-free incremental tree for text a fresh parse rejects, lang {}: {model:?}",
            LANGS[lang]
        );
        assert_eq!(
            doc.sexp(),
            fresh.sexp(),
            "error-free incremental tree differs from fresh, lang {}: {model:?}",
            LANGS[lang]
        );
        assert_eq!(
            nodes, fresh_nodes,
            "error-free incremental node ranges differ from fresh, lang {}: {model:?}",
            LANGS[lang]
        );
        return;
    }
    stats.error_results += 1;
    if !fresh.has_error() {
        assert!(
            previous_had_error,
            "error tree for error-free text from an error-free tree, lang {}: {model:?}",
            LANGS[lang]
        );
        stats.stale_errors += 1;
    }
    if doc.sexp() != fresh.sexp() {
        stats.sexp_divergences += 1;
        if first_divergence.is_none() {
            *first_divergence = Some(format!(
                "lang {} model={model:?}\n  seeded={}\n  fresh={}",
                LANGS[lang],
                doc.sexp(),
                fresh.sexp()
            ));
        }
    }
}

fn run_case(
    world: &World,
    lang: usize,
    batches: &[Batch],
    stats: &mut Stats,
    first_divergence: &mut Option<String>,
) {
    let mut model = BASES[lang].to_string();
    let mut doc = Document::open(&world.registry, world.langs[lang], &model).expect("open");
    stats.cases += 1;
    for batch in batches {
        for &(at_seed, remove_seed, insert_idx) in batch {
            let (at, end, insert) = plan_edit(&model, at_seed, remove_seed, insert_idx);
            let edit = input_edit(
                &model,
                ByteRange {
                    start: at as u32,
                    end: end as u32,
                },
                insert,
            )
            .expect("input_edit");
            doc.edited(std::slice::from_ref(&edit));
            model.replace_range(at..end, insert);
            stats.edits += 1;
        }
        let previous_had_error = doc.has_error();
        let parses_before = doc.parse_count();
        doc.reparse(&model).expect("reparse");
        assert_eq!(
            doc.parse_count(),
            parses_before + 1,
            "one reparse per batch for lang {}: {model:?}",
            LANGS[lang]
        );
        check_oracle(
            world,
            lang,
            &doc,
            &model,
            previous_had_error,
            stats,
            first_divergence,
        );
    }
}

#[test]
fn w70_seeded_tree_oracle_holds_over_20000_random_multi_edits() {
    let world = world();
    let mut runner = deterministic_runner();
    let strategy = (
        0usize..3,
        prop::collection::vec(
            prop::collection::vec((0u16..2048, 0u8..6, 0usize..INSERTS.len()), 1..=3),
            1..=4,
        ),
    );
    let mut stats = Stats::default();
    let mut first_divergence = None;
    for _ in 0..CASES {
        let tree = strategy.new_tree(&mut runner).expect("strategy tree");
        let (lang, batches) = tree.current();
        run_case(&world, lang, &batches, &mut stats, &mut first_divergence);
    }
    eprintln!(
        "w70 oracle: cases={} edits={} reparses={} from_clean={} from_error={} clean_results={} error_results={} error_sexp_divergences={} (of which stale errors {}) seed={SEED:#x}",
        stats.cases,
        stats.edits,
        stats.reparses,
        stats.from_clean,
        stats.from_error,
        stats.clean_results,
        stats.error_results,
        stats.sexp_divergences,
        stats.stale_errors
    );
    if let Some(divergence) = first_divergence {
        eprintln!("w70 first error-text sexp divergence (allowed): {divergence}");
    }
    assert!(
        stats.from_clean > 0 && stats.from_error > 0,
        "both previous-tree states must be exercised"
    );
    assert!(
        stats.clean_results > 0 && stats.error_results > 0,
        "both result classes must be exercised"
    );
}

fn assert_well_formed(changed: &ChangedRanges, len: usize, context: &str) {
    let mut previous_end: Option<u32> = None;
    for range in changed {
        assert!(
            range.start <= range.end && range.end as usize <= len,
            "changed range {range:?} outside text in {context}"
        );
        if let Some(previous_end) = previous_end {
            assert!(
                range.start > previous_end,
                "changed ranges {changed:?} overlap or are unordered in {context}"
            );
        }
        previous_end = Some(range.end);
    }
}

fn covers(changed: &ChangedRanges, byte: usize) -> bool {
    changed
        .iter()
        .any(|range| range.start as usize <= byte && byte < range.end as usize)
}

fn assert_changed_ranges_cover_edit(
    changed: &ChangedRanges,
    edit_start: usize,
    edit_new_end: usize,
    model: &str,
    context: &str,
) -> bool {
    assert_well_formed(changed, model.len(), context);
    for byte in edit_start..edit_new_end {
        assert!(
            covers(changed, byte),
            "changed ranges {changed:?} do not cover inserted byte {byte} in {context}: {model:?}"
        );
    }
    if edit_new_end == edit_start {
        assert!(
            changed
                .iter()
                .any(|range| range.start as usize <= edit_start && edit_start <= range.end as usize),
            "changed ranges {changed:?} do not touch deleted byte {edit_start} in {context}: {model:?}"
        );
    }
    changed
        .iter()
        .any(|range| (range.start as usize) < edit_start || range.end as usize > edit_new_end)
}

fn broken_fixture(lang: usize) -> String {
    let mut broken = BASES[lang].to_string();
    let (at, marker) = match lang {
        2 => (broken.find('[').expect("json bracket") + 1, "\""),
        _ => (broken.find("value").expect("value token") + 2, "/*"),
    };
    broken.insert_str(floor_boundary(&broken, at), marker);
    broken
}

#[test]
fn w70_changed_ranges_after_error_state_edit_cover_edit_and_stay_in_text() {
    let world = world();
    let mut runner = deterministic_runner();
    let inserts: Vec<&str> = INSERTS
        .iter()
        .copied()
        .filter(|insert| !insert.is_empty())
        .collect();
    let strategy = (0usize..3, 0u16..2048, 0u8..6, 0usize..inserts.len());
    let mut enlarged_from_error = 0usize;
    let mut enlarged_from_clean = 0usize;
    for case in 0..4_000usize {
        let tree = strategy.new_tree(&mut runner).expect("strategy tree");
        let (lang, at_seed, remove_seed, insert_idx) = tree.current();
        let error_state = case % 2 == 0;
        let mut model = if error_state {
            broken_fixture(lang)
        } else {
            BASES[lang].to_string()
        };
        let mut doc = Document::open(&world.registry, world.langs[lang], &model).expect("open");
        assert_eq!(
            doc.has_error(),
            error_state,
            "fixture state for lang {}",
            LANGS[lang]
        );
        let insert = inserts[insert_idx];
        let at = floor_boundary(&model, (at_seed as usize) % (model.len() + 1));
        let end = end_boundary(&model, at, at.saturating_add(remove_seed as usize));
        let edit = input_edit(
            &model,
            ByteRange {
                start: at as u32,
                end: end as u32,
            },
            insert,
        )
        .expect("input_edit");
        doc.edited(std::slice::from_ref(&edit));
        model.replace_range(at..end, insert);
        let changed = doc.reparse(&model).expect("reparse");
        let context = format!(
            "{} {}",
            LANGS[lang],
            if error_state {
                "error-state"
            } else {
                "clean-state"
            }
        );
        let enlarged = assert_changed_ranges_cover_edit(
            &changed,
            edit.start_byte,
            edit.new_end_byte,
            &model,
            &context,
        );
        if enlarged {
            if error_state {
                enlarged_from_error += 1;
            } else {
                enlarged_from_clean += 1;
            }
        }
    }
    eprintln!(
        "w70 changed ranges: 4000 edits (2000 error-state, 2000 clean-state); enlarged beyond the edit: error-state {enlarged_from_error}, clean-state {enlarged_from_clean}"
    );
}

#[test]
fn w70_changed_ranges_cover_every_edit_of_a_revision_gap() {
    let world = world();
    let mut model = RUST_BASE.to_string();
    let mut doc = Document::open(&world.registry, world.langs[0], &model).expect("open");
    let first = input_edit(&model, ByteRange { start: 0, end: 0 }, "// gap\n").expect("edit");
    doc.edited(std::slice::from_ref(&first));
    model.insert_str(0, "// gap\n");
    let tail = model.len() as u32;
    let second = input_edit(
        &model,
        ByteRange {
            start: tail,
            end: tail,
        },
        "// tail\n",
    )
    .expect("edit");
    doc.edited(std::slice::from_ref(&second));
    model.push_str("// tail\n");
    assert_eq!(doc.pending_edit_count(), 2);
    let changed = doc.reparse(&model).expect("reparse");
    assert_eq!(doc.parse_count(), 2, "one reparse resolves the gap");
    assert_well_formed(&changed, model.len(), "revision gap");
    assert!(covers(&changed, 2), "{changed:?} must cover the first edit");
    assert!(
        covers(&changed, tail as usize + 2),
        "{changed:?} must cover the second edit"
    );
}

fn differential_views(doc: &Document, fresh: &Document, step: usize, model: &str) {
    let folds = doc.folds().expect("doc folds");
    let fresh_folds = fresh.folds().expect("fresh folds");
    assert_eq!(folds, fresh_folds, "folds differ at step {step}: {model:?}");
    let range = ByteRange {
        start: 0,
        end: doc.len_bytes(),
    };
    assert_eq!(
        doc.folds_in(range).expect("doc folds_in"),
        fresh.folds_in(range).expect("fresh folds_in"),
        "folds_in differ at step {step}: {model:?}"
    );
    let batch = doc.highlight(range, Duration::from_secs(60));
    let fresh_batch = fresh.highlight(range, Duration::from_secs(60));
    assert!(
        batch.complete && fresh_batch.complete,
        "highlight must complete at step {step}"
    );
    assert_eq!(
        batch.tokens, fresh_batch.tokens,
        "highlight tokens differ at step {step}: {model:?}"
    );
    for offset in 0..=doc.len_bytes() {
        assert_eq!(
            doc.brackets_at(offset).expect("doc brackets"),
            fresh.brackets_at(offset).expect("fresh brackets"),
            "brackets_at({offset}) differs at step {step}: {model:?}"
        );
    }
}

#[test]
fn w70_views_after_200_error_state_edits_equal_fresh() {
    let world = world();
    let lang = 0;
    let mut model = RUST_BASE.to_string();
    let inserted = model.find("value").expect("value token") + 2;
    model.insert(inserted, '"');
    let mut doc = Document::open(&world.registry, world.langs[lang], &model).expect("open");
    assert!(
        doc.has_error(),
        "initial error document must have an error tree"
    );
    let view_inserts = ["x", "(", ")", "{", "}", "[", "]", ";", " ", "é"];
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut sexp_divergences = 0usize;
    for step in 0..200usize {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let at = floor_boundary(&model, ((state >> 11) as usize) % (model.len() + 1));
        let insert = view_inserts[((state >> 33) as usize) % view_inserts.len()];
        let edit = input_edit(
            &model,
            ByteRange {
                start: at as u32,
                end: at as u32,
            },
            insert,
        )
        .expect("input_edit");
        doc.edited(std::slice::from_ref(&edit));
        model.insert_str(at, insert);
        doc.reparse(&model).expect("reparse");
        assert!(
            doc.has_error(),
            "error document must remain an error tree at step {step}: {model:?}"
        );
        let fresh = Document::open(&world.registry, world.langs[lang], &model).expect("fresh open");
        assert!(
            fresh.has_error(),
            "fresh document must be an error tree at step {step}"
        );
        if doc.sexp() != fresh.sexp() {
            sexp_divergences += 1;
        }
        differential_views(&doc, &fresh, step, &model);
    }
    eprintln!(
        "w70 views after 200 error-state edits: 200 steps, 0 view diffs, error-text sexp divergences {sexp_divergences}"
    );
}
