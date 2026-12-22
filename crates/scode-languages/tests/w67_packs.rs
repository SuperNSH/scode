use proptest::prelude::*;
use scode_syntax::{ByteRange, Document, EditorToken, Registry, TokenKind, input_edit};
use std::path::Path;
use std::time::Duration;

fn registry() -> Registry {
    let mut registry = Registry::new();
    let warnings = scode_languages::register_all(&mut registry).expect("register");
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    registry
}

fn tokens(doc: &Document) -> Vec<EditorToken> {
    let batch = doc.highlight(
        ByteRange {
            start: 0,
            end: doc.len_bytes(),
        },
        Duration::from_secs(60),
    );
    assert!(batch.complete);
    batch.tokens
}

fn token_text<'a>(source: &'a str, token: &EditorToken) -> &'a str {
    &source[token.range.start as usize..token.range.end as usize]
}

#[test]
fn w67_six_p0_packs_registered_resolve_and_highlight() {
    let reg = registry();
    assert_eq!(reg.len(), 6, "expected six P0 packs");
    for id in ["typescript", "python", "json", "markdown", "go", "rust"] {
        assert!(reg.by_name(id).is_some(), "missing pack {id}");
    }
    let ts = reg.by_name("typescript").unwrap();
    assert_eq!(reg.by_path(Path::new("x.ts")), Some(ts));
    assert_eq!(reg.by_path(Path::new("x.tsx")), Some(ts));
    assert_eq!(reg.by_path(Path::new("x.py")), reg.by_name("python"));
    assert_eq!(reg.by_path(Path::new("x.md")), reg.by_name("markdown"));
    assert_eq!(reg.by_path(Path::new("x.go")), reg.by_name("go"));
    assert_eq!(
        reg.by_first_line("#!/usr/bin/env python3"),
        reg.by_name("python")
    );
    let cases = [
        (
            "typescript",
            "// c\nfunction add(a: number, b: number): number {\n    return a + b + 1;\n}\nconst s = \"hi\";\n",
        ),
        (
            "python",
            "# c\ndef add(a, b):\n    return a + b + 1\ns = \"hi\"\n",
        ),
        ("json", "{\n  \"key\": [1, true, \"s\"]\n}\n"),
        (
            "markdown",
            "# Heading\n\n- one\n- two\n\n```rust\nfn f() {}\n```\n",
        ),
        (
            "go",
            "// c\npackage main\n\nfunc add(a int, b int) int {\n    return a + b + 1\n}\nconst s = \"hi\"\n",
        ),
        (
            "rust",
            "// c\nfn main() {\n    let x = 42;\n    println!(\"{}\", x);\n}\n",
        ),
    ];
    for (id, source) in cases {
        let lang = reg.by_name(id).unwrap();
        let doc = Document::open(&reg, lang, source).unwrap_or_else(|e| panic!("open {id}: {e:?}"));
        let full = tokens(&doc);
        assert!(!full.is_empty(), "no tokens for {id}");
        assert!(
            full.iter().all(|t| TokenKind::ALL.contains(&t.kind)),
            "unknown token kind for {id}"
        );
        let folds = doc.folds().unwrap();
        assert!(!folds.is_empty(), "no folds for {id}");
    }
    assert!(
        reg.get(reg.by_name("json").unwrap())
            .unwrap()
            .brackets()
            .is_none()
    );
    assert!(
        reg.get(reg.by_name("markdown").unwrap())
            .unwrap()
            .brackets()
            .is_none()
    );
}

#[test]
fn w67_new_packs_token_class_snapshots() {
    let reg = registry();
    let py = reg.by_name("python").unwrap();
    let source = "def greet(name):\n    return \"hi \" + name\n";
    let doc = Document::open(&reg, py, source).unwrap();
    let got: Vec<(String, TokenKind)> = tokens(&doc)
        .iter()
        .map(|t| (token_text(source, t).to_string(), t.kind))
        .collect();
    assert!(
        got.iter()
            .any(|(text, kind)| text == "def" && *kind == TokenKind::Keyword),
        "{got:?}"
    );
    assert!(
        got.iter()
            .any(|(text, kind)| text == "greet" && *kind == TokenKind::Title),
        "{got:?}"
    );
    assert!(
        got.iter()
            .any(|(text, kind)| text == "\"hi \"" && *kind == TokenKind::String),
        "{got:?}"
    );

    let go = reg.by_name("go").unwrap();
    let source = "package main\nfunc add(a int) int { return 1 }\n";
    let doc = Document::open(&reg, go, source).unwrap();
    let got: Vec<(String, TokenKind)> = tokens(&doc)
        .iter()
        .map(|t| (token_text(source, t).to_string(), t.kind))
        .collect();
    assert!(
        got.iter()
            .any(|(text, kind)| text == "func" && *kind == TokenKind::Keyword),
        "{got:?}"
    );
    assert!(
        got.iter()
            .any(|(text, kind)| text == "add" && *kind == TokenKind::Title),
        "{got:?}"
    );

    let ts = reg.by_name("typescript").unwrap();
    let source = "const n: number = 42;\nfunction f() { return \"x\"; }\n";
    let doc = Document::open(&reg, ts, source).unwrap();
    let got: Vec<(String, TokenKind)> = tokens(&doc)
        .iter()
        .map(|t| (token_text(source, t).to_string(), t.kind))
        .collect();
    assert!(
        got.iter()
            .any(|(text, kind)| text == "const" && *kind == TokenKind::Keyword),
        "{got:?}"
    );
    assert!(
        got.iter()
            .any(|(text, kind)| text == "42" && *kind == TokenKind::Number),
        "{got:?}"
    );

    let md = reg.by_name("markdown").unwrap();
    let source = "# Heading\n\ntext\n";
    let doc = Document::open(&reg, md, source).unwrap();
    let got: Vec<(String, TokenKind)> = tokens(&doc)
        .iter()
        .map(|t| (token_text(source, t).to_string(), t.kind))
        .collect();
    assert!(!got.is_empty(), "{got:?}");
}

