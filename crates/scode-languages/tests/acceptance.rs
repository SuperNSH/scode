//! Acceptance tests for W5-syntax (docs/prd/050 section 10.1,
//! 10.2, 10.5 and the section 9 failure table), exercising the
//! real builtin packs through scode-syntax.

use proptest::prelude::*;
use scode_syntax::{
    ByteRange, DocId, Document, EditorToken, HighlightEngine, LanguageId, Pack, PackAspect,
    PackSpec, Registry, TokenKind, input_edit,
};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const GOLDEN_SOURCE: &str = include_str!("fixtures/golden.rs");
const BASE_SOURCE: &str = "// café 🦀\nfn main() {\n    let value = 42;\n    let text = \"héllo\";\n}\nfn helper() -> i32 { 7 }\n";

fn builtin_registry() -> (Registry, LanguageId, LanguageId) {
    let mut registry = Registry::new();
    let warnings = scode_languages::register_all(&mut registry).unwrap();
    assert!(warnings.is_empty(), "builtin warnings: {warnings:?}");
    let rust = registry.by_name("rust").unwrap();
    let json = registry.by_name("json").unwrap();
    (registry, rust, json)
}

fn full_tokens(doc: &Document) -> Vec<EditorToken> {
    let batch = doc.highlight(
        ByteRange {
            start: 0,
            end: doc.len_bytes(),
        },
        Duration::from_secs(60),
    );
    assert!(batch.complete, "full highlight must complete");
    batch.tokens
}

fn token_text<'a>(source: &'a str, token: &EditorToken) -> &'a str {
    source
        .get(token.range.start as usize..token.range.end as usize)
        .unwrap_or("<out of bounds>")
}

fn line_col(source: &str, offset: u32) -> (u32, u32) {
    let upto = &source[..(offset as usize).min(source.len())];
    let line = upto.matches('\n').count() as u32;
    let line_start = upto.rfind('\n').map_or(0, |p| p + 1);
    (line, (upto.len() - line_start) as u32)
}

fn floor_boundary(source: &str, mut pos: u32) -> u32 {
    pos = pos.min(source.len() as u32);
    while pos > 0 && !source.is_char_boundary(pos as usize) {
        pos -= 1;
    }
    pos
}

/// Applies one raw edit to the model string and (optionally)
/// reparses the document after recording it.
fn apply_raw_edit(
    model: &mut String,
    doc: &mut Document,
    at_seed: u32,
    remove_seed: u32,
    insert: &str,
    reparse_after: bool,
) {
    let len = model.len() as u32;
    let at = floor_boundary(model, at_seed.min(len));
    let end_wanted = at.saturating_add(remove_seed).min(len);
    let mut end = floor_boundary(model, end_wanted);
    if end < at {
        end = at;
    }
    let edit = input_edit(model, ByteRange { start: at, end }, insert).unwrap();
    doc.edited(&[edit]);
    model.replace_range(at as usize..end as usize, insert);
    if reparse_after {
        doc.reparse(model).unwrap();
    }
}

fn assert_matches_fresh(registry: &Registry, rust: LanguageId, doc: &Document, model: &str) {
    assert_incremental_oracle(registry, rust, doc, model, false);
}

fn assert_incremental_oracle(
    registry: &Registry,
    rust: LanguageId,
    doc: &Document,
    model: &str,
    previous_had_error: bool,
) {
    let fresh = Document::open(registry, rust, model).unwrap();
    let nodes = doc.syntax_nodes();
    let len = model.len() as u32;
    for node in nodes.iter().chain(fresh.syntax_nodes().iter()) {
        assert!(
            node.range.start <= node.range.end && node.range.end <= len,
            "node range outside text for {model:?}: {node:?}"
        );
    }
    if !doc.has_error() {
        assert!(
            !fresh.has_error(),
            "error-free incremental tree for error text: {model:?}"
        );
        assert_eq!(doc.sexp(), fresh.sexp(), "sexp mismatch for {model:?}");
        assert_eq!(nodes, fresh.syntax_nodes(), "node mismatch for {model:?}");
        assert_eq!(
            full_tokens(doc),
            full_tokens(&fresh),
            "token mismatch for {model:?}"
        );
        return;
    }
    assert!(
        fresh.has_error() || previous_had_error,
        "error tree for error-free text from an error-free tree: {model:?}"
    );
}

/// Golden token test: the committed Rust fixture must produce
/// exactly this (line, byte-column, kind) list. Every entry was
/// verified against the fixture lexeme at that range (see the
/// probe-derived texts: keyword/let/fn/struct/const, i32/f64/usize
/// and Point as Built, fields as Attr, literals as Number/String,
/// main as Title, println macro as Built, the attribute line as
/// Attr, the comment as Comment). MAX is Title: it matches both
/// shipped patterns (@constant all-caps and @constructor
/// uppercase); the cursor yields the constructor capture first
/// and normalisation keeps the earliest capture. Deletion never
/// appears in Rust source (diff-only kind), and no token kind
/// outside the 8 expressible ones is produced.
#[test]
fn golden_rust_tokens() {
    use TokenKind::*;
    let (registry, rust, _) = builtin_registry();
    let doc = Document::open(&registry, rust, GOLDEN_SOURCE).unwrap();
    let tokens = full_tokens(&doc);
    for token in &tokens {
        assert!(TokenKind::ALL.contains(&token.kind));
    }
    let got: Vec<(u32, u32, TokenKind)> = tokens
        .iter()
        .map(|t| {
            let (line, col) = line_col(GOLDEN_SOURCE, t.range.start);
            (line, col, t.kind)
        })
        .collect();
    let expected: Vec<(u32, u32, TokenKind)> = vec![
        (0, 0, Comment),
        (1, 0, Attr),
        (2, 0, Keyword),
        (2, 7, Built),
        (3, 4, Attr),
        (3, 7, Built),
        (4, 4, Attr),
        (4, 7, Built),
        (6, 0, Keyword),
        (6, 6, Title),
        (6, 11, Built),
        (6, 19, Number),
        (7, 0, Keyword),
        (7, 3, Title),
        (8, 4, Keyword),
        (8, 16, Built),
        (8, 24, Attr),
        (8, 27, Number),
        (8, 30, Attr),
        (8, 33, Number),
        (9, 4, Keyword),
        (9, 19, String),
        (10, 4, Keyword),
        (10, 15, Number),
        (11, 4, Keyword),
        (11, 13, String),
        (12, 4, Built),
        (12, 13, String),
    ];
    assert_eq!(got, expected);
}

const INSERTS: &[&str] = &["x", "é", "🦀", " fn ", "\"str\"", "//c\n", "42", "}"];

#[derive(Clone, Debug)]
struct RawEdit {
    at: u32,
    remove: u32,
    insert: usize,
}

fn raw_edit_strategy() -> impl Strategy<Value = RawEdit> {
    (0u32..64, 0u32..6, 0usize..INSERTS.len()).prop_map(|(at, remove, insert)| RawEdit {
        at,
        remove,
        insert,
    })
}

// Incremental == full after 100 random edits (050 section
// 10.1/10.2): the first 95 edits reparse after each edit, the
// last 5 are recorded with edited() only (revision gap) before
// a single reparse. After every step the incremental tree
// s-expression and the full-document token vector must equal a
// fresh document on the same text. Inserts include multi-byte
// UTF-8 (é, 🦀) and edits land on snapped char boundaries.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn incremental_equals_full_after_100_random_edits(
        edits in prop::collection::vec(raw_edit_strategy(), 100),
    ) {
        let (registry, rust, _) = builtin_registry();
        let mut model = BASE_SOURCE.to_string();
        let mut doc = Document::open(&registry, rust, &model).unwrap();
        for (index, edit) in edits.iter().enumerate() {
            let reparse_after = index < 95;
            apply_raw_edit(
                &mut model,
                &mut doc,
                edit.at,
                edit.remove,
                INSERTS[edit.insert % INSERTS.len()],
                reparse_after,
            );
            if reparse_after {
                assert_matches_fresh(&registry, rust, &doc, &model);
            }
        }
        // Revision gap resolved by the final reparse.
        doc.reparse(&model).unwrap();
        assert_matches_fresh(&registry, rust, &doc, &model);
    }
}

/// edited() is record-only: no parse happens (parse_count and
/// tree s-expression unchanged, tokens stale-refused), and a
/// later single reparse after several edited() calls matches a
/// fresh parse (the revision-gap case, deterministically).
#[test]
fn edited_is_record_only_then_reparse_matches_fresh() {
    let (registry, rust, _) = builtin_registry();
    let mut model = BASE_SOURCE.to_string();
    let mut doc = Document::open(&registry, rust, &model).unwrap();
    assert_eq!(doc.parse_count(), 1);
    let sexp_before = doc.sexp();
    for (at, remove, insert) in [(4u32, 0u32, "x"), (10, 2, "é"), (20, 1, "42")] {
        apply_raw_edit(&mut model, &mut doc, at, remove, insert, false);
    }
    assert_eq!(doc.parse_count(), 1, "edited() must not parse");
    assert_eq!(doc.pending_edit_count(), 3);
    assert_eq!(doc.sexp(), sexp_before, "tree edits move ranges only");
    // Stale tokens are refused, not served.
    let stale = doc.highlight(
        ByteRange {
            start: 0,
            end: doc.len_bytes(),
        },
        Duration::from_secs(60),
    );
    assert!(!stale.complete);
    assert!(stale.tokens.is_empty());
    assert_eq!(stale.next_from, 0);
    // One reparse resolves the whole gap.
    doc.reparse(&model).unwrap();
    assert_eq!(doc.parse_count(), 2);
    assert_eq!(doc.pending_edit_count(), 0);
    assert_matches_fresh(&registry, rust, &doc, &model);
}

/// Unknown language handling (050 section 9/10.5).
#[test]
fn unknown_language_is_none_and_open_is_not_found() {
    let (registry, rust, _) = builtin_registry();
    assert_eq!(registry.by_path(Path::new("x.unknown")), None);
    assert_eq!(registry.by_path(Path::new("noext")), None);
    let err = match Document::open(&registry, LanguageId::new(999), "fn f() {}") {
        Ok(_) => panic!("unregistered id must fail"),
        Err(e) => e,
    };
    assert_eq!(err.code.as_str(), "E_NOT_FOUND");
    assert!(Document::open(&registry, rust, "fn f() {}").is_ok());
}

