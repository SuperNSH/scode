//! Integration tests for structural search.

use scode_search::{
    CancelToken, RuleSpec, StructuralMatch, StructuralQuery, StructuralSink, search_structural,
    support_lang_for,
};
use scode_syntax::{LanguageId, Registry};
use std::path::{Path, PathBuf};

fn registry() -> (Registry, LanguageId, LanguageId) {
    let mut reg = Registry::new();
    for spec in scode_languages::builtin_packs().expect("builtin packs") {
        let (pack, _warnings) = scode_syntax::Pack::compile(spec).expect("compile pack");
        reg.register(pack).expect("register pack");
    }
    let rust = reg.by_name("rust").expect("rust pack");
    let json = reg.by_name("json").expect("json pack");
    (reg, rust, json)
}

#[derive(Default)]
struct Collect {
    matches: Vec<StructuralMatch>,
    files: Vec<PathBuf>,
}

impl StructuralSink for Collect {
    fn on_file(&mut self, path: &Path) -> bool {
        self.files.push(path.to_path_buf());
        true
    }
    fn on_match(&mut self, m: StructuralMatch) -> bool {
        self.matches.push(m);
        true
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[StructuralMatch]) {}
}

fn search_pattern(
    root: &Path,
    reg: &Registry,
    lang: LanguageId,
    pattern: &str,
) -> Vec<StructuralMatch> {
    let q = StructuralQuery::new(lang, pattern);
    let mut sink = Collect::default();
    let report = search_structural(None, root, reg, &q, &mut sink, &CancelToken::new(), 4)
        .unwrap_or_else(|e| panic!("pattern {pattern:?} failed: {e:?}"));
    assert_eq!(report.matches, sink.matches.len());
    sink.matches
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

#[test]
fn canonical_patterns_rust() {
    let (reg, rust, _) = registry();
    // 20 canonical patterns over tests/fixtures/canonical.rs.
    // Counts include overlapping/nested matches (one per matching
    // node), verified by inspecting the matched texts against
    // ast-grep-core 0.51.4. Note the verified quirk: the
    // `fn $NAME($$$ARGS) { $$$BODY }` shape matches only the
    // multi-statement bodies (main, uses) in 0.51.4 — typed
    // signatures and single-statement bodies do not match it,
    // while the `pub`/`unsafe` variants do match theirs.
    let cases: &[(&str, usize)] = &[
        ("fn $NAME($$$ARGS) { $$$BODY }", 2),
        ("let $X = $Y;", 7),
        ("println!($$$ARGS)", 1),
        ("struct $NAME { $$$BODY }", 1),
        ("const $NAME: $T = $V;", 1),
        ("static $NAME: $T = $V;", 1),
        ("trait $NAME { $$$BODY }", 1),
        ("enum $NAME { $$$BODY }", 1),
        ("impl $T { $$$BODY }", 1),
        ("$A + $B", 1),
        ("return;", 1),
        ("break;", 1),
        ("if $COND { $$$BODY }", 1),
        ("while $COND { $$$BODY }", 1),
        ("match $EXPR { $$$BODY }", 1),
        ("{ let $X = $Y; }", 2),
        ("unsafe fn $NAME($$$ARGS) { $$$BODY }", 1),
        ("pub fn $NAME($$$ARGS) { $$$BODY }", 1),
        ("$T { $$$BODY }", 1),
        ("Some($V)", 1),
    ];
    assert_eq!(cases.len(), 20);
    for (pattern, expected) in cases {
        let got = search_pattern(&fixtures_dir(), &reg, rust, pattern);
        assert_eq!(
            got.len(),
            *expected,
            "pattern {pattern:?} texts: {:?}",
            got.iter()
                .map(|m| m.matched_text.as_ref())
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn canonical_pattern_json() {
    // Verified against ast-grep-core 0.51.4: JSON object *patterns*
    // (`{"name": $V}`) match nothing on this fixture, while a
    // kind+matches rule over `pair` nodes matches the name pair.
    let (reg, _, json) = registry();
    let rule = RuleSpec::from_yaml("kind: \"pair\"\nmatches: \"name\"\n").expect("yaml");
    let q = StructuralQuery {
        language: json,
        rule: Some(rule),
        ..StructuralQuery::default()
    };
    let mut sink = Collect::default();
    let report = search_structural(
        None,
        &fixtures_dir(),
        &reg,
        &q,
        &mut sink,
        &CancelToken::new(),
        2,
    )
    .expect("search");
    assert_eq!(report.matches, 1);
    assert_eq!(sink.matches[0].matched_text.as_ref(), "\"name\": \"scode\"");
}

#[test]
fn captures_and_ranges() {
    let (reg, rust, _) = registry();
    let got = search_pattern(&fixtures_dir(), &reg, rust, "fn $NAME($$$ARGS) { $$$BODY }");
    let main = got
        .iter()
        .find(|m| m.matched_text.starts_with("fn main"))
        .expect("main match");
    let name_cap = main
        .captures
        .iter()
        .find(|(n, _)| n == "NAME")
        .expect("NAME capture");
    assert!(name_cap.1.start < name_cap.1.end);
    assert!(main.range.start < main.range.end);
    assert!(main.captures.iter().any(|(n, _)| n == "BODY"));
}

#[test]
fn yaml_rule_inside_has_not_constraints_fix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = "fn outer() {\n    let x = add(1, 2);\n    let y = 0;\n}\nfn other() {\n    let x = 3;\n}\n";
    std::fs::write(dir.path().join("a.rs"), src).expect("write");
    let (reg, rust, _) = registry();
    let rule = RuleSpec::from_yaml(
        "pattern: \"let $X = $Y;\"\n\
         inside:\n  pattern: \"fn outer($$$ARGS) { $$$BODY }\"\n\
         has:\n  pattern: \"add($$$ARGS)\"\n\
         not:\n  pattern: \"let $X = 0;\"\n\
         matches: \"^let\"\n\
         constraints:\n  X: \"^x$\"\n\
         fix: \"let $X = $Y + 1;\"\n",
    )
    .expect("yaml rule");
    let q = StructuralQuery {
        language: rust,
        rule: Some(rule),
        ..StructuralQuery::default()
    };
    let mut sink = Collect::default();
    let report = search_structural(
        None,
        dir.path(),
        &reg,
        &q,
        &mut sink,
        &CancelToken::new(),
        2,
    )
    .expect("search");
    assert_eq!(
        report.matches, 1,
        "only the x = add(..) line: {:?}",
        sink.matches
    );
    let m = &sink.matches[0];
    assert_eq!(
        m.fix_preview.as_deref(),
        Some("let x = add(1, 2) + 1;"),
        "fix preview"
    );
    assert!(m.captures.iter().any(|(n, _)| n == "X"));
    assert!(m.captures.iter().any(|(n, _)| n == "Y"));
}

#[test]
fn invalid_rule_inputs_are_parse_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.rs"), "fn f() {}\n").expect("write");
    let (reg, rust, _) = registry();
    // Invalid pattern.
    let q = StructuralQuery::new(rust, "fn $NAME( {");
    let mut sink = Collect::default();
    let err = search_structural(
        None,
        dir.path(),
        &reg,
        &q,
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect_err("bad pattern");
    assert_eq!(err.code.as_str(), "E_PARSE", "{err}");

    // Invalid kind.
    let rule = RuleSpec::from_yaml("kind: \"not_a_kind_xyz\"\n").expect("yaml");
    let q = StructuralQuery {
        language: rust,
        rule: Some(rule),
        ..StructuralQuery::default()
    };
    let err = search_structural(
        None,
        dir.path(),
        &reg,
        &q,
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect_err("bad kind");
    assert_eq!(err.code.as_str(), "E_PARSE", "{err}");

    // Malformed YAML carries the offending text.
    let err = RuleSpec::from_yaml("pattern: [unclosed\n").expect_err("bad yaml");
    assert_eq!(err.code.as_str(), "E_PARSE");
    assert!(err.message.contains("pattern"), "message: {err}");

    // Constraint on an uncaptured variable.
    let rule = RuleSpec::from_yaml("pattern: \"let $X = $Y;\"\nconstraints:\n  Z: \"^a$\"\n")
        .expect("yaml");
    let q = StructuralQuery {
        language: rust,
        rule: Some(rule),
        ..StructuralQuery::default()
    };
    let err = search_structural(
        None,
        dir.path(),
        &reg,
        &q,
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect_err("bad constraint var");
    assert_eq!(err.code.as_str(), "E_PARSE", "{err}");
}

#[test]
fn fuel_budget_stops_catastrophic_rule() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Deeply nested calls: a $$$ pattern over this tree is the
    // pathological shape PRD 050 §6 bounds with fuel.
    let mut src = String::from("fn f() { let v = ");
    for _ in 0..200 {
        src.push_str("g(");
    }
    src.push('1');
    for _ in 0..200 {
        src.push(')');
    }
    src.push_str("; }\n");
    std::fs::write(dir.path().join("a.rs"), &src).expect("write");
    let (reg, rust, _) = registry();
    let q = StructuralQuery {
        language: rust,
        pattern: "g($$$A)".to_string(),
        fuel_nodes: 16,
        ..StructuralQuery::default()
    };
    let mut sink = Collect::default();
    let err = search_structural(
        None,
        dir.path(),
        &reg,
        &q,
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect_err("fuel exceeded");
    assert_eq!(err.code.as_str(), "E_UNSUPPORTED", "{err}");
    assert_eq!(err.message, "rule too expensive");
}

#[test]
fn large_file_skip_and_opt_in() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut src = String::new();
    // > 2 MiB of comments plus one real function.
    while src.len() < 2 * 1024 * 1024 + 1024 {
        src.push_str("// padding padding padding padding padding padding\n");
    }
    src.push_str("fn target() {}\n");
    std::fs::write(dir.path().join("big.rs"), &src).expect("write");
    let (reg, rust, _) = registry();
    let mut sink = Collect::default();
    let q = StructuralQuery::new(rust, "fn $NAME($$$ARGS) { $$$BODY }");
    let report = search_structural(
        None,
        dir.path(),
        &reg,
        &q,
        &mut sink,
        &CancelToken::new(),
        2,
    )
    .expect("search");
    assert_eq!(report.matches, 0, "skipped by default");
    let q = StructuralQuery {
        opt_in_large: true,
        ..StructuralQuery::new(rust, "fn $NAME($$$ARGS) { $$$BODY }")
    };
    let report = search_structural(
        None,
        dir.path(),
        &reg,
        &q,
        &mut sink,
        &CancelToken::new(),
        2,
    )
    .expect("search opted in");
    assert_eq!(report.matches, 1);
}

#[test]
fn rewrite_plan_matches_expected_fixed_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = "fn f() {\n    let x = 1;\n}\n";
    let path = dir.path().join("a.rs");
    std::fs::write(&path, src).expect("write");
    let (reg, rust, _) = registry();
    let q = StructuralQuery {
        language: rust,
        pattern: "let $X = $Y;".to_string(),
        fix: Some("let $X = $Y + 1;".to_string()),
        ..StructuralQuery::default()
    };
    let mut sink = Collect::default();
    search_structural(
        None,
        dir.path(),
        &reg,
        &q,
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect("search");
    assert_eq!(sink.matches.len(), 1);
    let plan = scode_search::build_apply_plan(&path, src, &sink.matches).expect("plan");
    assert_eq!(
        plan.fixed_text.as_ref(),
        "fn f() {\n    let x = 1 + 1;\n}\n"
    );
    assert!(!plan.utf16_edits.is_empty());
}

#[test]
fn structural_cancel_via_sink() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut src = String::new();
    for i in 0..50 {
        src.push_str(&format!("fn f{i}() {{ let x = {i}; }}\n"));
    }
    std::fs::write(dir.path().join("a.rs"), &src).expect("write");
    let (reg, rust, _) = registry();
    struct CancelOnFirst {
        token: CancelToken,
        after: usize,
        seen: usize,
    }
    impl StructuralSink for CancelOnFirst {
        fn on_file(&mut self, _p: &Path) -> bool {
            true
        }
        fn on_match(&mut self, _m: StructuralMatch) -> bool {
            if self.token.is_cancelled() {
                self.after += 1;
            }
            self.seen += 1;
            if self.seen == 1 {
                self.token.cancel();
            }
            true
        }
        fn on_file_done(&mut self, _p: &Path, _m: &[StructuralMatch]) {}
    }
    let token = CancelToken::new();
    let mut sink = CancelOnFirst {
        token: token.child(),
        after: 0,
        seen: 0,
    };
    let q = StructuralQuery::new(rust, "let $X = $Y;");
    let report =
        search_structural(None, dir.path(), &reg, &q, &mut sink, &token, 2).expect("search");
    assert!(report.cancelled);
    assert_eq!(sink.after, 0, "no emission after cancel");
    assert_eq!(sink.seen, 1);
}

#[test]
fn language_resolution_errors() {
    let (reg, rust, _) = registry();
    let lang = support_lang_for(&reg, rust).expect("rust resolves");
    assert_eq!(format!("{lang:?}"), "Rust");
    let err = support_lang_for(&reg, LanguageId::new(999)).expect_err("unknown id");
    assert_eq!(err.code.as_str(), "E_UNSUPPORTED");
}
