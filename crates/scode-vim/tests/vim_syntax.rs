//! Tree-sitter text objects and motions over `scode_syntax::Document`'s incremental tree,
//! ported from nsvim `crates/editor-core/src/syntax/tests.rs` (MIT) for the grammars
//! `scode-syntax` ships (Rust, Python, TypeScript/TSX, Go, JSON).

mod common;

use common::*;
use scode_proto::ByteRange;
use scode_syntax::{Document, Registry};
use scode_vim::{Pos, SyntaxObj, VimAction, VimDoc, VimKeymap, VimMode};

fn syntax(id: &str, text: &str) -> (Registry, Document) {
    let packs = scode_languages::builtin_packs().unwrap();
    let pack = packs.iter().find(|p| p.id == id).unwrap();
    let spec = scode_syntax::PackSpec {
        id: format!("{id}-test"),
        extensions: Vec::new(),
        filenames: Vec::new(),
        line_comment: pack.line_comment.clone(),
        block_comment: pack.block_comment.clone(),
        grammar: pack.grammar.clone(),
        highlights_query: pack.highlights_query.clone(),
        folds_query: pack.folds_query.clone(),
        brackets_query: pack.brackets_query.clone(),
        lsp_recipe: None,
    };
    let (pack, warnings) = scode_syntax::Pack::compile(spec).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let mut registry = Registry::new();
    registry.register(pack).unwrap();
    let lang = registry.by_name(&format!("{id}-test")).unwrap();
    let doc = Document::open(&registry, lang, text).unwrap();
    (registry, doc)
}

fn pos_at(src: &str, needle: &str) -> Pos {
    let byte = src
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not in the snippet"));
    let before = &src[..byte];
    let line = before.matches('\n').count();
    let col = before.rsplit('\n').next().unwrap_or("").chars().count();
    Pos::new(line, col)
}

fn show(h: &Harness, r: (usize, usize, bool)) -> String {
    let (a, b, lines) = r;
    if lines {
        format!("L{}-{}", line_of(h, a), line_of(h, b))
    } else {
        h.doc.slice_bytes(a, b)
    }
}

fn line_of(h: &Harness, byte: usize) -> usize {
    h.doc.text[..byte].matches('\n').count()
}

fn obj(
    src: &str,
    lang: &str,
    file: &str,
    needle: &str,
    o: SyntaxObj,
    inner: bool,
    count: usize,
) -> Option<String> {
    let (_reg, syn) = syntax(lang, src);
    let h = ed(src);
    scode_vim::object_range(
        &syn,
        &h.doc,
        Some(file),
        pos_at(src, needle),
        o,
        inner,
        count,
    )
    .map(|r| show(&h, r))
}

#[allow(clippy::too_many_arguments)]
fn jmp(
    src: &str,
    lang: &str,
    file: &str,
    from: Pos,
    o: SyntaxObj,
    forward: bool,
    end: bool,
    count: usize,
) -> Option<Pos> {
    let (_reg, syn) = syntax(lang, src);
    let h = ed(src);
    scode_vim::object_jump(&syn, &h.doc, Some(file), from, o, forward, end, count)
}

const RUST: &str = "use std::fmt;