/// A broken folds/brackets query disables only that aspect
/// (PackWarning, folds None) while highlights still work and
/// brackets fall back to the scanner (050 sections 3, 9).
#[test]
fn broken_query_disables_only_that_aspect() {
    let (registry, rust, _) = builtin_registry();
    let grammar = registry.get(rust).unwrap().grammar.clone();
    let spec = PackSpec {
        id: "broken-test".to_string(),
        extensions: vec!["brokentest".to_string()],
        filenames: Vec::new(),
        line_comment: Some("//".to_string()),
        block_comment: None,
        grammar: grammar.clone(),
        highlights_query: "(function_item (identifier) @function)".to_string(),
        folds_query: Some("(function_item @fold".to_string()),
        brackets_query: Some("(((".to_string()),
        lsp_recipe: None,
    };
    let (pack, warnings) = Pack::compile(spec).unwrap();
    assert!(
        warnings.is_empty(),
        "lazy aspects must not warn at compile: {warnings:?}"
    );
    assert!(pack.folds().is_none());
    assert!(pack.brackets().is_none());
    let lazy_warnings = pack.drain_warnings();
    let aspects: HashSet<PackAspect> = lazy_warnings.iter().map(|w| w.aspect).collect();
    assert!(aspects.contains(&PackAspect::Folds), "{lazy_warnings:?}");
    assert!(aspects.contains(&PackAspect::Brackets), "{lazy_warnings:?}");
    assert!(lazy_warnings.iter().all(|w| w.pack_id == "broken-test"));
    assert!(
        pack.drain_warnings().is_empty(),
        "drained warnings must not repeat"
    );

    let mut broken_registry = Registry::new();
    broken_registry.register(pack).unwrap();
    let broken_id = broken_registry.by_name("broken-test").unwrap();
    let source = "fn f() { let x = (1); }\n";
    let doc = Document::open(&broken_registry, broken_id, source).unwrap();
    // Highlights aspect still works.
    let tokens = full_tokens(&doc);
    assert!(
        tokens
            .iter()
            .any(|t| t.kind == TokenKind::Title && token_text(source, t) == "f"),
        "expected Title token for f, got {tokens:?}"
    );
    // Folds aspect disabled -> empty, not an error.
    assert_eq!(doc.folds().unwrap(), Vec::new());
    // Brackets aspect disabled -> scanner fallback finds the pair.
    let open = source.find("(1)").unwrap() as u32;
    let pair = doc.brackets_at(open).unwrap().unwrap();
    assert_eq!(pair.0.start, open);
    assert_eq!(pair.1.start, open + 2);

    // A broken highlights query compiles lazily and disables
    // highlights on first use with a PackWarning.
    let bad_spec = PackSpec {
        id: "bad-highlights".to_string(),
        extensions: Vec::new(),
        filenames: Vec::new(),
        line_comment: None,
        block_comment: None,
        grammar,
        highlights_query: "(((".to_string(),
        folds_query: None,
        brackets_query: None,
        lsp_recipe: None,
    };
    let (bad_pack, bad_compile_warnings) = Pack::compile(bad_spec).unwrap();
    assert!(
        bad_compile_warnings.is_empty(),
        "lazy highlights must not warn at compile: {bad_compile_warnings:?}"
    );
    assert!(!bad_pack.highlights_ready());
    let mut bad_registry = Registry::new();
    bad_registry.register(bad_pack).unwrap();
    let bad_id = bad_registry.by_name("bad-highlights").unwrap();
    let bad_source = "fn f() { let x = 1; }\n";
    let bad_doc = Document::open(&bad_registry, bad_id, bad_source).unwrap();
    let bad_batch = bad_doc.highlight(
        ByteRange {
            start: 0,
            end: bad_doc.len_bytes(),
        },
        Duration::from_secs(60),
    );
    assert!(bad_batch.complete);
    assert!(bad_batch.tokens.is_empty());
    let bad_warnings = bad_registry.get(bad_id).unwrap().drain_warnings();
    assert_eq!(bad_warnings.len(), 1, "{bad_warnings:?}");
    assert_eq!(bad_warnings[0].aspect, PackAspect::Highlights);
    assert!(bad_warnings[0].message.contains("highlights"));
    assert!(
        bad_registry
            .get(bad_id)
            .unwrap()
            .drain_warnings()
            .is_empty()
    );
}

fn assert_folds_normalised(source: &str, folds: &[ByteRange]) {
    let bytes = source.as_bytes();
    let mut seen = HashSet::new();
    for range in folds {
        assert!(seen.insert(*range), "duplicate fold {range:?}");
        let start = range.start as usize;
        let end = range.end as usize;
        assert!(
            start == 0 || bytes[start - 1] == b'\n',
            "fold start not at line start: {range:?}"
        );
        assert!(
            end == bytes.len() || bytes[end] == b'\n',
            "fold end not at line end: {range:?}"
        );
        assert!(
            bytes[start..end].contains(&b'\n'),
            "fold covers fewer than two lines: {range:?}"
        );
    }
    for a in folds {
        for b in folds {
            if a == b {
                continue;
            }
            let disjoint = a.end <= b.start || b.end <= a.start;
            let nested =
                (a.start >= b.start && a.end <= b.end) || (b.start >= a.start && b.end <= a.end);
            assert!(disjoint || nested, "crossing folds {a:?} {b:?}");
        }
    }
    let mut sorted = folds.to_vec();
    sorted.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    assert_eq!(folds, sorted.as_slice(), "folds must be in document order");
}

/// Folds normalised for Rust; JSON pack has folds (and no
/// brackets query, so brackets use the scanner fallback).
#[test]
fn folds_normalised_rust_and_json_folds_only() {
    let (registry, rust, json) = builtin_registry();
    let rust_source = "fn outer() {\n    fn inner() {\n        let x = 1;\n    }\n    let y = 2;\n}\nstruct S {\n    a: i32,\n}\n";
    let rust_doc = Document::open(&registry, rust, rust_source).unwrap();
    let rust_folds = rust_doc.folds().unwrap();
    assert!(!rust_folds.is_empty(), "expected rust folds");
    assert_folds_normalised(rust_source, &rust_folds);

    assert!(registry.get(json).unwrap().brackets().is_none());
    let json_source = "{\n  \"a\": {\n    \"b\": [\n      1,\n      {\"c\": 2}\n    ]\n  },\n  \"d\": [3, 4]\n}\n";
    let json_doc = Document::open(&registry, json, json_source).unwrap();
    let json_folds = json_doc.folds().unwrap();
    assert!(!json_folds.is_empty(), "expected json folds");
    assert_folds_normalised(json_source, &json_folds);
    // Scanner fallback brackets for JSON.
    let open = json_source.find("[3, 4]").unwrap() as u32;
    let pair = json_doc.brackets_at(open).unwrap().unwrap();
    assert_eq!(pair.0.start, open);
    assert_eq!(
        token_text(
            json_source,
            &EditorToken {
                range: pair.1,
                kind: TokenKind::Comment,
            }
        ),
        "]"
    );
}

/// Bracket matching: query path, string ancestry exclusion,
/// and out-of-bounds errors.
#[test]
fn brackets_query_path_and_string_ancestry() {
    let (registry, rust, _) = builtin_registry();
    let source = "fn main() { let s = \"(x)\"; let y = (1 + 2); }\n";
    let doc = Document::open(&registry, rust, source).unwrap();
    // Pair around (1 + 2) via the brackets query.
    let open = source.find("(1 + 2)").unwrap() as u32;
    let pair = doc.brackets_at(open).unwrap().unwrap();
    assert_eq!(pair.0.start, open);
    assert_eq!(pair.1.start, open + 6);
    // Caret just after the close bracket also resolves.
    let pair2 = doc.brackets_at(open + 7).unwrap().unwrap();
    assert_eq!(pair2, pair);
    // Bracket inside a string is ignored (ancestry check).
    let in_string = (source.find("\"(x)\"").unwrap() + 1) as u32;
    assert_eq!(doc.brackets_at(in_string).unwrap(), None);
    // Parameter list parens.
    let params = source.find("main()").unwrap() as u32 + 4;
    let pair3 = doc.brackets_at(params).unwrap().unwrap();
    assert_eq!(pair3.0.start, params);
    assert_eq!(pair3.1.start, params + 1);
    // Non-bracket position and out-of-bounds.
    let non_bracket = source.find("let y").unwrap() as u32 + 4;
    assert_eq!(doc.brackets_at(non_bracket).unwrap(), None);
    assert!(doc.brackets_at(u32::MAX).is_err());
}

/// Budgeted slicing: repeated calls with a tiny budget always
/// progress, terminate, and concatenate (touching same-kind
/// merged) to exactly the full-document token list.
#[test]
fn highlight_slicing_progresses_and_concatenates_to_full() {
    let (registry, rust, _) = builtin_registry();
    let mut source = String::new();
    for i in 0..200 {
        source.push_str(&format!(
            "fn f{i}() {{ let v = \"s{i}\"; // c{i}\n    {i}\n}}\n"
        ));
    }
    let doc = Document::open(&registry, rust, &source).unwrap();
    let full = full_tokens(&doc);
    let mut merged: Vec<EditorToken> = Vec::new();
    let mut from = 0u32;
    let mut calls = 0usize;
    loop {
        let batch = doc.highlight(
            ByteRange {
                start: from,
                end: doc.len_bytes(),
            },
            Duration::from_micros(50),
        );
        calls += 1;
        assert!(calls <= 500, "slicing did not terminate");
        if !batch.complete {
            // W10 LOW-1: an incomplete batch may be empty (the W8 H2
            // contract allows expiry in an unmappable-only window);
            // progress is carried by next_from, asserted below.
            assert!(
                batch.next_from > from,
                "incomplete batch made no progress: from={from} next={}",
                batch.next_from
            );
        }
        for token in batch.tokens {
            match merged.last_mut() {
                Some(last) if last.kind == token.kind && last.range.end == token.range.start => {
                    last.range.end = token.range.end;
                }
                _ => merged.push(token),
            }
        }
        from = batch.next_from;
        if batch.complete {
            break;
        }
    }
    assert_eq!(merged, full);
}

/// Registry first-line variants beyond the unit smoke test.
#[test]
fn registry_first_line_variants() {
    let (registry, rust, json) = builtin_registry();
    assert_eq!(registry.by_first_line("-*- json -*-"), Some(json));
    assert_eq!(registry.by_first_line("-*- mode: rust -*-"), Some(rust));
    assert_eq!(registry.by_first_line("// vim: ft=rust"), Some(rust));
    assert_eq!(
        registry.by_first_line("#!/usr/bin/env -S rust --flag"),
        Some(rust)
    );
    assert_eq!(
        registry.by_first_line("#!/usr/bin/env python3"),
        registry.by_name("python")
    );
    assert_eq!(registry.by_first_line(""), None);
    assert_eq!(registry.by_name("rust"), Some(rust));
    assert_eq!(registry.name(rust), Some("rust"));
    assert!(std::ptr::eq(
        registry.by_id(rust).unwrap(),
        registry.get(rust).unwrap()
    ));
}

/// JSON highlight kinds: keys are Attr, strings String,
/// numbers and literals Number.
#[test]
fn json_highlight_kinds() {
    let (registry, _, json) = builtin_registry();
    let source = "{\"key\": \"val\", \"n\": 42, \"ok\": true, \"x\": null}";
    let doc = Document::open(&registry, json, source).unwrap();
    let got: Vec<(String, TokenKind)> = full_tokens(&doc)
        .iter()
        .map(|t| (token_text(source, t).to_string(), t.kind))
        .collect();
    let expected: Vec<(String, TokenKind)> = vec![
        ("\"key\"".to_string(), TokenKind::Attr),
        ("\"val\"".to_string(), TokenKind::String),
        ("\"n\"".to_string(), TokenKind::Attr),
        ("42".to_string(), TokenKind::Number),
        ("\"ok\"".to_string(), TokenKind::Attr),
        ("true".to_string(), TokenKind::Number),
        ("\"x\"".to_string(), TokenKind::Attr),
        ("null".to_string(), TokenKind::Number),
    ];
    assert_eq!(got, expected);
}

