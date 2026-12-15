//! W12 regression tests for the W11 review of scode-search
//! (`research/notes/W11-review-search.md` findings N1-N5).
//!
//! Each `n*_` test names the finding it closes and asserts the
//! post-fix behaviour; every MEDIUM test fails on the pre-fix
//! code (proven by running this file against stashed pre-fix
//! `src/`, assertion texts recorded in
//! `research/notes/W12-fix-search.md`).

use scode_index::FileIndex as _;
use scode_search::{
    CancelToken, Case, CollectSink, FileMatch, RuleSpec, StructuralMatch, StructuralQuery,
    StructuralSink, TextQuery, search_structural, search_text,
};
use scode_syntax::{LanguageId, Registry};
use std::path::{Path, PathBuf};
use std::time::Duration;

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

fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).expect("mkdir");
    }
    std::fs::write(&p, content).expect("write fixture");
    p
}

fn run_text(root: &Path, q: &TextQuery) -> Vec<FileMatch> {
    let mut sink = CollectSink::new();
    let report = search_text(None, root, q, &mut sink, &CancelToken::new(), 1).expect("search");
    assert_eq!(report.matches, sink.matches.len());
    sink.matches
}

#[derive(Default)]
struct Collect {
    matches: Vec<StructuralMatch>,
}

impl StructuralSink for Collect {
    fn on_file(&mut self, _path: &Path) -> bool {
        true
    }
    fn on_match(&mut self, m: &StructuralMatch) -> bool {
        self.matches.push(m.clone());
        true
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[StructuralMatch]) {}
}

fn search_rule(
    root: &Path,
    reg: &Registry,
    lang: LanguageId,
    yaml: &str,
) -> Result<Vec<StructuralMatch>, scode_proto::ScodeError> {
    let rule = RuleSpec::from_yaml(yaml).expect("yaml");
    let q = StructuralQuery {
        language: lang,
        rule: Some(rule),
        ..StructuralQuery::default()
    };
    let mut sink = Collect::default();
    search_structural(None, root, reg, &q, &mut sink, &CancelToken::new(), 1)?;
    Ok(sink.matches)
}

// ---------------------------------------------------------------- N1

#[test]
fn n1_smart_case_regex_spans_uppercase_only_in_property_class() {
    // W11 N1 reproducer 1 (verified against `rg --json --smart-case`):
    // uppercase appears only inside `\p{Lu}`, so grep-regex smart
    // case is case-insensitive (`any_literal && !any_uppercase` over
    // literal AST nodes) and `\p{Lu}` itself case-folds. Lines and
    // spans must both match rg: (0,2), (3,5), (7,9) absolute UTF-16.
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.txt", "AU\nau\nxaB\n");
    let q = TextQuery {
        pattern: r"a\p{Lu}".to_string(),
        is_regex: true,
        case: Case::Smart,
        ..TextQuery::default()
    };
    assert!(
        q.case_insensitive_resolved(),
        "a\\p{{Lu}} must resolve insensitive"
    );
    let m = run_text(dir.path(), &q);
    let spans: Vec<(u32, u32)> = m.iter().map(|x| (x.range.start, x.range.end)).collect();
    assert_eq!(
        spans,
        vec![(0, 2), (3, 5), (7, 9)],
        "rg --json spans: {m:?}"
    );
}

#[test]
fn n1_smart_case_regex_spans_escaped_uppercase_literal() {
    // W11 N1 reproducer 2 (verified against rg): `\x41` is the
    // literal 'A', so smart case is sensitive and the only match
    // in `abc Abc` is `Abc` at 4..7, not `abc` at 0..3.
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "b.txt", "abc Abc\n");
    let q = TextQuery {
        pattern: r"\x41bc".to_string(),
        is_regex: true,
        case: Case::Smart,
        ..TextQuery::default()
    };
    assert!(
        !q.case_insensitive_resolved(),
        "\\x41bc must resolve sensitive"
    );
    let m = run_text(dir.path(), &q);
    assert_eq!(m.len(), 1);
    assert_eq!((m[0].range.start, m[0].range.end), (4, 7), "rg span: {m:?}");
}

