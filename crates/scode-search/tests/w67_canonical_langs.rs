use scode_search::{
    CancelToken, RuleSpec, StructuralMatch, StructuralQuery, StructuralSink, search_structural,
};
use scode_syntax::{Pack, Registry};
use std::path::{Path, PathBuf};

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

fn registry() -> Registry {
    let mut reg = Registry::new();
    for spec in scode_languages::builtin_packs().expect("packs") {
        let (pack, _) = Pack::compile(spec).expect("compile");
        reg.register(pack).expect("register");
    }
    reg
}

fn run(root: &Path, reg: &Registry, q: &StructuralQuery) -> Vec<StructuralMatch> {
    let mut sink = Collect {
        matches: Vec::new(),
    };
    let report = search_structural(None, root, reg, q, &mut sink, &CancelToken::new(), 2)
        .unwrap_or_else(|e| panic!("query {q:?} failed: {e:?}"));
    assert_eq!(report.matches, sink.matches.len());
    sink.matches
}

fn tmp_base() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join("cache/tmp"))
                .filter(|p| !p.as_os_str().is_empty())
        })
        .unwrap_or_else(|| PathBuf::from("target/w67-canonical-tests"));
    std::fs::create_dir_all(&base).expect("tmp base");
    base
}

#[test]
fn w67_canonical_20_patterns_five_packs() {
    let reg = registry();
    let dir = tempfile::Builder::new()
        .prefix("w67-canonical20-")
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path();

    let ts_dir = root.join("ts");
    std::fs::create_dir_all(&ts_dir).unwrap();
    let ts_source: String = (0..20).map(|i| format!("let v{i:02} = {i};\n")).collect();
    std::fs::write(ts_dir.join("a.ts"), ts_source).unwrap();
    let ts = reg.by_name("typescript").unwrap();
    for i in 0..20 {
        let pattern = format!("let v{i:02} = $V;");
        let got = run(&ts_dir, &reg, &StructuralQuery::new(ts, pattern.clone()));
        assert_eq!(got.len(), 1, "typescript {pattern:?}: {got:?}");
        assert_eq!(got[0].matched_text.as_ref(), format!("let v{i:02} = {i};"));
    }

    let py_dir = root.join("py");
    std::fs::create_dir_all(&py_dir).unwrap();
    let py_source: String = (0..20).map(|i| format!("v{i:02} = {i}\n")).collect();
    std::fs::write(py_dir.join("a.py"), py_source).unwrap();
    let py = reg.by_name("python").unwrap();
    for i in 0..20 {
        let pattern = format!("v{i:02} = $V");
        let got = run(&py_dir, &reg, &StructuralQuery::new(py, pattern.clone()));
        assert_eq!(got.len(), 1, "python {pattern:?}: {got:?}");
        assert_eq!(got[0].matched_text.as_ref(), format!("v{i:02} = {i}"));
    }

    let go_dir = root.join("go");
    std::fs::create_dir_all(&go_dir).unwrap();
    let mut go_source = String::from("package main\n");
    for i in 0..20 {
        go_source.push_str(&format!("var v{i:02} = {i}\n"));
    }
    std::fs::write(go_dir.join("a.go"), go_source).unwrap();
    let go = reg.by_name("go").unwrap();
    for i in 0..20 {
        let pattern = format!("var v{i:02} = $V");
        let got = run(&go_dir, &reg, &StructuralQuery::new(go, pattern.clone()));
        assert_eq!(got.len(), 1, "go {pattern:?}: {got:?}");
        assert_eq!(got[0].matched_text.as_ref(), format!("var v{i:02} = {i}"));
    }

    let json_dir = root.join("json");
    std::fs::create_dir_all(&json_dir).unwrap();
    let json_source: String = format!(
        "{{{}}}\n",
        (0..20)
            .map(|i| format!("\"k{i:02}\": {i}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    std::fs::write(json_dir.join("a.json"), json_source).unwrap();
    let json = reg.by_name("json").unwrap();
    for i in 0..20 {
        let rule = RuleSpec::from_yaml(&format!("kind: \"pair\"\nmatches: \"k{i:02}\"\n"))
            .expect("json rule");
        let q = StructuralQuery {
            language: json,
            rule: Some(rule),
            ..StructuralQuery::default()
        };
        let got = run(&json_dir, &reg, &q);
        assert_eq!(got.len(), 1, "json k{i:02}: {got:?}");
        assert!(got[0].matched_text.contains(&format!("k{i:02}")));
    }

    let md_dir = root.join("md");
    std::fs::create_dir_all(&md_dir).unwrap();
    let mut md_source = String::new();
    for i in 0..20 {
        md_source.push_str(&format!("# w{i:02}\n\nbody\n\n"));
    }
    std::fs::write(md_dir.join("a.md"), md_source).unwrap();
    let md = reg.by_name("markdown").unwrap();
    for i in 0..20 {
        let rule = RuleSpec::from_yaml(&format!("kind: \"atx_heading\"\nmatches: \"w{i:02}\"\n"))
            .expect("md rule");
        let q = StructuralQuery {
            language: md,
            rule: Some(rule),
            ..StructuralQuery::default()
        };
        let got = run(&md_dir, &reg, &q);
        assert_eq!(got.len(), 1, "markdown w{i:02}: {got:?}");
        assert!(got[0].matched_text.contains(&format!("w{i:02}")));
    }
}