/// Reparse changed ranges: a no-op reparse reports none; an
/// edit reparse reports ranges inside the new document.
#[test]
fn reparse_changed_ranges_noop_and_edit() {
    let (registry, rust, _) = builtin_registry();
    let mut doc = Document::open(&registry, rust, BASE_SOURCE).unwrap();
    let changed = doc.reparse(BASE_SOURCE).unwrap();
    assert!(changed.is_empty(), "noop reparse: {changed:?}");
    let mut model = BASE_SOURCE.to_string();
    apply_raw_edit(&mut model, &mut doc, 30, 2, "99", false);
    let changed = doc.reparse(&model).unwrap();
    assert!(!changed.is_empty(), "edit reparse must report changes");
    for range in &changed {
        assert!(range.end <= doc.len_bytes());
    }
}

/// Engine: cache hits, revision invalidation on reparse,
/// unknown documents, and idle pruning.
#[test]
fn engine_cache_revision_and_prune() {
    use scode_syntax::DocId;
    let (registry, rust, _) = builtin_registry();
    let mut engine = HighlightEngine::new();
    let id = DocId::new(7);
    let range = ByteRange {
        start: 0,
        end: BASE_SOURCE.len() as u32,
    };
    let err = engine
        .highlight(id, range, Duration::from_secs(1))
        .unwrap_err();
    assert_eq!(err.code.as_str(), "E_NOT_FOUND");

    let doc = Document::open(&registry, rust, BASE_SOURCE).unwrap();
    engine.insert(id, doc);
    let first = engine.highlight(id, range, Duration::from_secs(1)).unwrap();
    assert!(first.complete && !first.tokens.is_empty());
    let second = engine.highlight(id, range, Duration::from_secs(1)).unwrap();
    assert_eq!(first, second, "second call must serve the cache");
    assert!(engine.total_cache_bytes() > 0);

    // Reparse through the pooled document: same range must now
    // reflect the new text (revision-keyed cache).
    let mut model = BASE_SOURCE.to_string();
    {
        let pooled = engine.document_mut(id).unwrap();
        apply_raw_edit(&mut model, pooled, 4, 0, "x", false);
        pooled.reparse(&model).unwrap();
    }
    let new_range = ByteRange {
        start: 0,
        end: model.len() as u32,
    };
    let third = engine
        .highlight(id, new_range, Duration::from_secs(1))
        .unwrap();
    let fresh = Document::open(&registry, rust, &model).unwrap();
    assert_eq!(third.tokens, full_tokens(&fresh));

    // Idle pruning with a zero budget removes the (necessarily
    // slightly aged) entry on this monotonic-clock platform.
    let pruned = engine.prune_idle(Duration::ZERO);
    assert_eq!(pruned, 1);
    assert!(engine.is_empty());
}

/// Engine: replacing a pooled document (the language-change
/// path) drops the old language's cache entries.
#[test]
fn engine_replace_drops_cache_on_language_change() {
    use scode_syntax::DocId;
    let (registry, rust, json) = builtin_registry();
    let mut engine = HighlightEngine::new();
    let id = DocId::new(9);
    let rust_source = "fn f() { 1 }\n";
    let json_source = "{\"a\": 1}\n";
    engine.insert(id, Document::open(&registry, rust, rust_source).unwrap());
    let range = ByteRange {
        start: 0,
        end: rust_source.len() as u32,
    };
    let before = engine.highlight(id, range, Duration::from_secs(1)).unwrap();
    assert!(
        before
            .tokens
            .iter()
            .any(|t| token_text(rust_source, t) == "fn")
    );
    let replaced = engine.insert(id, Document::open(&registry, json, json_source).unwrap());
    assert!(replaced.is_some(), "insert must return the old document");
    let json_range = ByteRange {
        start: 0,
        end: json_source.len() as u32,
    };
    let after = engine
        .highlight(id, json_range, Duration::from_secs(1))
        .unwrap();
    let fresh = Document::open(&registry, json, json_source).unwrap();
    assert_eq!(after.tokens, full_tokens(&fresh));
    assert!(engine.invalidate_cache(id));
    assert_eq!(engine.total_cache_bytes(), 0);
    let removed = engine.remove(id);
    assert!(removed.is_some());
    assert!(engine.is_empty());
}

/// W8 H1: several edited() calls since the last reparse, each
/// appending at the evolving end, must all be recorded. Pre-fix
/// `edited` recomputed the length from the stale source snapshot
/// on every call, so calls 2.. were dropped by `sequential_len`.
#[test]
fn h1_multi_call_edited_at_evolving_eof_all_recorded() {
    let (registry, rust, _) = builtin_registry();
    let mut model = "fn f() {}\n".to_string();
    let mut doc = Document::open(&registry, rust, &model).unwrap();
    for insert in ["x", "y", "z"] {
        let len = model.len() as u32;
        let edit = input_edit(
            &model,
            ByteRange {
                start: len,
                end: len,
            },
            insert,
        )
        .unwrap();
        doc.edited(&[edit]);
        model.push_str(insert);
    }
    assert_eq!(doc.pending_edit_count(), 3);
    doc.reparse(&model).unwrap();
    assert_matches_fresh(&registry, rust, &doc, &model);
}

/// W8 H2: a 1 ms highlight budget must be respected (within a
/// generous factor) even when the first line is huge and
/// pathological, stopping mid-line with progress in next_from.
/// Pre-fix the deadline check required passing the first line, so
/// this took ~239 ms (20k '(') / ~28-64 ms (100-220 KB one-liners).
#[test]
fn h2_highlight_budget_bounded_on_huge_first_line() {
    use std::time::Instant;
    let (registry, rust, _) = builtin_registry();
    assert!(registry.prewarm_highlights(rust));
    let source = format!("{}fn f() {{}}", "(".repeat(20_000));
    let doc = Document::open(&registry, rust, &source).unwrap();
    let range = ByteRange {
        start: 0,
        end: doc.len_bytes(),
    };
    let started = Instant::now();
    let batch = doc.highlight(range, Duration::from_millis(1));
    let elapsed = started.elapsed();
    // Wall-clock bound scales with the build profile and test parallelism: the
    // structural assertions below are the regression guard (pre-fix this call
    // took seconds in release); 25 ms holds in release, debug needs more.
    let limit_ms = if cfg!(debug_assertions) { 500 } else { 25 };
    assert!(
        elapsed <= Duration::from_millis(limit_ms),
        "1ms budget took {elapsed:?} on a huge first line"
    );
    assert!(!batch.complete, "huge first line cannot complete in 1ms");
    assert!(batch.next_from > 0, "incomplete batch must progress");
    assert!(batch.next_from < doc.len_bytes());
    // A long line with no matches at all likewise stops: the
    // segment scan is bounded even though captures.next() itself
    // cannot be interrupted mid-scan.
    let x_source = "x ".repeat(25_000);
    let x_doc = Document::open(&registry, rust, &x_source).unwrap();
    let started = Instant::now();
    let x_batch = x_doc.highlight(
        ByteRange {
            start: 0,
            end: x_doc.len_bytes(),
        },
        Duration::from_millis(1),
    );
    assert!(
        started.elapsed() <= Duration::from_millis(limit_ms),
        "1ms budget took {:?} on a no-match line",
        started.elapsed()
    );
    assert!(!x_batch.complete);
    assert!(x_batch.next_from > 0 && x_batch.next_from < x_doc.len_bytes());
    // Slicing from next_from also progresses rather than looping.
    let next = doc.highlight(
        ByteRange {
            start: batch.next_from,
            end: doc.len_bytes(),
        },
        Duration::from_millis(1),
    );
    assert!(
        next.next_from > batch.next_from,
        "second slice made no progress"
    );
}

/// W8 H3: the engine must not cache an incomplete batch and
/// serve it to a later generous-budget call for the same range.
#[test]
fn h3_engine_does_not_cache_incomplete_batches() {
    use scode_syntax::DocId;
    let (registry, rust, _) = builtin_registry();
    let mut source = String::new();
    for i in 0..200 {
        source.push_str(&format!("fn f{i}() {{ let v = {i}; }}\n"));
    }
    let full = full_tokens(&Document::open(&registry, rust, &source).unwrap());
    let mut engine = HighlightEngine::new();
    let id = DocId::new(11);
    engine.insert(id, Document::open(&registry, rust, &source).unwrap());
    let range = ByteRange {
        start: 0,
        end: source.len() as u32,
    };
    let first = engine.highlight(id, range, Duration::ZERO).unwrap();
    assert!(!first.complete, "zero budget cannot complete 200 fns");
    let second = engine
        .highlight(id, range, Duration::from_secs(60))
        .unwrap();
    assert!(
        second.complete,
        "generous call must not get the cached incomplete batch"
    );
    assert_eq!(second.tokens, full);
    // A complete cached batch may be served for any later budget.
    let third = engine.highlight(id, range, Duration::ZERO).unwrap();
    assert!(third.complete);
    assert_eq!(third.tokens, full);
}

/// W8 M1: tree-sitter MISSING (zero-width) nodes on incomplete
/// code must not be paired as brackets. Pre-fix brackets_at('{')
/// returned the '{' paired with an empty range at the ';'.
#[test]
fn m1_brackets_at_unclosed_code_skips_missing_nodes() {
    let (registry, rust, _) = builtin_registry();
    let source = "fn f() { let x = (1; }\n";
    let doc = Document::open(&registry, rust, source).unwrap();
    let open = source.find('{').unwrap() as u32;
    let pair = doc.brackets_at(open).unwrap().expect("real brace pair");
    assert_eq!(pair.0.start, open);
    let real_close = source.find('}').unwrap() as u32;
    assert_eq!(pair.1.start, real_close);
    assert_eq!(pair.1.end, real_close + 1);
    assert_eq!(&source[pair.1.start as usize..pair.1.end as usize], "}");
    // The unclosed '(' has no real close, so no pair.
    let paren = source.find("(1").unwrap() as u32;
    assert_eq!(doc.brackets_at(paren).unwrap(), None);
}

/// W8 M2: reparse with pending edits must reject text whose
/// length does not match the pending edits, keeping the old
/// tree and pending edits intact.
#[test]
fn m2_reparse_rejects_length_desync_with_pending_edits() {
    let (registry, rust, _) = builtin_registry();
    let base = "fn f() { 1 }\n";
    let mut doc = Document::open(&registry, rust, base).unwrap();
    let edit = input_edit(base, ByteRange { start: 9, end: 9 }, "x").unwrap();
    doc.edited(&[edit]);
    assert_eq!(doc.pending_edit_count(), 1);
    let err = doc.reparse("fn g() {}\n").unwrap_err();
    assert_eq!(err.code.as_str(), "E_PARSE");
    assert_eq!(
        doc.pending_edit_count(),
        1,
        "rejection must keep pending edits"
    );
    let model = "fn f() { x1 }\n";
    doc.reparse(model).unwrap();
    assert_matches_fresh(&registry, rust, &doc, model);
}

/// W8 L1: Duration::MAX budget must not collapse to an immediate
/// deadline (pre-fix it stopped after the first line).
#[test]
fn l1_duration_max_budget_completes() {
    let (registry, rust, _) = builtin_registry();
    let source = "fn a() { 1 }\nfn b() { 2 }\nfn c() { 3 }\n";
    let doc = Document::open(&registry, rust, source).unwrap();
    let batch = doc.highlight(
        ByteRange {
            start: 0,
            end: doc.len_bytes(),
        },
        Duration::MAX,
    );
    assert!(
        batch.complete,
        "Duration::MAX must complete, not stop at line 1"
    );
    assert_eq!(batch.tokens, full_tokens(&doc));
}