#[test]
fn n1_case_insensitive_resolved_matches_grep_ast_analysis() {
    // grep-regex `AstAnalysis` cases (its own unit table): smart
    // case counts uppercase only in literal AST nodes (class
    // range endpoints included) and requires any literal at all.
    let cases: &[(&str, bool)] = &[
        ("", false),
        ("foo", true),
        ("Foo", false),
        ("foO", false),
        (r"foo\\", true),
        (r"foo\w", true),
        (r"foo\S", true),
        (r"foo\p{Ll}", true),
        (r"foo[a-z]", true),
        (r"foo[A-Z]", false),
        (r"foo[\S\t]", true),
        (r"foo\\S", false),
        (r"\p{Ll}", false),
        (r"aBc\w", false),
        (r"a\u0061", true),
        (r"a\p{Lu}", true),
        (r"\x41bc", false),
        (r"[\d]", false),
        (r"[[:upper:]]", false),
        (r"(?P<Name>a)", true),
        (r"a{2,3}", true),
        (r"\bfoo\b", true),
    ];
    for (pattern, want) in cases {
        let q = TextQuery {
            pattern: (*pattern).to_string(),
            is_regex: true,
            case: Case::Smart,
            ..TextQuery::default()
        };
        assert_eq!(q.case_insensitive_resolved(), *want, "pattern {pattern:?}");
    }
    // Literal queries: every character is a literal node after
    // escaping, so the plain character scan remains correct.
    for (pattern, want) in [("hello", true), ("Hello", false), (r"\p{Lu}", false)] {
        let q = TextQuery {
            pattern: pattern.to_string(),
            case: Case::Smart,
            ..TextQuery::default()
        };
        assert_eq!(q.case_insensitive_resolved(), want, "literal {pattern:?}");
    }
}

// ---------------------------------------------------------------- N3

#[test]
fn n3_any_branch_only_fix_var_rejected() {
    // W11 N3 reproducer: `$Z` is captured only by the first `any`
    // branch, so `fix` would expand it to "" on kind-branch
    // matches. Must-defined analysis rejects the rule at compile.
    let (reg, rust, _) = registry();
    let yaml =
        "any:\n  - pattern: \"let $Z = 1;\"\n  - kind: \"let_declaration\"\nfix: \"let $Z = 9;\"\n";
    let rule = RuleSpec::from_yaml(yaml).expect("yaml");
    let q = StructuralQuery {
        language: rust,
        rule: Some(rule),
        ..StructuralQuery::default()
    };
    let err = q
        .validate(&reg)
        .expect_err("fix var defined in only one any branch must be rejected");
    assert_eq!(err.code.as_str(), "E_PARSE", "{err}");
    assert!(err.message.contains("$Z"), "error must name the var: {err}");
}

#[test]
fn n3_any_branch_only_constraint_var_rejected() {
    let (reg, rust, _) = registry();
    let yaml = "any:\n  - pattern: \"let $Z = 1;\"\n  - kind: \"let_declaration\"\nconstraints:\n  Z: \"^z$\"\n";
    let rule = RuleSpec::from_yaml(yaml).expect("yaml");
    let q = StructuralQuery {
        language: rust,
        rule: Some(rule),
        ..StructuralQuery::default()
    };
    let err = q
        .validate(&reg)
        .expect_err("constraint var defined in only one any branch must be rejected");
    assert_eq!(err.code.as_str(), "E_PARSE", "{err}");
}

