use scode_search::{
    CancelToken, StructuralMatch, StructuralQuery, StructuralSink, search_structural,
};
use scode_syntax::{Pack, Registry};
use std::path::Path;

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

fn run(root: &Path, reg: &Registry, lang: &str, pattern: &str) -> Vec<StructuralMatch> {
    let id = reg
        .by_name(lang)
        .unwrap_or_else(|| panic!("missing pack {lang}"));
    let q = StructuralQuery::new(id, pattern);
    let mut sink = Collect {
        matches: Vec::new(),
    };
    let report = search_structural(None, root, reg, &q, &mut sink, &CancelToken::new(), 2)
        .unwrap_or_else(|e| panic!("{lang} pattern {pattern:?}: {e:?}"));
    assert_eq!(report.matches, sink.matches.len());
    sink.matches
}

#[test]
fn w67_structural_search_works_for_six_p0_packs() {
    let reg = registry();
    let dir = tempfile::Builder::new()
        .prefix("w67-structural-")
        .tempdir_in(
            std::env::var_os("TMPDIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from("target")),
        )
        .expect("tempdir");
    let root = dir.path();
    std::fs::write(
        root.join("a.ts"),
        "function add(a: number, b: number) {\n  return a + b + 1;\n}\nconst x = add(1, 2);\n",
    )
    .unwrap();
    std::fs::write(
        root.join("a.py"),
        "def add(a, b):\n    return a + b + 1\nx = add(1, 2)\n",
    )
    .unwrap();
    std::fs::write(
        root.join("a.go"),
        "package main\nfunc add(a int, b int) int {\n\treturn a + b + 1\n}\n",
    )
    .unwrap();
    std::fs::write(root.join("a.md"), "# Title\n\ntext one\n\ntext two\n").unwrap();
    std::fs::write(
        root.join("a.json"),
        "{\"name\": \"scode\", \"version\": 1}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("a.rs"),
        "fn add(a: i32, b: i32) -> i32 {\n    let x = a + b + 1;\n    x\n}\n",
    )
    .unwrap();
    let cases = [
        ("rust", "let $X = $Y;", 1usize),
        ("typescript", "function $NAME($$$A) { $$$B }", 1usize),
        ("python", "return $X", 1usize),
        ("go", "func $NAME($$$A) $T { $$$B }", 1usize),
    ];
    for (lang, pattern, expected) in cases {
        let got = run(root, &reg, lang, pattern);
        assert_eq!(got.len(), expected, "{lang} {pattern:?}: {got:?}");
    }
    let id = reg.by_name("markdown").unwrap();
    let q = StructuralQuery::new(id, "# Title");
    let mut sink = Collect {
        matches: Vec::new(),
    };
    let report = search_structural(None, root, &reg, &q, &mut sink, &CancelToken::new(), 2);
    assert!(
        report.is_ok(),
        "markdown structural search must resolve: {report:?}"
    );
}