/// W8 opt #4: folds_in viewport variant is a subset of the
/// whole-document folds for a leading window, equals folds()
/// over the whole document, and is empty for an empty range.
#[test]
fn folds_in_viewport_subset_and_whole_equals_folds() {
    let (registry, rust, _) = builtin_registry();
    let source = "fn outer() {\n    fn inner() {\n        let x = 1;\n    }\n    let y = 2;\n}\nstruct S {\n    a: i32,\n}\n";
    let doc = Document::open(&registry, rust, source).unwrap();
    let full = doc.folds().unwrap();
    assert!(!full.is_empty());
    let win_end = source.find("struct").unwrap() as u32;
    let view = doc
        .folds_in(ByteRange {
            start: 0,
            end: win_end,
        })
        .unwrap();
    assert!(!view.is_empty(), "viewport over first fn must find folds");
    for range in &view {
        assert!(
            full.contains(range),
            "viewport fold {range:?} not in full {full:?}"
        );
        assert!(
            range.start < win_end,
            "fold {range:?} starts outside window"
        );
    }
    assert_eq!(
        doc.folds_in(ByteRange {
            start: 0,
            end: doc.len_bytes()
        })
        .unwrap(),
        full
    );
    assert!(
        doc.folds_in(ByteRange { start: 10, end: 10 })
            .unwrap()
            .is_empty()
    );
}

/// W8 opt #3 guard: the per-revision bracket-token cache must not
/// serve stale pairs after an edit + reparse.
#[test]
fn brackets_cache_invalidated_on_reparse() {
    let (registry, rust, _) = builtin_registry();
    let source = "fn f() { let x = (1 + 2); }\n";
    let mut doc = Document::open(&registry, rust, source).unwrap();
    let open = source.find("(1").unwrap() as u32;
    let pair = doc.brackets_at(open).unwrap().unwrap();
    assert_eq!(pair.1.start, open + 6);
    // Repeat call hits the cache and agrees.
    assert_eq!(doc.brackets_at(open).unwrap(), Some(pair));
    let model = "fn f() { let x = (1); }\n";
    let edit = input_edit(
        source,
        ByteRange {
            start: open + 1,
            end: open + 6,
        },
        "1",
    )
    .unwrap();
    doc.edited(&[edit]);
    doc.reparse(model).unwrap();
    let pair2 = doc.brackets_at(open).unwrap().unwrap();
    assert_eq!(pair2.0.start, open);
    assert_eq!(pair2.1.start, open + 2);
    assert_eq!(&model[pair2.1.start as usize..pair2.1.end as usize], ")");
}

#[test]
fn w8_error_tree_replay_passes_incremental_oracle() {
    let (registry, rust, _) = builtin_registry();
    let before = "f fn n f() { let s =xotacket)\";}//\u{00e9} )//c\ncomment (\n let[ = (1 + (2 * 3));let  }\n";
    let mut doc = Document::open(&registry, rust, before).unwrap();
    assert!(doc.has_error(), "fixture starts on an error tree");
    let edit = input_edit(before, ByteRange { start: 71, end: 72 }, "\"str\"").unwrap();
    doc.edited(&[edit]);
    let mut model = before.to_string();
    model.replace_range(71..72, "\"str\"");
    let changed = doc.reparse(&model).unwrap();
    assert_eq!(doc.parse_count(), 2, "one reparse, one parser pass");
    assert!(doc.has_error(), "error text keeps an error tree");
    let fresh = Document::open(&registry, rust, &model).unwrap();
    assert!(fresh.has_error(), "fixture text is error text");
    eprintln!(
        "w8 replay: sexp_equals_fresh={} changed={changed:?}",
        doc.sexp() == fresh.sexp()
    );
    assert_incremental_oracle(&registry, rust, &doc, &model, true);
}
/// W10 HIGH-1: a 1 ms highlight budget must be respected on an
/// unclosed deeply nested JSON array (the shape the W8 segment
/// bound missed: a single captures.next() inside a deep ERROR
/// subtree costs with whole-tree depth, not segment bytes).
#[test]
fn w10_high1_highlight_bounded_deep_unclosed_json() {
    use std::time::Instant;
    let (registry, _, json) = builtin_registry();
    assert!(registry.prewarm_highlights(json));
    let source = format!("{}1", "[".repeat(20_000));
    let doc = Document::open(&registry, json, &source).unwrap();
    let limit_ms = if cfg!(debug_assertions) { 500 } else { 25 };
    let started = Instant::now();
    let batch = doc.highlight(
        ByteRange {
            start: 0,
            end: doc.len_bytes(),
        },
        Duration::from_millis(1),
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed <= Duration::from_millis(limit_ms),
        "1ms budget took {elapsed:?} on unclosed deep JSON array"
    );
    assert!(!batch.complete);
    assert!(batch.next_from > 0, "capped segment must advance next_from");
    assert!(batch.next_from < doc.len_bytes());
    let next = doc.highlight(
        ByteRange {
            start: batch.next_from,
            end: doc.len_bytes(),
        },
        Duration::from_millis(1),
    );
    assert!(
        next.next_from > batch.next_from,
        "second slice made no progress"
    );
}

/// W10 HIGH-1 pure-bracket shape: 20000 open brackets alone.
#[test]
fn w10_high1_highlight_bounded_pure_deep_json() {
    use std::time::Instant;
    let (registry, _, json) = builtin_registry();
    assert!(registry.prewarm_highlights(json));
    let source = "[".repeat(20_000);
    let doc = Document::open(&registry, json, &source).unwrap();
    let limit_ms = if cfg!(debug_assertions) { 500 } else { 25 };
    let started = Instant::now();
    let batch = doc.highlight(
        ByteRange {
            start: 0,
            end: doc.len_bytes(),
        },
        Duration::from_millis(1),
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed <= Duration::from_millis(limit_ms),
        "1ms budget took {elapsed:?} on pure deep JSON brackets"
    );
    assert!(!batch.complete);
    assert!(batch.next_from > 0 && batch.next_from < doc.len_bytes());
}

/// W10 HIGH-1 Rust shape of the same root cause.
#[test]
fn w10_high1_highlight_bounded_deep_rust_parens() {
    use std::time::Instant;
    let (registry, rust, _) = builtin_registry();
    assert!(registry.prewarm_highlights(rust));
    let source = format!("{}1;", "let x = (".repeat(100_000));
    let doc = Document::open(&registry, rust, &source).unwrap();
    let limit_ms = if cfg!(debug_assertions) { 500 } else { 25 };
    let started = Instant::now();
    let batch = doc.highlight(
        ByteRange {
            start: 0,
            end: doc.len_bytes(),
        },
        Duration::from_millis(1),
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed <= Duration::from_millis(limit_ms),
        "1ms budget took {elapsed:?} on deep Rust parens"
    );
    assert!(!batch.complete);
    assert!(batch.next_from > 0 && batch.next_from < doc.len_bytes());
}

/// W10 MEDIUM-1: whole-document folds() must not pay an
/// unbounded query traversal on a deep/error tree; partial
/// (here empty) hint results are acceptable under the cap.
#[test]
fn w10_medium1_folds_bounded_on_deep_rust() {
    use std::time::Instant;
    let (registry, rust, _) = builtin_registry();
    let source = format!("{}{}", "fn f() {".repeat(20_000), "}".repeat(20_000));
    let doc = Document::open(&registry, rust, &source).unwrap();
    let limit_ms = if cfg!(debug_assertions) { 500 } else { 25 };
    let started = Instant::now();
    let folds = doc.folds().unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed <= Duration::from_millis(limit_ms),
        "folds() took {elapsed:?} on deep Rust nesting"
    );
    assert_folds_normalised(&source, &folds);
}

/// W10 MEDIUM-1: the viewport folds_in() promise is defeated on
/// incomplete code being typed if one matches() sweep over a
/// 4 KiB window inside a deep ERROR tree is unbounded.
#[test]
fn w10_medium1_folds_in_bounded_on_deep_json() {
    use std::time::Instant;
    let (registry, _, json) = builtin_registry();
    let source = format!("{}1", "[".repeat(20_000));
    let doc = Document::open(&registry, json, &source).unwrap();
    let limit_ms = if cfg!(debug_assertions) { 500 } else { 25 };
    let started = Instant::now();
    let folds = doc
        .folds_in(ByteRange {
            start: 0,
            end: 4096,
        })
        .unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed <= Duration::from_millis(limit_ms),
        "folds_in(0..4096) took {elapsed:?} on deep JSON"
    );
    assert_folds_normalised(&source, &folds);
}

/// W10 MEDIUM-1: first brackets_at() per revision must not
/// collect bracket tokens over the whole document through an
/// unbounded query sweep on a deep/error tree.
#[test]
fn w10_medium1_brackets_bounded_on_deep_rust_parens() {
    use std::time::Instant;
    let (registry, rust, _) = builtin_registry();
    let source = format!("{}1;", "let x = (".repeat(40_000));
    let doc = Document::open(&registry, rust, &source).unwrap();
    let offset = source.rfind('(').unwrap() as u32;
    let limit_ms = if cfg!(debug_assertions) { 500 } else { 25 };
    let started = Instant::now();
    let pair = doc.brackets_at(offset).unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed <= Duration::from_millis(limit_ms),
        "brackets_at took {elapsed:?} on deep Rust parens"
    );
    assert_eq!(pair, None, "unclosed parens have no match");
}

/// W10 MEDIUM-1: nested-block Rust shape of the bracket cost.
#[test]
fn w10_medium1_brackets_bounded_on_nested_rust_blocks() {
    use std::time::Instant;
    let (registry, rust, _) = builtin_registry();
    let source = format!("{}{}", "fn f() {".repeat(20_000), "}".repeat(20_000));
    let doc = Document::open(&registry, rust, &source).unwrap();
    let offset = source.find('{').unwrap() as u32;
    let limit_ms = if cfg!(debug_assertions) { 500 } else { 25 };
    let started = Instant::now();
    let pair = doc.brackets_at(offset).unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed <= Duration::from_millis(limit_ms),
        "brackets_at took {elapsed:?} on nested Rust blocks"
    );
    let pair = pair.expect("outer brace pair");
    assert_eq!(pair.0.start, offset);
    assert_eq!(pair.0.end, offset + 1);
    assert_eq!(pair.1.start as usize, source.len() - 1);
    assert_eq!(pair.1.end as usize, source.len());
}