#[test]
fn n3_var_defined_in_every_any_branch_and_by_pattern_accepted() {
    // Positive control: `$Z` in every branch (and, in the second
    // rule, by the enclosing pattern) stays valid and expands.
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.rs", "fn f() { let z = 1; let y = 2; }\n");
    let (reg, rust, _) = registry();
    let got = search_rule(
        dir.path(),
        &reg,
        rust,
        "any:\n  - pattern: \"let $Z = 1;\"\n  - pattern: \"let $Z = $Y;\"\nfix: \"let $Z = 9;\"\n",
    )
    .expect("var defined in every branch must be accepted");
    assert!(!got.is_empty(), "expected matches: {got:?}");
    for m in &got {
        let fixed = m.fix_preview.as_deref().expect("fix preview");
        assert!(
            !fixed.contains("let  ="),
            "fix var must not expand empty: {fixed:?}"
        );
    }
    // Enclosing pattern defines $Z; the any branch need not.
    let _ = search_rule(
        dir.path(),
        &reg,
        rust,
        "pattern: \"let $Z = $Y;\"\nany:\n  - kind: \"let_declaration\"\n  - pattern: \"let $Z = 1;\"\nfix: \"let $Z = 9;\"\n",
    )
    .expect("pattern-defined var must be accepted");
}

// ---------------------------------------------------------------- N4

#[cfg(unix)]
#[test]
fn n4_index_follow_symlinks_misses_dirlink_descendants_documented() {
    // W11 N4 (documentation fix in `search_text`/`search_structural`):
    // with `follow_symlinks=true` the walker finds files under a
    // directory symlink, but an `scode-index` enumeration never
    // contains them (the index walks with `follow_links(false)`;
    // the enumeration fix belongs to scode-index). This pins the
    // documented divergence behaviourally.
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "real/file.txt", "needle\n");
    write(dir.path(), "real/sub/inner.txt", "needle\n");
    std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("dirlink"))
        .expect("symlink");
    let q = TextQuery {
        pattern: "needle".to_string(),
        case: Case::Sensitive,
        follow_symlinks: true,
        ..TextQuery::default()
    };
    let walker = run_text(dir.path(), &q);
    assert_eq!(walker.len(), 4, "walker follows dirlink: {walker:?}");
    let index = scode_index::IgnoreIndex::open(dir.path()).expect("open index");
    let _ = index.wait_ready(Duration::from_secs(10)).expect("ready");
    let mut sink = CollectSink::new();
    let report = search_text(
        Some(&index),
        dir.path(),
        &q,
        &mut sink,
        &CancelToken::new(),
        2,
    )
    .expect("search");
    assert_eq!(
        report.matches, 2,
        "documented limitation: index enumeration has no dirlink descendants: {:?}",
        sink.matches
    );
}
// ---------------------------------------------------------------- N2