#[test]
fn w67_folds_and_brackets_for_promised_packs() {
    let reg = registry();
    let brackets = [
        (
            "typescript",
            "function f(x: number) {\n  return (x + 1);\n}\n",
            "(x + 1)",
        ),
        ("python", "def f(x):\n    return (x + 1)\n", "(x + 1)"),
        (
            "go",
            "package main\nfunc f(x int) int {\n\treturn (x + 1)\n}\n",
            "(x + 1)",
        ),
        ("rust", "fn f(x: i32) -> i32 {\n    (x + 1)\n}\n", "(x + 1)"),
    ];
    for (id, source, needle) in brackets {
        let lang = reg.by_name(id).unwrap();
        let doc = Document::open(&reg, lang, source).unwrap();
        let open = source.find(needle).unwrap() as u32;
        let pair = doc
            .brackets_at(open)
            .unwrap()
            .unwrap_or_else(|| panic!("no pair for {id}"));
        assert_eq!(pair.0.start, open, "{id}");
        assert_eq!(pair.1.start, open + needle.len() as u32 - 1, "{id}");
    }
    let md = reg.by_name("markdown").unwrap();
    let source = "# A\n\ntext\n\n# B\n\nmore\n";
    let doc = Document::open(&reg, md, source).unwrap();
    assert!(!doc.folds().unwrap().is_empty());
}

fn sources() -> [(&'static str, &'static str); 6] {
    [
        (
            "typescript",
            "function add(a: number, b: number) {\n  return a + b;\n}\nconst x = 1;\n",
        ),
        ("python", "def add(a, b):\n    return a + b\nx = 1\n"),
        ("json", "{\"a\": [1, 2], \"b\": {\"c\": true}}\n"),
        (
            "markdown",
            "# Title\n\n- item one\n- item two\n\n```rust\nfn f() {}\n```\n",
        ),
        (
            "go",
            "package main\n\nfunc add(a int, b int) int {\n\treturn a + b\n}\n",
        ),
        (
            "rust",
            "fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\nfn main() { let x = 1; }\n",
        ),
    ]
}

const INSERTS: &[&str] = &["x", "é", "🦀", " fn ", "\"s\"", "//c\n", "42", "}"];

fn apply_model_edit(
    text: &mut String,
    doc: &mut Document,
    at_seed: u32,
    remove_seed: u32,
    insert: &str,
    reparse: bool,
) -> bool {
    let previous_had_error = doc.has_error();
    let mut at = at_seed.min(text.len() as u32);
    while at > 0 && !text.is_char_boundary(at as usize) {
        at -= 1;
    }
    let mut end = at.saturating_add(remove_seed).min(text.len() as u32);
    while end > at && !text.is_char_boundary(end as usize) {
        end -= 1;
    }
    let edit = input_edit(text, ByteRange { start: at, end }, insert).unwrap();
    doc.edited(&[edit]);
    text.replace_range(at as usize..end as usize, insert);
    if reparse {
        doc.reparse(text).unwrap();
    }
    previous_had_error
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn w67_incremental_equals_fresh_after_100_edits_all_packs(
        pack_idx in 0usize..6,
        edits in prop::collection::vec((0u32..48, 0u32..4, 0usize..8), 100),
    ) {
        let reg = registry();
        let (id, base) = sources()[pack_idx];
        let lang = reg.by_name(id).unwrap();
        let mut model = base.to_string();
        let mut doc = Document::open(&reg, lang, &model).unwrap();
        for (i, (at, remove, ins)) in edits.iter().enumerate() {
            let reparse = i != 99;
            let previous_had_error =
                apply_model_edit(&mut model, &mut doc, *at, *remove, INSERTS[ins % INSERTS.len()], reparse);
            if reparse {
                let fresh = Document::open(&reg, lang, &model).unwrap();
                if !doc.has_error() {
                    prop_assert!(!fresh.has_error());
                    prop_assert_eq!(doc.sexp(), fresh.sexp());
                    prop_assert_eq!(tokens(&doc), tokens(&fresh));
                } else {
                    prop_assert!(fresh.has_error() || previous_had_error);
                }
            }
        }
    }
}