/// W12 MEDIUM-1 (W11 review): expanding-window bracket collection
/// must honour candidate priority at a seam. The byte at the caret
/// is primary; when its match lies beyond the initial window, the
/// already-visible pair for the byte before the caret must not be
/// returned early (fresh or cache-warmed). Seam families: `{` after
/// `)`, `(` after `)`, `[` after `]`, each with the primary match
/// >4096 bytes away.
#[test]
fn w12_medium1_bracket_seam_priority_rust() {
    let (registry, rust, _) = builtin_registry();
    let pad_stmt = " let x = 1;\n".repeat(400);
    let mut brace = String::from("fn f(){}fn g(){");
    brace.push_str(&pad_stmt);
    brace.push('}');
    let mut paren = String::from("fn f(){}fn g(){ let y = h()(");
    paren.push_str(&"1,".repeat(2400));
    paren.push_str("1); }");
    let mut bracket = String::from("fn f(){}fn g(){ let y = a[0][");
    bracket.push_str(&"1,".repeat(2400));
    bracket.push_str("1]; }");
    let families: Vec<(&str, String, u32, u32)> = vec![
        (
            "brace-after-paren",
            brace.clone(),
            (brace.find("fn g(){").unwrap() + 6) as u32,
            brace.rfind('}').unwrap() as u32,
        ),
        (
            "paren-after-paren",
            paren.clone(),
            (paren.find("h()(").unwrap() + 3) as u32,
            paren.rfind(')').unwrap() as u32,
        ),
        (
            "bracket-after-bracket",
            bracket.clone(),
            (bracket.find("a[0][").unwrap() + 4) as u32,
            bracket.rfind(']').unwrap() as u32,
        ),
    ];
    for (name, source, caret, expected_close) in families {
        assert!(
            expected_close - caret > 4096,
            "{name}: fixture match must lie beyond the initial window"
        );
        let expected = (
            ByteRange {
                start: caret,
                end: caret + 1,
            },
            ByteRange {
                start: expected_close,
                end: expected_close + 1,
            },
        );
        // Fresh document: the expanding window must not stop at the
        // lower-priority pair visible inside the first window.
        let doc = Document::open(&registry, rust, &source).unwrap();
        let pair = doc
            .brackets_at(caret)
            .unwrap()
            .unwrap_or_else(|| panic!("{name}: expected primary pair {expected:?}, got None"));
        assert_eq!(
            pair, expected,
            "{name}: seam priority violated (fresh); primary byte at {caret} must win over the byte before it"
        );
        // Cache-warmed document: warm with the `f()` pair at byte 4,
        // whose cached window also contains the secondary pair.
        let warmed = Document::open(&registry, rust, &source).unwrap();
        let warm = warmed.brackets_at(4).unwrap().expect("f() pair");
        assert_eq!((warm.0.start, warm.1.start), (4, 5), "{name}: warm pair");
        let pair_warmed = warmed.brackets_at(caret).unwrap().unwrap_or_else(|| {
            panic!("{name}: expected primary pair {expected:?}, got None (warmed)")
        });
        assert_eq!(
            pair_warmed, expected,
            "{name}: seam priority violated (cache-warmed)"
        );
        // Repeat call exercises the cache path with the window the
        // seam call itself retained.
        assert_eq!(warmed.brackets_at(caret).unwrap(), Some(expected));
    }
}

/// W12 LOW-1 (W11 review): tiny-budget slicing over a deep-closed
/// tree must terminate with a bounded cumulative call count (the
/// per-segment gate must not be re-paid in full on every ~2-byte
/// advance), and the concatenation must equal the generous run.
#[test]
fn w12_low1_tiny_budget_slicing_deep_closed_progresses() {
    use std::time::Instant;
    let (registry, rust, _) = builtin_registry();
    let source = format!("{}{}", "fn f(){".repeat(2000), "}".repeat(2000));
    // Reference tokens come from a separate document instance so
    // the slicing loop below measures a cold per-block cache.
    let full_doc = Document::open(&registry, rust, &source).unwrap();
    let full = full_tokens(&full_doc);
    drop(full_doc);
    let doc = Document::open(&registry, rust, &source).unwrap();
    let started = Instant::now();
    let mut merged: Vec<EditorToken> = Vec::new();
    let mut from = 0u32;
    let mut calls = 0usize;
    let call_limit: usize = if cfg!(debug_assertions) { 5000 } else { 500 };
    loop {
        let batch = doc.highlight(
            ByteRange {
                start: from,
                end: doc.len_bytes(),
            },
            Duration::from_millis(1),
        );
        calls += 1;
        assert!(
            calls <= call_limit,
            "tiny-budget slicing of deep-closed doc exceeded {call_limit} calls (from={from}); cumulative gate cost regressed (W11 LOW-1)"
        );
        if !batch.complete {
            assert!(
                batch.next_from > from,
                "incomplete batch made no progress: from={from} next={}",
                batch.next_from
            );
        }
        for token in batch.tokens {
            match merged.last_mut() {
                Some(last) if last.kind == token.kind && last.range.end == token.range.start => {
                    last.range.end = token.range.end;
                }
                _ => merged.push(token),
            }
        }
        from = batch.next_from;
        if batch.complete {
            break;
        }
    }
    let elapsed = started.elapsed();
    let limit = if cfg!(debug_assertions) {
        Duration::from_secs(30)
    } else {
        Duration::from_secs(2)
    };
    assert!(
        elapsed <= limit,
        "tiny-budget slicing of deep-closed doc took {elapsed:?} over {calls} calls (limit {limit:?})"
    );
    assert_eq!(
        merged, full,
        "sliced concatenation must equal the generous run"
    );
}

/// Guard for the segmented folds implementation: a fold node
/// larger than one query segment must still be returned whole
/// by folds() (its start lies in exactly one segment).
#[test]
fn folds_spanning_multiple_segments_returned() {
    let (registry, rust, _) = builtin_registry();
    let mut source = String::from("fn big() {\n");
    for i in 0..600 {
        source.push_str(&format!("    let v{i} = {i};\n"));
    }
    source.push_str("}\nfn small() {\n    1\n}\n");
    assert!(
        source.len() > 8192,
        "fixture must span segments: {}",
        source.len()
    );
    let doc = Document::open(&registry, rust, &source).unwrap();
    let folds = doc.folds().unwrap();
    assert_folds_normalised(&source, &folds);
    let big_end = source.find("fn small").unwrap() as u32 - 1;
    assert!(
        folds.contains(&ByteRange {
            start: 0,
            end: big_end
        }),
        "whole-document folds must include the segment-spanning fold, got {folds:?}"
    );
    let view = doc.folds().unwrap();
    assert_eq!(view, folds);
}

/// W13 MEDIUM F1: brackets_at on a deep caret must not pay a
/// quadratic string/comment ancestry walk (tree-sitter
/// Node::parent re-descends from the root on every call, so the
/// old parent-walk was O(depth^2) and ran before the bracket
/// cache on every call). Pure JSON nesting, caret at depth 875
/// (W13 probe: ~31 ms/call pre-fix); the <=25 ms release limit
/// is the W13 criterion.
#[test]
fn w13_medium1_brackets_at_deep_json_caret_bounded() {
    use std::time::Instant;
    let (registry, _, json) = builtin_registry();
    let source = format!("{}1{}", "[".repeat(2500), "]".repeat(2500));
    let doc = Document::open(&registry, json, &source).unwrap();
    let caret = 875u32;
    let started = Instant::now();
    let pair = doc.brackets_at(caret).unwrap();
    let elapsed = started.elapsed();
    let limit_ms = if cfg!(debug_assertions) { 500 } else { 25 };
    assert!(
        elapsed <= Duration::from_millis(limit_ms),
        "brackets_at took {elapsed:?} on deep JSON caret {caret} (depth {caret}); ancestry must be depth-linear, not a quadratic parent walk (W13 F1)"
    );
    let pair = pair.expect("deep JSON bracket pair");
    assert_eq!(
        (pair.0.start, pair.0.end, pair.1.start, pair.1.end),
        (875, 876, 4125, 4126),
        "deep JSON pair at caret {caret}"
    );
}

/// W13 MEDIUM F1 (Rust shape): 2,000 nested fn blocks, caret
/// just after the '{' at nesting level 1500 (W13 probe:
/// ~250-330 ms/call pre-fix). Same <=25 ms release criterion;
/// the expected pair is derived from the fixture construction
/// (open at byte 12007, its match 1500 closes from the end).
#[test]
fn w13_medium1_brackets_at_deep_rust_caret_bounded() {
    use std::time::Instant;
    let (registry, rust, _) = builtin_registry();
    let source = format!("{}{}", "fn f() {".repeat(2000), "}".repeat(2000));
    let doc = Document::open(&registry, rust, &source).unwrap();
    let caret = 12_008u32;
    let started = Instant::now();
    let pair = doc.brackets_at(caret).unwrap();
    let elapsed = started.elapsed();
    let limit_ms = if cfg!(debug_assertions) { 500 } else { 25 };
    assert!(
        elapsed <= Duration::from_millis(limit_ms),
        "brackets_at took {elapsed:?} on deep Rust caret {caret} (depth ~1500); ancestry must be depth-linear, not a quadratic parent walk (W13 F1)"
    );
    let pair = pair.expect("deep Rust bracket pair");
    assert_eq!(
        (pair.0.start, pair.0.end, pair.1.start, pair.1.end),
        (12_007, 12_008, 16_499, 16_500),
        "deep Rust pair at caret {caret}"
    );
}

#[test]
fn w13_medium2_error_edit_passes_incremental_oracle() {
    let (registry, rust, _) = builtin_registry();
    let mut text = String::new();
    for i in 0..3 {
        text.push_str(&format!(
            "fn function_{i:04}() -> i32 {{\n    let value_{i} = {i};\n    let text = \"generated bench source {i}\";\n    // comment {i}\n    value_{i}\n}}\n"
        ));
    }
    assert_eq!(text.len(), 369, "fixture is three bench-template functions");
    let at = ByteRange {
        start: 109,
        end: 109,
    };
    let edit = input_edit(&text, at, "/*").unwrap();
    let mut doc = Document::open(&registry, rust, &text).unwrap();
    doc.edited(&[edit]);
    let mut model = text.clone();
    model.insert_str(109, "/*");
    assert!(!doc.has_error(), "fixture parses clean before the edit");
    let changed = doc.reparse(&model).unwrap();
    assert_eq!(doc.parse_count(), 2, "one reparse, one parser pass");
    let fresh = Document::open(&registry, rust, &model).unwrap();
    assert!(
        fresh.has_error(),
        "fixture must land on an error tree, got {}",
        fresh.sexp()
    );
    assert!(
        doc.has_error(),
        "an error-introducing edit yields an error tree"
    );
    assert!(
        changed
            .iter()
            .any(|range| range.start <= 109 && 109 < range.end),
        "changed ranges {changed:?} must cover the inserted bytes"
    );
    eprintln!(
        "w13 F2 replay: sexp_equals_fresh={} changed={changed:?}",
        doc.sexp() == fresh.sexp()
    );
    assert_incremental_oracle(&registry, rust, &doc, &model, false);
}

/// W13 LOW F3: folds queried while edits are pending must not
/// mix the stale tree with the edited source snapshot; mirror
/// highlight's pending guard (empty until reparse). Pre-fix
/// this returned the pre-edit folds.
#[test]
fn w13_low1_pending_folds_return_empty_until_reparse() {
    let (registry, rust, _) = builtin_registry();
    let source = "fn outer() {\n    fn inner() {\n        let x = 1;\n    }\n    let y = 2;\n}\n";
    let mut doc = Document::open(&registry, rust, source).unwrap();
    assert!(
        !doc.folds().unwrap().is_empty(),
        "fixture must have folds before the edit"
    );
    let at = (source.len() - 2) as u32;
    let edit = input_edit(source, ByteRange { start: at, end: at }, "    let z = 3;\n").unwrap();
    doc.edited(&[edit]);
    assert_eq!(doc.pending_edit_count(), 1);
    let pending = doc.folds().unwrap();
    assert!(
        pending.is_empty(),
        "folds() while edits are pending must return empty (reparse first), got {pending:?}"
    );
    let pending_in = doc
        .folds_in(ByteRange {
            start: 0,
            end: doc.len_bytes(),
        })
        .unwrap();
    assert!(
        pending_in.is_empty(),
        "folds_in() while edits are pending must return empty (reparse first), got {pending_in:?}"
    );
    let mut model = source.to_string();
    model.insert_str(at as usize, "    let z = 3;\n");
    doc.reparse(&model).unwrap();
    let folds = doc.folds().unwrap();
    assert!(
        !folds.is_empty(),
        "folds must return after reparse lifts the pending guard"
    );
    assert_folds_normalised(&model, &folds);
}