#[test]
fn n2_field_sibling_scans_charged_to_fuel() {
    // W11 N2 reproducer (neighbor form, isolated from pattern-match
    // cost): 2,000 `let`s in one block; each candidate's `inside`
    // check scans the block's ~2,000 children for the `body` field
    // (none is in that field). Pre-fix those scans were uncharged
    // (4.3 s in debug, Ok at fuel=200,000); post-fix every sibling
    // visited is charged, so the same rule is fuel-rejected.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut src = String::from("fn f() {\n");
    for i in 0..2000 {
        src.push_str(&format!("let v{i} = {i};\n"));
    }
    src.push_str("}\n");
    write(dir.path(), "a.rs", &src);
    let (reg, rust, _) = registry();
    let rule = RuleSpec::from_yaml(
        "pattern: \"let $X = $Y;\"\ninside:\n  pattern: \"fn $F($$$A) { $$$B }\"\n  field: body\n",
    )
    .expect("yaml");
    let q = StructuralQuery {
        language: rust,
        rule: Some(rule),
        fuel_nodes: 200_000,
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
    .expect_err("field: sibling scans must be charged to fuel");
    assert_eq!(err.code.as_str(), "E_UNSUPPORTED", "{err}");
}

// ---------------------------------------------------------------- N5

struct FakeIndex {
    paths: Vec<PathBuf>,
    files: usize,
}

impl scode_index::FileIndex for FakeIndex {
    fn wait_ready(&self, _timeout: Duration) -> scode_proto::ScodeResult<scode_index::IndexStats> {
        Ok(self.stats())
    }
    fn search_paths(
        &self,
        _query: &str,
        _limit: usize,
    ) -> scode_proto::ScodeResult<Vec<scode_index::PathMatch>> {
        Ok(self
            .paths
            .iter()
            .cloned()
            .map(|path| scode_index::PathMatch {
                path,
                score: 1.0,
                frecency: 0,
                source: scode_index::MatchSource::Ignore,
            })
            .collect())
    }
    fn watch(&self) -> scode_proto::ScodeResult<scode_index::WatchHandle> {
        Err(scode_proto::ScodeError::new(
            scode_proto::ErrorCode::Unsupported,
            "fake index has no watch",
        ))
    }
    fn record_open(&self, _path: &Path) {}
    fn stats(&self) -> scode_index::IndexStats {
        scode_index::IndexStats {
            files: self.files,
            dirs: 0,
            bytes: 0,
            complete: true,
            capped: false,
            engine: scode_index::EngineId::Ignore,
            rss_bytes: None,
        }
    }
    fn reset_persistent(&self) -> scode_proto::ScodeResult<()> {
        Ok(())
    }
    fn close(self) -> scode_proto::ScodeResult<()> {
        Ok(())
    }
}

struct PanicSink;

impl scode_search::MatchSink for PanicSink {
    fn on_file(&mut self, _path: &Path) -> bool {
        true
    }
    fn on_match(&mut self, _m: &FileMatch) -> bool {
        panic!("w12 n5 sink panic");
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[FileMatch]) {}
}

#[test]
fn n5_prefilter_scan_aborts_when_sink_panics() {
    // W11 N5: the index-path candidate prefilter must stop
    // scanning once the pool stops (here: first sink panic), not
    // run to completion over all files before the panic
    // propagates. Asymmetric corpus by design: with workers=16
    // the first prefilter chunk (sorted paths 0..256, containing
    // the only needle file) is tiny, while every later chunk is
    // 256 large filler files whose scans are still running when
    // the panic fires; the stop flag aborts them at their next
    // file. Self-calibrating timing: panic run first (cold page
    // cache), then a full control run (warm). Pre-fix the panic
    // run scans everything before dispatch, so it takes about
    // as long as the control run.
    let dir = tempfile::tempdir().expect("tempdir");
    let needle = "needle_w12_n5";
    let tiny = vec![b'a'; 4 * 1024];
    let filler = vec![b'n'; 64 * 1024];
    let mut paths = Vec::new();
    for i in 0..4096 {
        let p = dir.path().join(format!("fil{i:05}.txt"));
        if i == 0 {
            let mut content = needle.as_bytes().to_vec();
            content.push(b'\n');
            content.extend_from_slice(&tiny);
            std::fs::write(&p, content).expect("write needle file");
        } else if i < 256 {
            std::fs::write(&p, &tiny).expect("write tiny file");
        } else {
            std::fs::write(&p, &filler).expect("write filler file");
        }
        paths.push(p);
    }
    let index = FakeIndex {
        files: paths.len(),
        paths,
    };
    let q = TextQuery {
        pattern: needle.to_string(),
        case: Case::Sensitive,
        ..TextQuery::default()
    };
    let started = std::time::Instant::now();
    let mut sink = PanicSink;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = search_text(
            Some(&index),
            dir.path(),
            &q,
            &mut sink,
            &CancelToken::new(),
            16,
        );
    }));
    let panic_elapsed = started.elapsed();
    assert!(result.is_err(), "sink panic must propagate");
    let mut control = CollectSink::new();
    let report = search_text(
        Some(&index),
        dir.path(),
        &q,
        &mut control,
        &CancelToken::new(),
        16,
    )
    .expect("control search");
    let control_elapsed = report.elapsed;
    assert_eq!(report.matches, 1, "needle file must be found by control");
    assert!(
        panic_elapsed * 2 < control_elapsed,
        "sink-panic cleanup must abort the prefilter scan: panic={panic_elapsed:?} control={control_elapsed:?}"
    );
}