/// Greets someone. Ünïcode in the doc.
#[inline]
pub fn greet(name: &str, times: u32) -> String {
    let shout = |s: &str| s.to_uppercase();
    pad(shout(name), times as usize, \"héllo\")
}

struct Point {
    x: f64,
    y: f64,
}

impl Point {
    fn len(&self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
}
";

#[test]
fn rust_functions_take_doc_comments_and_attributes() {
    let f = "src/lib.rs";
    assert_eq!(
        obj(RUST, "rust", f, "pad(", SyntaxObj::Function, false, 1).as_deref(),
        Some("L2-7")
    );
    assert_eq!(
        obj(RUST, "rust", f, "Greets", SyntaxObj::Function, false, 1).as_deref(),
        Some("L2-7"),
        "the doc comment belongs to the function"
    );
    assert_eq!(
        obj(RUST, "rust", f, "pad(", SyntaxObj::Function, true, 1).as_deref(),
        Some("L5-6")
    );
    assert_eq!(
        obj(
            RUST,
            "rust",
            f,
            "to_uppercase",
            SyntaxObj::Function,
            false,
            1
        )
        .as_deref(),
        Some("|s: &str| s.to_uppercase()")
    );
    assert_eq!(
        obj(
            RUST,
            "rust",
            f,
            "to_uppercase",
            SyntaxObj::Function,
            true,
            1
        )
        .as_deref(),
        Some("s.to_uppercase()")
    );
    assert_eq!(
        obj(
            RUST,
            "rust",
            f,
            "to_uppercase",
            SyntaxObj::Function,
            false,
            2
        )
        .as_deref(),
        Some("L2-7"),
        "a count reaches the enclosing function"
    );
    assert_eq!(
        obj(
            RUST,
            "rust",
            f,
            "to_uppercase",
            SyntaxObj::Function,
            false,
            3
        ),
        None
    );
    assert_eq!(
        obj(RUST, "rust", f, "sqrt", SyntaxObj::Function, true, 1).as_deref(),
        Some("L16-16")
    );
}

#[test]
fn rust_classes_are_structs_and_impls() {
    let f = "src/lib.rs";
    assert_eq!(
        obj(RUST, "rust", f, "y: f64", SyntaxObj::Class, false, 1).as_deref(),
        Some("L9-12")
    );
    assert_eq!(
        obj(RUST, "rust", f, "y: f64", SyntaxObj::Class, true, 1).as_deref(),
        Some("L10-11")
    );
    assert_eq!(
        obj(RUST, "rust", f, "sqrt", SyntaxObj::Class, false, 1).as_deref(),
        Some("L14-18")
    );
    assert_eq!(
        obj(RUST, "rust", f, "sqrt", SyntaxObj::Class, true, 1).as_deref(),
        Some("L15-17")
    );
    assert_eq!(
        obj(RUST, "rust", f, "pad(", SyntaxObj::Class, false, 1),
        None
    );
}

#[test]
fn rust_parameters_take_their_comma() {
    let f = "src/lib.rs";
    assert_eq!(
        obj(RUST, "rust", f, "name: &str", SyntaxObj::Parameter, true, 1).as_deref(),
        Some("name: &str")
    );
    assert_eq!(
        obj(
            RUST,
            "rust",
            f,
            "name: &str",
            SyntaxObj::Parameter,
            false,
            1
        )
        .as_deref(),
        Some("name: &str, ")
    );
    assert_eq!(
        obj(
            RUST,
            "rust",
            f,
            "times: u32",
            SyntaxObj::Parameter,
            false,
            1
        )
        .as_deref(),
        Some(", times: u32"),
        "the last one takes the comma before it"
    );
    assert_eq!(
        obj(RUST, "rust", f, "name), ", SyntaxObj::Parameter, true, 1).as_deref(),
        Some("name")
    );
    assert_eq!(
        obj(RUST, "rust", f, "name), ", SyntaxObj::Parameter, true, 2).as_deref(),
        Some("shout(name)"),
        "a count reaches the enclosing argument"
    );
    assert_eq!(
        obj(RUST, "rust", f, "name), ", SyntaxObj::Parameter, false, 2).as_deref(),
        Some("shout(name), ")
    );
    assert_eq!(
        obj(RUST, "rust", f, "\"héllo\"", SyntaxObj::Parameter, false, 1).as_deref(),
        Some(", \"héllo\"")
    );
    assert_eq!(
        obj(RUST, "rust", f, ", times", SyntaxObj::Parameter, true, 1).as_deref(),
        Some("times: u32"),
        "on a comma: the next one"
    );
}

#[test]
fn rust_comments_without_markers() {
    let f = "src/lib.rs";
    assert_eq!(
        obj(RUST, "rust", f, "Greets", SyntaxObj::Comment, false, 1).as_deref(),
        Some("L2-2")
    );
    assert_eq!(
        obj(RUST, "rust", f, "Greets", SyntaxObj::Comment, true, 1).as_deref(),
        Some("Greets someone. Ünïcode in the doc.")
    );
    assert_eq!(
        obj(RUST, "rust", f, "fmt", SyntaxObj::Comment, false, 1),
        None
    );
}

#[test]
fn rust_jumps_count_and_stop_at_the_last() {
    let f = "src/lib.rs";
    let top = Pos::new(0, 0);
    assert_eq!(
        jmp(RUST, "rust", f, top, SyntaxObj::Function, true, false, 1),
        Some(Pos::new(4, 0))
    );
    assert_eq!(
        jmp(RUST, "rust", f, top, SyntaxObj::Function, true, false, 2),
        Some(Pos::new(5, 16))
    );
    assert_eq!(
        jmp(RUST, "rust", f, top, SyntaxObj::Function, true, false, 3),
        Some(Pos::new(15, 4))
    );
    assert_eq!(
        jmp(RUST, "rust", f, top, SyntaxObj::Function, true, false, 9),
        Some(Pos::new(15, 4)),
        "past the last, the last"
    );
    assert_eq!(
        jmp(
            RUST,
            "rust",
            f,
            Pos::new(19, 0),
            SyntaxObj::Function,
            false,
            false,
            1
        ),
        Some(Pos::new(15, 4))
    );
    assert_eq!(
        jmp(RUST, "rust", f, top, SyntaxObj::Function, true, true, 1).map(|p| p.line),
        Some(5),
        "the closure ends first"
    );
    assert_eq!(
        jmp(RUST, "rust", f, top, SyntaxObj::Function, true, true, 2),
        Some(Pos::new(7, 0))
    );
    assert_eq!(
        jmp(RUST, "rust", f, top, SyntaxObj::Class, true, false, 1),
        Some(Pos::new(9, 0))
    );
    assert_eq!(
        jmp(
            RUST,
            "rust",
            f,
            Pos::new(9, 0),
            SyntaxObj::Class,
            true,
            false,
            1
        ),
        Some(Pos::new(14, 0))
    );
    assert_eq!(
        jmp(RUST, "rust", f, top, SyntaxObj::Comment, true, false, 1),
        Some(Pos::new(2, 0))
    );
}

const PY: &str = "import os


@cache
def load(path, mode=\"r\"):
    \"\"\"Read a fïle.\"\"\"
    with open(path, mode) as f:
        return f.read()


class Store:
    class Meta:
        name = \"store\"

    def get(self, key):
        # Lookup.
        # Fast.
        return self.data[key]
";

#[test]
fn python_decorators_and_nested_classes() {
    let f = "app.py";
    assert_eq!(
        obj(PY, "python", f, "f.read", SyntaxObj::Function, false, 1).as_deref(),
        Some("L3-7")
    );
    assert_eq!(
        obj(PY, "python", f, "@cache", SyntaxObj::Function, false, 1).as_deref(),
        Some("L3-7")
    );
    assert_eq!(
        obj(PY, "python", f, "f.read", SyntaxObj::Function, true, 1).as_deref(),
        Some("L5-7")
    );
    assert_eq!(
        obj(PY, "python", f, "name = ", SyntaxObj::Class, false, 1).as_deref(),
        Some("L11-12")
    );
    assert_eq!(
        obj(PY, "python", f, "name = ", SyntaxObj::Class, false, 2).as_deref(),
        Some("L10-17")
    );
    assert_eq!(
        obj(PY, "python", f, "name = ", SyntaxObj::Class, true, 2).as_deref(),
        Some("L11-17")
    );
    assert_eq!(
        obj(PY, "python", f, "self.data", SyntaxObj::Function, false, 1).as_deref(),
        Some("L14-17")
    );
    assert_eq!(
        obj(PY, "python", f, "mode=", SyntaxObj::Parameter, true, 1).as_deref(),
        Some("mode=\"r\"")
    );
    assert_eq!(
        obj(PY, "python", f, "mode=", SyntaxObj::Parameter, false, 1).as_deref(),
        Some(", mode=\"r\"")
    );
    assert_eq!(
        obj(PY, "python", f, "Fast", SyntaxObj::Comment, false, 1).as_deref(),
        Some("L15-16"),
        "a run of line comments"
    );
    assert_eq!(
        obj(PY, "python", f, "Fast", SyntaxObj::Comment, true, 1).as_deref(),
        Some("Fast.")
    );
}

const TS: &str = "interface Shape {
  area(): number;
  name: string;
}

type Pt = { x: number; y: number };

enum Cölor { Red, Green }

function make(s: Shape, label?: string): void {}
";

#[test]
fn typescript_interfaces_aliases_and_enums() {
    let f = "shape.ts";
    assert_eq!(
        obj(
            TS,
            "typescript",
            f,
            "name: string",
            SyntaxObj::Class,
            false,
            1
        )
        .as_deref(),
        Some("L0-3")
    );
    assert_eq!(
        obj(
            TS,
            "typescript",
            f,
            "name: string",
            SyntaxObj::Class,
            true,
            1
        )
        .as_deref(),
        Some("L1-2")
    );
    assert_eq!(
        obj(TS, "typescript", f, "x: number", SyntaxObj::Class, false, 1).as_deref(),
        Some("L5-5")
    );
    assert_eq!(
        obj(TS, "typescript", f, "x: number", SyntaxObj::Class, true, 1).as_deref(),
        Some("x: number; y: number")
    );
    assert_eq!(
        obj(TS, "typescript", f, "Green", SyntaxObj::Class, true, 1).as_deref(),
        Some("Red, Green")
    );
    assert_eq!(
        obj(TS, "typescript", f, "label", SyntaxObj::Parameter, false, 1).as_deref(),
        Some(", label?: string")
    );
    assert_eq!(
        obj(TS, "typescript", f, "void", SyntaxObj::Function, true, 1).as_deref(),
        Some("")
    );
}

#[test]
fn tsx_components_parse_with_jsx() {
    let src = "export function App({ name }: Props) {\n  return <div>{name}</div>;\n}\n";
    assert_eq!(
        obj(
            src,
            "typescript",
            "App.tsx",
            "div",
            SyntaxObj::Function,
            false,
            1
        )
        .as_deref(),
        Some("L0-2")
    );
    assert_eq!(
        obj(
            src,
            "typescript",
            "App.tsx",
            "div",
            SyntaxObj::Function,
            true,
            1
        )
        .as_deref(),
        Some("L1-1")
    );
}

const GO: &str = "package main

// Point is a place.
type Point struct {
\tX, Y int
}

// Len returns the length.
func (p Point) Len() float64 {
\treturn math.Sqrt(float64(p.X*p.X + p.Y*p.Y))
}

func main() {
\tf := func(a int) int { return a }
\tfmt.Println(f(1), \"é\")
}
";

#[test]
fn go_types_methods_and_literals() {
    let f = "main.go";
    assert_eq!(
        obj(GO, "go", f, "X, Y", SyntaxObj::Class, false, 1).as_deref(),
        Some("L2-5")
    );
    assert_eq!(
        obj(GO, "go", f, "X, Y", SyntaxObj::Class, true, 1).as_deref(),
        Some("L4-4")
    );
    assert_eq!(
        obj(GO, "go", f, "math.Sqrt", SyntaxObj::Function, false, 1).as_deref(),
        Some("L7-10")
    );
    assert_eq!(
        obj(GO, "go", f, "math.Sqrt", SyntaxObj::Function, true, 1).as_deref(),
        Some("L9-9")
    );
    assert_eq!(
        obj(GO, "go", f, "return a", SyntaxObj::Function, false, 1).as_deref(),
        Some("func(a int) int { return a }")
    );
    assert_eq!(
        obj(GO, "go", f, "return a", SyntaxObj::Function, true, 1).as_deref(),
        Some("return a")
    );
    assert_eq!(
        obj(GO, "go", f, "\"é\"", SyntaxObj::Parameter, false, 1).as_deref(),
        Some(", \"é\"")
    );
    assert_eq!(
        obj(GO, "go", f, "f(1)", SyntaxObj::Parameter, false, 1).as_deref(),
        Some("f(1), ")
    );
}

#[test]
fn json_has_comments_and_nothing_else() {
    let src = "{\n  // The näme.\n  \"name\": \"x\"\n}\n";
    assert_eq!(
        obj(
            src,
            "json",
            "tsconfig.json",
            "näme",
            SyntaxObj::Comment,
            true,
            1
        )
        .as_deref(),
        Some("The näme.")
    );
    assert_eq!(
        obj(
            src,
            "json",
            "tsconfig.json",
            "name\"",
            SyntaxObj::Function,
            false,
            1
        ),
        None
    );
}

#[test]
fn odd_input_gives_none_without_panics() {
    for (src, file, lang) in [
        ("", "a.rs", "rust"),
        ("fn broken( {", "a.rs", "rust"),
        ("def (", "a.py", "python"),
        ("}}}{{{", "a.go", "go"),
        ("\n\n\n", "a.json", "json"),
    ] {
        let (_r, syn) = syntax(lang, src);
        let h = ed(src);
        for o in [
            SyntaxObj::Function,
            SyntaxObj::Class,
            SyntaxObj::Parameter,
            SyntaxObj::Comment,
        ] {
            for inner in [false, true] {
                let _ =
                    scode_vim::object_range(&syn, &h.doc, Some(file), Pos::new(0, 0), o, inner, 1);
                let _ = scode_vim::object_range(
                    &syn,
                    &h.doc,
                    Some(file),
                    Pos::new(99, 99),
                    o,
                    inner,
                    3,
                );
            }
            let _ = scode_vim::object_jump(
                &syn,
                &h.doc,
                Some(file),
                Pos::new(99, 99),
                o,
                false,
                true,
                2,
            );
        }
    }
    let (_r, syn) = syntax("rust", "fn a() {}\n");
    let h = ed("fn a() {}\n");
    assert_eq!(
        scode_vim::object_range(
            &syn,
            &h.doc,
            Some("notes.txt"),
            Pos::new(0, 0),
            SyntaxObj::Function,
            false,
            1
        )
        .map(|r| show(&h, r)),
        Some("L0-0".to_string()),
        "the tree's own language wins when the name is unknown"
    );
}

#[test]
fn an_edit_reparses_and_the_objects_follow_the_tree() {
    let (_r, mut syn) = syntax("rust", "fn a() {}\n");
    let mut h = ed("fn a() {}\n");
    assert_eq!(
        scode_vim::object_range(
            &syn,
            &h.doc,
            Some("cache.rs"),
            Pos::new(0, 0),
            SyntaxObj::Function,
            false,
            1
        )
        .map(|r| show(&h, r)),
        Some("L0-0".into())
    );
    h.doc.text.push_str("\nfn b() {\n    1\n}\n");
    let old_len = 9;
    syn.edited(&[scode_syntax::input_edit(
        syn.source(),
        ByteRange {
            start: old_len,
            end: old_len,
        },
        "\nfn b() {\n    1\n}\n",
    )
    .unwrap()]);
    syn.reparse(&h.doc.text).unwrap();
    assert_eq!(
        syn.parse_count(),
        2,
        "the host reparses; the keymap never does"
    );
    assert_eq!(
        scode_vim::object_range(
            &syn,
            &h.doc,
            Some("cache.rs"),
            Pos::new(3, 4),
            SyntaxObj::Function,
            false,
            1
        )
        .map(|r| show(&h, r)),
        Some("L2-4".into())
    );
}

fn syms(src: &str, lang: &str, file: &str) -> Vec<(String, String, usize, usize)> {
    let (_r, syn) = syntax(lang, src);
    let h = ed(src);
    let mut vm = VimKeymap::new();
    vm.set_path(Some(file.into()));
    vm.symbols(Some(&syn), &h.doc)
        .into_iter()
        .map(|s| (s.name, s.kind, s.pos.line, s.depth))
        .collect()
}

#[test]
fn symbols_list_functions_classes_and_methods_in_order() {
    let rust = "struct Pt { x: i32 }\nimpl Pt {\n    fn len(&self) -> i32 { let f = |a: i32| a; f(self.x) }\n}\nfn main() {}\n";
    assert_eq!(
        syms(rust, "rust", "a.rs"),
        vec![
            ("Pt".into(), "Struct".into(), 0, 0),
            ("impl Pt".into(), "Impl".into(), 1, 0),
            ("len".into(), "Method".into(), 2, 1),
            ("f".into(), "Function".into(), 2, 2),
            ("main".into(), "Function".into(), 4, 0),
        ]
    );
    let py = "class Café:\n    def größe(self):\n        pass\n\ndef top():\n    pass\n";
    assert_eq!(
        syms(py, "python", "a.py"),
        vec![
            ("Café".into(), "Class".into(), 0, 0),
            ("größe".into(), "Method".into(), 1, 1),
            ("top".into(), "Function".into(), 4, 0)
        ]
    );
    let ts = "export const add = (a: number) => a + 1;\ninterface Shape { area(): number }\n";
    assert_eq!(
        syms(ts, "typescript", "a.ts"),
        vec![
            ("add".into(), "Function".into(), 0, 0),
            ("Shape".into(), "Interface".into(), 1, 0),
            ("area".into(), "Method".into(), 1, 1)
        ]
    );
    assert!(syms("plain words\n", "rust", "a.txt").is_empty());
    let h = ed("x");
    assert!(
        VimKeymap::new().symbols(None, &h.doc).is_empty(),
        "no tree, no symbols"
    );
}

#[test]
fn tree_sitter_motions_for_ends_classes_and_parameters() {
    let src = "struct A {\n    x: u32,\n}\n\nfn f(a: u32, b: u32) {\n    g(a, b);\n}\n";
    let (_r, syn) = syntax("rust", src);
    let mut h = ed(src);
    h.vm.set_path(Some("/tmp/editor-doc-test.rs".into()));
    let steps = [
        ("]f", (4, 0)),
        ("]F", (6, 0)),
        ("[c", (0, 0)),
        ("]C", (2, 0)),
        ("gg]a", (4, 5)),
        ("]a", (4, 13)),
        ("]A", (4, 18)),
        ("[a", (4, 13)),
        ("[A", (4, 10)),
        ("G[f", (4, 0)),
        ("gg]F", (6, 0)),
    ];
    for (sequence, want) in steps {
        for k in keys(sequence) {
            h.vm.handle_key_with(&mut h.doc, Some(&syn), k);
        }
        assert_eq!(cur(&h), want, "after {sequence}: {:?}", msg(&h));
    }
    let a: Vec<VimAction> = keys("]c")
        .into_iter()
        .flat_map(|k| h.vm.handle_key_with(&mut h.doc, Some(&syn), k))
        .collect();
    assert!(
        matches!(a.as_slice(), [VimAction::Message(m)] if m == "E: no next class"),
        "{a:?}"
    );
    let mut h = ed(src);
    h.vm.set_path(Some("/tmp/editor-doc-test.rs".into()));
    at(&mut h, 1, 4);
    feed_keys(&mut h, &syn, "vacd");
    assert_eq!(
        text(&h),
        "\nfn f(a: u32, b: u32) {\n    g(a, b);\n}\n",
        "vac selects the struct with its braces"
    );
    assert_eq!(mode(&h), VimMode::Normal);
}

fn feed_keys(h: &mut Harness, syn: &Document, s: &str) {
    for k in keys(s) {
        for a in h.vm.handle_key_with(&mut h.doc, Some(syn), k) {
            if let VimAction::Undo = a {
                h.doc.undo();
            }
        }
    }
}