/// W13 LOW F3: brackets_at while edits are pending must not
/// return a pair computed from the stale source snapshot;
/// mirror highlight's pending guard (None until reparse).
/// Pre-fix this returned the pre-edit pair. JSON is used so
/// the pre-fix result is the stale-source scanner pair itself
/// (JSON has no brackets query; the guard is language-agnostic).
#[test]
fn w13_low1_pending_brackets_at_returns_none_until_reparse() {
    let (registry, _, json) = builtin_registry();
    let source = "{\"a\": [1, 2]}";
    let open = source.find("[1, 2]").unwrap() as u32;
    let mut doc = Document::open(&registry, json, source).unwrap();
    let before = doc.brackets_at(open).unwrap().expect("pre-edit pair");
    assert_eq!(
        (before.0.start, before.1.start),
        (open, open + 5),
        "fixture pair before the edit"
    );
    let edit = input_edit(
        source,
        ByteRange {
            start: open + 1,
            end: open + 1,
        },
        "3",
    )
    .unwrap();
    doc.edited(&[edit]);
    assert_eq!(doc.pending_edit_count(), 1);
    let pending = doc.brackets_at(open).unwrap();
    assert_eq!(
        pending, None,
        "brackets_at while edits are pending must return None (reparse first), not a stale-source pair"
    );
    let mut model = source.to_string();
    model.insert(open as usize + 1, '3');
    doc.reparse(&model).unwrap();
    let pair = doc
        .brackets_at(open)
        .unwrap()
        .expect("pair after reparse lifts the pending guard");
    assert_eq!(
        (pair.0.start, pair.1.start),
        (open, open + 6),
        "pair must be computed from the reparsed text"
    );
}

// p95 measurement probe for the 050 section 8 incremental budget
// (<= 8 ms p95 over 100 edit positions on a 1k-line file). Divan
// reports fastest/slowest/median/mean but no percentile, so this
// ignored test is the p95 method: run with
//   cargo test --release -p scode-languages --test acceptance \
//     incremental_p95_probe -- --ignored --nocapture
// It times edited()+reparse() only (document setup is untimed),
// 5 rounds over the same 100 positions on fresh documents.
#[test]
#[ignore = "timing probe: run explicitly with --release --ignored --nocapture"]
fn incremental_p95_probe() {
    use std::time::Instant;
    if cfg!(debug_assertions) {
        // The 8 ms budget is a release target (PRD 050 §8); a debug build
        // is 10-40x slower and would fail misleadingly when someone runs
        // `cargo test -- --ignored` without `--release`.
        eprintln!("incremental_p95_probe: skipped in debug; run with --release --ignored");
        return;
    }
    let (registry, rust, _) = builtin_registry();
    let mut text = String::new();
    for i in 0..166 {
        text.push_str(&format!(
            "fn function_{i:04}() -> i32 {{\n    let value_{i} = {i};\n    let text = \"generated bench source {i}\";\n    // comment {i}\n    value_{i}\n}}\n"
        ));
    }
    while text.matches('\n').count() < 1000 {
        text.push_str("// padding\n");
    }
    let positions: Vec<u32> = (0..100)
        .map(|k| floor_boundary(&text, (text.len() * k / 101) as u32))
        .collect();
    let mut samples: Vec<Duration> = Vec::with_capacity(500);
    for _round in 0..5 {
        for &pos in &positions {
            let mut doc = Document::open(&registry, rust, &text).unwrap();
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
            let started = Instant::now();
            doc.edited(&[edit]);
            doc.reparse(&new_text).unwrap();
            samples.push(started.elapsed());
            std::hint::black_box(doc.parse_count());
        }
    }
    samples.sort();
    let at = |q: f64| samples[((samples.len() as f64 * q) as usize).min(samples.len() - 1)];
    let median = at(0.5);
    let p95 = at(0.95);
    let max = at(1.0);
    println!(
        "incremental 1char/1k over {} samples: median={median:?} p95={p95:?} max={max:?}",
        samples.len()
    );
    assert!(
        p95 <= Duration::from_millis(8),
        "p95 {p95:?} exceeds 8ms budget"
    );
}

fn w30_dense_1000() -> String {
    let mut source = String::new();
    for i in 0..1000 {
        source.push_str(&format!(
            "fn function_{i:04}() {{ let value_{i} = {i}; let text = \"generated {i}\"; }}\n"
        ));
    }
    source
}

#[test]
fn w34_highlight_inside_multibyte_char_clips_to_char_boundaries() {
    let (registry, rust, _) = builtin_registry();
    let mut source = String::new();
    source.push_str("fn main() {\n");
    source.push_str(
        "    let caf\u{e9}value = \"h\u{e9}llo \u{1f980}world\"; // caf\u{e9} comment \u{1f980}\n",
    );
    source.push_str("    let other_value = caf\u{e9}value + 42;\n");
    source.push_str("}\nfn helper() -> i32 { 7 }\n");
    let doc = Document::open(&registry, rust, &source).unwrap();
    let full = full_tokens(&doc);
    let crab = source.find('\u{1f980}').expect("crab") as u32;
    let e_acute = source.find('\u{e9}').expect("e acute") as u32;
    let ceil_boundary = |pos: u32| {
        let mut p = pos.min(source.len() as u32);
        while (p as usize) < source.len() && !source.is_char_boundary(p as usize) {
            p += 1;
        }
        p
    };
    for (lo, hi) in [
        (crab + 1, crab + 20),
        (crab + 2, crab + 20),
        (crab + 3, crab + 20),
        (e_acute + 1, e_acute + 12),
        (e_acute - 2, e_acute + 1),
    ] {
        let batch = doc.highlight(ByteRange { start: lo, end: hi }, Duration::from_secs(60));
        assert!(batch.complete, "range {lo}..{hi} must complete");
        for token in &batch.tokens {
            assert!(
                source.is_char_boundary(token.range.start as usize),
                "token start {} is not a char boundary for range {lo}..{hi}: {token:?}",
                token.range.start
            );
            assert!(
                source.is_char_boundary(token.range.end as usize),
                "token end {} is not a char boundary for range {lo}..{hi}: {token:?}",
                token.range.end
            );
        }
        let snapped_lo = floor_boundary(&source, lo);
        let snapped_hi = ceil_boundary(hi);
        assert_eq!(
            batch.tokens,
            w30_clip_merge(&full, snapped_lo, snapped_hi),
            "highlight {lo}..{hi} must equal clip-merge(full) snapped outward to {snapped_lo}..{snapped_hi}"
        );
    }
    let prefix = "fn main() { let s = \"";
    let pad = 4095usize.saturating_sub(prefix.len());
    let mut sliced_source = String::from(prefix);
    sliced_source.push_str(&"a".repeat(pad));
    sliced_source.push_str("\u{1f980}\"; }\nfn helper() -> i32 { 7 }\n");
    assert_eq!(sliced_source.find('\u{1f980}').expect("padded crab"), 4095);
    let sliced_doc = Document::open(&registry, rust, &sliced_source).unwrap();
    let sliced_full = full_tokens(&sliced_doc);
    let mut merged: Vec<EditorToken> = Vec::new();
    let mut from = 0u32;
    let mut calls = 0usize;
    loop {
        let batch = sliced_doc.highlight(
            ByteRange {
                start: from,
                end: sliced_doc.len_bytes(),
            },
            Duration::from_micros(50),
        );
        calls += 1;
        assert!(calls <= 500, "slicing did not terminate");
        for token in &batch.tokens {
            assert!(
                sliced_source.is_char_boundary(token.range.start as usize)
                    && sliced_source.is_char_boundary(token.range.end as usize),
                "sliced token {token:?} is not char-boundary aligned"
            );
        }
        for token in batch.tokens {
            match merged.last_mut() {
                Some(last) if last.kind == token.kind && last.range.end == token.range.start => {
                    last.range.end = token.range.end;
                }
                _ => merged.push(token),
            }
        }
        from = batch.next_from;
        if batch.complete {
            break;
        }
    }
    assert_eq!(
        merged, sliced_full,
        "sliced highlight must concatenate to full"
    );
}

fn w30_compile_samples(spec: &PackSpec, reps: usize) -> (f64, f64) {
    let mut samples = Vec::new();
    for _ in 0..reps {
        let cloned = spec.clone();
        let started = std::time::Instant::now();
        let (pack, warnings) = Pack::compile(cloned).unwrap();
        samples.push(started.elapsed());
        std::hint::black_box((pack.id.len(), warnings.len()));
    }
    samples.sort();
    (
        samples[0].as_secs_f64() * 1000.0,
        samples[samples.len() / 2].as_secs_f64() * 1000.0,
    )
}

fn w30_rust_spec() -> PackSpec {
    scode_languages::builtin_packs()
        .unwrap()
        .into_iter()
        .find(|s| s.id == "rust")
        .unwrap()
}

fn w34_hc_style_compile(
    grammar: &tree_sitter::Language,
    highlights_query: &str,
) -> tree_sitter::Query {
    let injection_query = "";
    let locals_query = "";
    let mut query_source =
        String::with_capacity(injection_query.len() + locals_query.len() + highlights_query.len());
    query_source.push_str(injection_query);
    let locals_query_offset = injection_query.len();
    query_source.push_str(locals_query);
    let highlights_query_offset = injection_query.len() + locals_query.len();
    query_source.push_str(highlights_query);
    let mut query = tree_sitter::Query::new(grammar, &query_source).expect("hc-style query");
    let mut locals_pattern_index = 0usize;
    let mut highlights_pattern_index = 0usize;
    for i in 0..query.pattern_count() {
        let pattern_offset = query.start_byte_for_pattern(i);
        if pattern_offset < highlights_query_offset {
            highlights_pattern_index += 1;
            if pattern_offset < locals_query_offset {
                locals_pattern_index += 1;
            }
        }
    }
    let mut combined_injections_query =
        tree_sitter::Query::new(grammar, injection_query).expect("hc-style injections query");
    for pattern_index in 0..locals_pattern_index {
        let settings = query.property_settings(pattern_index);
        if settings.iter().any(|s| &*s.key == "injection.combined") {
            query.disable_pattern(pattern_index);
        } else {
            combined_injections_query.disable_pattern(pattern_index);
        }
    }
    for i in 0..query.pattern_count() {
        let non_local = query
            .property_predicates(i)
            .iter()
            .any(|(prop, positive)| !*positive && prop.key.as_ref() == "local");
        std::hint::black_box(non_local);
    }
    std::hint::black_box((highlights_pattern_index, &combined_injections_query));
    query
}

#[test]
fn w34_o3_highlights_only_compile_beats_hc_style() {
    if cfg!(debug_assertions) {
        return;
    }
    let mut spec = w30_rust_spec();
    spec.folds_query = None;
    spec.brackets_query = None;
    let grammar = spec.grammar.clone();
    let highlights_query = spec.highlights_query.clone();
    for _ in 0..2 {
        let _ = Pack::compile(spec.clone()).unwrap();
        std::hint::black_box(w34_hc_style_compile(&grammar, &highlights_query));
        std::hint::black_box(
            tree_sitter::Query::new(&grammar, &highlights_query).expect("direct query"),
        );
    }
    let reps = 11usize;
    let mut pack_min = f64::INFINITY;
    let mut hc_min = f64::INFINITY;
    let mut direct_min = f64::INFINITY;
    for _ in 0..reps {
        let started = std::time::Instant::now();
        let (pack, warnings) = Pack::compile(spec.clone()).unwrap();
        pack_min = pack_min.min(started.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box((pack.id.len(), warnings.len()));
        let started = std::time::Instant::now();
        let query = w34_hc_style_compile(&grammar, &highlights_query);
        hc_min = hc_min.min(started.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(query.pattern_count());
        let started = std::time::Instant::now();
        let query = tree_sitter::Query::new(&grammar, &highlights_query).expect("direct query");
        direct_min = direct_min.min(started.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(query.pattern_count());
    }
    eprintln!(
        "w34_o3 pack_min={pack_min:.3}ms direct_min={direct_min:.3}ms hc_style_min={hc_min:.3}ms"
    );
    assert!(
        pack_min < 60.0,
        "w34_o3 pack compile min={pack_min:.3}ms ceiling=60.0ms"
    );
    assert!(
        direct_min + 1.0 <= hc_min,
        "w34_o3 direct min={direct_min:.3}ms must beat hc-style min={hc_min:.3}ms by >= 1.0ms"
    );
    assert!(
        pack_min + 1.0 <= hc_min,
        "w34_o3 pack min={pack_min:.3}ms must beat hc-style min={hc_min:.3}ms by >= 1.0ms"
    );
}

#[test]
fn w30_o4_full_compile_fast() {
    if cfg!(debug_assertions) {
        return;
    }
    let spec = w30_rust_spec();
    for _ in 0..2 {
        let _ = Pack::compile(spec.clone()).unwrap();
    }
    let (min_ms, median_ms) = w30_compile_samples(&spec, 9);
    eprintln!("w30_o4 min={min_ms:.3}ms median={median_ms:.3}ms");
    assert!(
        min_ms < 19.0,
        "w30_o4 full compile min={min_ms:.3}ms median={median_ms:.3}ms bound=19.0ms (pre-fix folds+brackets compiled eagerly)"
    );
}

#[test]
fn w30_o5_clean_reparse_discarding_ranges_fast() {
    if cfg!(debug_assertions) {
        return;
    }
    let (registry, rust, _) = builtin_registry();
    let source = w30_dense_1000();
    let at = source.find("value_500").expect("edit pos") as u32;
    let mut with_x = source.clone();
    with_x.insert(at as usize, 'x');
    let mut doc = Document::open(&registry, rust, &source).unwrap();
    assert!(!doc.has_error(), "fixture must parse clean");
    let mut current = source.clone();
    let mut samples = Vec::new();
    for rep in 0..31 {
        let (range, insert) = if rep % 2 == 0 {
            (ByteRange { start: at, end: at }, "x")
        } else {
            (
                ByteRange {
                    start: at,
                    end: at + 1,
                },
                "",
            )
        };
        let edit = input_edit(&current, range, insert).unwrap();
        doc.edited(&[edit]);
        current = if rep % 2 == 0 {
            with_x.clone()
        } else {
            source.clone()
        };
        let started = std::time::Instant::now();
        doc.reparse_skip_changed_ranges(&current).unwrap();
        samples.push(started.elapsed());
        std::hint::black_box(doc.parse_count());
        assert!(!doc.has_error(), "clean edit must stay clean");
    }
    samples.sort();
    let min_ms = samples[0].as_secs_f64() * 1000.0;
    let median_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
    assert!(
        min_ms < 0.80,
        "w30_o5 clean reparse discarding ranges min={min_ms:.3}ms median={median_ms:.3}ms bound=0.80ms (pre-fix always computes changed_ranges)"
    );
}

#[test]
fn w34_o2_characterization_changed_block_highlight_equals_clipped_full() {
    if cfg!(debug_assertions) {
        return;
    }
    let (registry, rust, _) = builtin_registry();
    let source = w30_dense_1000();
    let at = source.find("value_500").expect("edit pos") as u32;
    let block_start = (at / 4096) * 4096;
    let mut model = source.clone();
    model.insert(at as usize, 'x');
    let edit = input_edit(&source, ByteRange { start: at, end: at }, "x").unwrap();
    {
        let mut doc = Document::open(&registry, rust, &source).unwrap();
        doc.edited(&[edit]);
        doc.reparse(&model).unwrap();
        let block_end = (block_start + 4096).min(doc.len_bytes());
        let batch = doc.highlight(
            ByteRange {
                start: block_start,
                end: block_end,
            },
            Duration::from_secs(60),
        );
        assert!(batch.complete, "block highlight must complete");
        let expected = w30_clip_merge(&full_tokens(&doc), block_start, block_end);
        assert_eq!(
            batch.tokens, expected,
            "changed-block highlight must equal clipped full highlight"
        );
    }
    let mut samples = Vec::new();
    for _ in 0..7 {
        let mut doc = Document::open(&registry, rust, &source).unwrap();
        doc.edited(&[edit]);
        doc.reparse(&model).unwrap();
        let block_end = (block_start + 4096).min(doc.len_bytes());
        let started = std::time::Instant::now();
        let batch = doc.highlight(
            ByteRange {
                start: block_start,
                end: block_end,
            },
            Duration::from_secs(60),
        );
        samples.push(started.elapsed());
        assert!(batch.complete, "block highlight must complete");
        std::hint::black_box(batch.tokens.len());
    }
    samples.sort();
    let median_ms = samples[samples.len() / 2].as_secs_f64() * 1000.0;
    let min_ms = samples[0].as_secs_f64() * 1000.0;
    eprintln!("w34_o2 characterization block median={median_ms:.3}ms min={min_ms:.3}ms");
    assert!(
        median_ms < 1.5,
        "w34_o2 characterization changed-block highlight after 1-char edit median={median_ms:.3}ms min={min_ms:.3}ms bound=1.5ms (characterization guard, not a regression proof; full highlight measured 5.623ms pre-fix)"
    );
}

#[test]
fn w30_o5_skip_changed_ranges_matches_requested_tree() {
    let (registry, rust, _) = builtin_registry();
    let source = w30_dense_1000();
    let at = source.find("value_500").expect("edit pos") as u32;
    let mut model = source.clone();
    model.insert(at as usize, 'x');
    let edit = input_edit(&source, ByteRange { start: at, end: at }, "x").unwrap();
    let mut skipped = Document::open(&registry, rust, &source).unwrap();
    skipped.edited(&[edit]);
    skipped.reparse_skip_changed_ranges(&model).unwrap();
    let mut requested = Document::open(&registry, rust, &source).unwrap();
    requested.edited(&[edit]);
    let changed = requested.reparse(&model).unwrap();
    assert!(
        !changed.is_empty(),
        "requested reparse must still report changed ranges"
    );
    assert_eq!(
        skipped.sexp(),
        requested.sexp(),
        "skip variant tree must equal requested variant tree"
    );
    assert_eq!(skipped.parse_count(), requested.parse_count());
    assert_eq!(
        full_tokens(&skipped),
        full_tokens(&requested),
        "skip variant tokens must equal requested variant tokens"
    );
}

fn w30_clip_merge(tokens: &[EditorToken], lo: u32, hi: u32) -> Vec<EditorToken> {
    let mut v: Vec<_> = tokens
        .iter()
        .filter_map(|t| {
            let start = t.range.start.max(lo);
            let end = t.range.end.min(hi);
            (start < end).then_some(EditorToken {
                range: ByteRange::from_unordered(start, end),
                kind: t.kind,
            })
        })
        .collect();
    v.sort_by(|a, b| {
        a.range
            .start
            .cmp(&b.range.start)
            .then_with(|| b.range.end.cmp(&a.range.end))
    });
    let mut out: Vec<EditorToken> = Vec::with_capacity(v.len());
    for mut token in v {
        let mut action = 0u8;
        if let Some(last) = out.last_mut() {
            if token.range.start < last.range.end {
                token.range.start = last.range.end;
            }
            if token.range.start >= token.range.end {
                action = 2;
            } else if last.kind == token.kind && last.range.end == token.range.start {
                last.range.end = token.range.end;
                action = 1;
            }
        }
        if action == 0 {
            out.push(token);
        }
    }
    out
}

fn w67_fresh_rust_registry() -> (Registry, LanguageId) {
    let mut registry = Registry::new();
    let (pack, warnings) = Pack::compile(w30_rust_spec()).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    registry.register(pack).unwrap();
    let rust = registry.by_name("rust").unwrap();
    (registry, rust)
}

#[test]
fn w67_sl1_register_pack_fast() {
    if cfg!(debug_assertions) {
        return;
    }
    let spec = w30_rust_spec();
    for _ in 0..2 {
        let _ = Pack::compile(spec.clone()).unwrap();
    }
    let (min_ms, median_ms) = w30_compile_samples(&spec, 15);
    eprintln!("w67_sl1 register_pack min={min_ms:.3}ms median={median_ms:.3}ms bound=5.0ms");
    assert!(
        median_ms <= 5.0,
        "w67_sl1 register_pack median={median_ms:.3}ms min={min_ms:.3}ms bound=5.0ms"
    );
}

#[test]
fn w67_sl1_lazy_compile_differential_tokens() {
    let (lazy, lazy_rust, lazy_json) = builtin_registry();
    assert!(!lazy.get(lazy_rust).unwrap().highlights_ready());
    assert!(!lazy.get(lazy_json).unwrap().highlights_ready());
    let (warm, warm_rust, warm_json) = builtin_registry();
    assert!(warm.prewarm_highlights(warm_rust));
    assert!(warm.prewarm_highlights(warm_json));
    assert!(warm.get(warm_rust).unwrap().highlights_ready());
    assert!(warm.get(warm_json).unwrap().highlights_ready());
    let json_source = "{\"key\": \"val\", \"n\": 42, \"ok\": true, \"x\": null}";
    let cases: [(&str, LanguageId, LanguageId, &str); 3] = [
        ("golden", lazy_rust, warm_rust, GOLDEN_SOURCE),
        ("base", lazy_rust, warm_rust, BASE_SOURCE),
        ("json", lazy_json, warm_json, json_source),
    ];
    for (label, lazy_id, warm_id, source) in cases {
        let lazy_doc = Document::open(&lazy, lazy_id, source).unwrap();
        let lazy_tokens = full_tokens(&lazy_doc);
        assert!(!lazy_tokens.is_empty(), "{label}: lazy tokens empty");
        let lazy_pack = lazy.get(lazy_id).unwrap();
        assert!(
            lazy_pack.highlights_ready(),
            "{label}: lazy compile did not finish"
        );
        let first_query = lazy_pack.highlights().unwrap() as *const tree_sitter::Query;
        let warm_doc = Document::open(&warm, warm_id, source).unwrap();
        let warm_tokens = full_tokens(&warm_doc);
        assert_eq!(
            lazy_tokens, warm_tokens,
            "{label}: lazy vs prewarmed tokens"
        );
        let again = full_tokens(&lazy_doc);
        let second_query = lazy_pack.highlights().unwrap() as *const tree_sitter::Query;
        assert_eq!(
            first_query, second_query,
            "{label}: query must compile once"
        );
        assert_eq!(lazy_tokens, again, "{label}: repeat highlight tokens");
    }
    let json_pack = lazy.get(lazy_json).unwrap();
    assert!(
        json_pack.highlights_ready(),
        "json pack must be compiled after use"
    );
    assert!(json_pack.highlights().is_some());
}

#[test]
fn w67_sl2_prewarm_and_prewarm_all_for() {
    let mut registry = Registry::new();
    let warnings = scode_languages::register_all(&mut registry).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let rust = registry.by_name("rust").unwrap();
    let json = registry.by_name("json").unwrap();
    assert!(!registry.get(rust).unwrap().highlights_ready());
    assert!(!registry.get(json).unwrap().highlights_ready());
    assert!(registry.prewarm_highlights(rust));
    assert!(registry.get(rust).unwrap().highlights_ready());
    assert!(!registry.get(json).unwrap().highlights_ready());
    assert!(!registry.prewarm_highlights(LanguageId::new(999)));
    assert!(registry.get(rust).unwrap().prewarm_highlights());
    assert!(registry.get(rust).unwrap().highlights_ready());

    let root = std::env::temp_dir().join(format!("scode-w67-prewarm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("nested")).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(root.join("nested/data.json"), "{\"a\": 1}\n").unwrap();
    std::fs::write(root.join("notes.txt"), "plain\n").unwrap();
    let ids = registry.prewarm_all_for(&root);
    assert_eq!(ids, vec![rust, json]);
    assert!(registry.get(rust).unwrap().highlights_ready());
    assert!(registry.get(json).unwrap().highlights_ready());

    let file_ids = registry.prewarm_all_for(&root.join("nested/data.json"));
    assert_eq!(file_ids, vec![json]);
    let missing_ids = registry.prewarm_all_for(&root.join("missing.rs"));
    assert!(missing_ids.is_empty());
    let mut visible_registry = Registry::new();
    scode_languages::register_all(&mut visible_registry).unwrap();
    let visible_ids = visible_registry.prewarm_all_for_paths([
        Path::new("a.rs"),
        Path::new("b.json"),
        Path::new("c.rs"),
        Path::new("d.txt"),
    ]);
    assert_eq!(visible_ids, vec![rust, json]);
    assert!(visible_registry.get(rust).unwrap().highlights_ready());
    assert!(visible_registry.get(json).unwrap().highlights_ready());
    let _ = std::fs::remove_dir_all(&root);

    let (fresh, rust_id) = w67_fresh_rust_registry();
    let fresh_pack = fresh.get(rust_id).unwrap();
    assert!(!fresh_pack.highlights_ready());
    let doc = Document::open(&fresh, rust_id, GOLDEN_SOURCE).unwrap();
    let tokens = full_tokens(&doc);
    assert!(!tokens.is_empty());
    assert!(fresh_pack.highlights_ready());
}

#[test]
fn w67_sl3_concurrent_first_highlight_and_typing() {
    let mut observed_in_progress = false;
    for _attempt in 0..10 {
        let (registry, rust) = w67_fresh_rust_registry();
        let mut doc = Document::open(&registry, rust, GOLDEN_SOURCE).unwrap();
        let pack = registry.pack_arc(rust).unwrap();
        let worker = Arc::clone(&pack);
        let handle = std::thread::spawn(move || worker.prewarm_highlights());
        let deadline = Instant::now() + Duration::from_secs(2);
        while !pack.highlights_compiling() && !pack.highlights_ready() && Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        if !pack.highlights_compiling() {
            let joined = handle.join().unwrap();
            assert!(joined, "prewarm must eventually succeed");
            continue;
        }
        let started = Instant::now();
        let batch = doc.highlight(
            ByteRange {
                start: 0,
                end: doc.len_bytes(),
            },
            Duration::from_secs(60),
        );
        let highlight_elapsed = started.elapsed();
        if batch.complete {
            let joined = handle.join().unwrap();
            assert!(joined);
            assert!(!batch.tokens.is_empty());
            continue;
        }
        assert!(
            batch.tokens.is_empty(),
            "compiling highlight returns no tokens"
        );
        assert_eq!(batch.next_from, 0);
        let pos = GOLDEN_SOURCE.find("main").unwrap() as u32;
        let mut new_text = GOLDEN_SOURCE.to_string();
        new_text.insert(pos as usize, 'x');
        let edit = input_edit(
            GOLDEN_SOURCE,
            ByteRange {
                start: pos,
                end: pos,
            },
            "x",
        )
        .unwrap();
        let typing_started = Instant::now();
        doc.edited(&[edit]);
        doc.reparse(&new_text).unwrap();
        let typing_elapsed = typing_started.elapsed();
        if !cfg!(debug_assertions) {
            assert!(
                highlight_elapsed <= Duration::from_millis(8),
                "concurrent highlight blocked for {highlight_elapsed:?} (must be <= 8ms)"
            );
            assert!(
                typing_elapsed <= Duration::from_millis(8),
                "concurrent reparse took {typing_elapsed:?} (must be <= 8ms)"
            );
        }
        assert!(handle.join().unwrap(), "prewarm must succeed");
        assert!(pack.highlights_ready());
        let oracle = Document::open(&registry, rust, &new_text).unwrap();
        let expected = full_tokens(&oracle);
        let after = doc.highlight(
            ByteRange {
                start: 0,
                end: doc.len_bytes(),
            },
            Duration::from_secs(60),
        );
        assert!(after.complete);
        assert_eq!(
            after.tokens, expected,
            "typing during compile matches oracle"
        );
        observed_in_progress = true;
        break;
    }
    assert!(
        observed_in_progress,
        "never observed a concurrent compile in progress"
    );
}

#[test]
fn w67_sl4_unregister_drops_pack_and_reregister_compiles_once() {
    let (mut registry, rust) = w67_fresh_rust_registry();
    let old_pack = registry.pack_arc(rust).unwrap();
    let weak = Arc::downgrade(&old_pack);
    drop(old_pack);
    {
        let doc = Document::open(&registry, rust, GOLDEN_SOURCE).unwrap();
        let tokens = full_tokens(&doc);
        assert!(!tokens.is_empty());
        assert!(registry.get(rust).unwrap().highlights_ready());
        assert!(weak.upgrade().is_some());
    }
    assert!(registry.unregister(rust));
    assert!(
        weak.upgrade().is_none(),
        "old pack and OnceLock query must drop"
    );
    assert!(registry.get(rust).is_none());
    assert!(registry.by_name("rust").is_none());
    assert_eq!(registry.by_path(Path::new("x.rs")), None);
    assert_eq!(registry.len(), 0);
    assert!(!registry.unregister(rust));
    assert!(!registry.unregister_by_name("rust"));

    let (pack2, warnings2) = Pack::compile(w30_rust_spec()).unwrap();
    assert!(warnings2.is_empty());
    let register_warnings = registry.register(pack2).unwrap();
    assert!(register_warnings.is_empty(), "{register_warnings:?}");
    let new_id = registry.by_name("rust").unwrap();
    let new_pack = registry.pack_arc(new_id).unwrap();
    assert!(!new_pack.highlights_ready(), "re-registered pack is lazy");
    let doc = Document::open(&registry, new_id, GOLDEN_SOURCE).unwrap();
    let first = full_tokens(&doc);
    assert!(!first.is_empty());
    assert!(new_pack.highlights_ready());
    let query1 = new_pack.highlights().unwrap() as *const tree_sitter::Query;
    let second = full_tokens(&doc);
    let query2 = new_pack.highlights().unwrap() as *const tree_sitter::Query;
    assert_eq!(query1, query2, "query compiled once after re-register");
    assert_eq!(first, second);
    assert!(new_pack.drain_warnings().is_empty());
}

#[test]
fn w67_sl4_language_switch_drops_old_pack() {
    let (mut registry, rust) = w67_fresh_rust_registry();
    let old_pack = registry.pack_arc(rust).unwrap();
    let weak = Arc::downgrade(&old_pack);
    drop(old_pack);
    let mut engine = HighlightEngine::new();
    let old_doc = Document::open(&registry, rust, "fn a() {}\n").unwrap();
    engine.insert(DocId(1), old_doc);
    let batch = engine
        .highlight(
            DocId(1),
            ByteRange {
                start: 0,
                end: "fn a() {}\n".len() as u32,
            },
            Duration::from_secs(60),
        )
        .unwrap();
    assert!(batch.complete && !batch.tokens.is_empty());
    assert!(weak.upgrade().is_some());
    assert!(registry.unregister(rust));
    assert!(
        weak.upgrade().is_some(),
        "old document still holds the old pack"
    );

    let (pack2, warnings2) = Pack::compile(w30_rust_spec()).unwrap();
    assert!(warnings2.is_empty());
    registry.register(pack2).unwrap();
    let new_id = registry.by_name("rust").unwrap();
    let new_doc = Document::open(&registry, new_id, "fn b() {}\n").unwrap();
    let replaced = engine.insert(DocId(1), new_doc);
    assert!(replaced.is_some());
    drop(replaced);
    assert!(
        weak.upgrade().is_none(),
        "language switch must drop the old pack and its OnceLock cell"
    );
    let batch = engine
        .highlight(
            DocId(1),
            ByteRange {
                start: 0,
                end: "fn b() {}\n".len() as u32,
            },
            Duration::from_secs(60),
        )
        .unwrap();
    assert!(batch.complete && !batch.tokens.is_empty());
    assert!(registry.get(new_id).unwrap().highlights_ready());
}

#[test]
#[ignore = "timing probe: run explicitly with --release --ignored --nocapture"]
fn w67_sl2_first_highlight_probe() {
    if cfg!(debug_assertions) {
        eprintln!("w67_sl2_first_highlight_probe: skipped in debug; run with --release --ignored");
        return;
    }
    let source = GOLDEN_SOURCE;
    let mut without_prewarm = Vec::new();
    let mut with_prewarm = Vec::new();
    let mut prewarm_cost = Vec::new();
    for _ in 0..21 {
        let (registry, rust) = w67_fresh_rust_registry();
        let doc = Document::open(&registry, rust, source).unwrap();
        let started = Instant::now();
        let batch = doc.highlight(
            ByteRange {
                start: 0,
                end: doc.len_bytes(),
            },
            Duration::from_secs(60),
        );
        without_prewarm.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(batch.complete && !batch.tokens.is_empty());

        let (registry, rust) = w67_fresh_rust_registry();
        let doc = Document::open(&registry, rust, source).unwrap();
        let started = Instant::now();
        assert!(registry.prewarm_highlights(rust));
        prewarm_cost.push(started.elapsed().as_secs_f64() * 1000.0);
        let started = Instant::now();
        let batch = doc.highlight(
            ByteRange {
                start: 0,
                end: doc.len_bytes(),
            },
            Duration::from_secs(60),
        );
        with_prewarm.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(batch.complete && !batch.tokens.is_empty());
    }
    fn summary(samples: &mut [f64]) -> (f64, f64) {
        samples.sort_by(|a, b| a.total_cmp(b));
        (samples[0], samples[samples.len() / 2])
    }
    let (wo_min, wo_p50) = summary(&mut without_prewarm);
    let (w_min, w_p50) = summary(&mut with_prewarm);
    let (p_min, p_p50) = summary(&mut prewarm_cost);
    eprintln!(
        "w67_sl2 first_highlight without_prewarm min={wo_min:.3}ms p50={wo_p50:.3}ms; prewarm_all_cost min={p_min:.3}ms p50={p_p50:.3}ms; with_prewarm min={w_min:.3}ms p50={w_p50:.3}ms"
    );
    assert!(
        w_p50 < wo_p50,
        "prewarmed first highlight p50 {w_p50:.3}ms must beat unprewarmed {wo_p50:.3}ms"
    );
}
