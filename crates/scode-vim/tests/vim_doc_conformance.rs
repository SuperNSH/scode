//! Conformance: the same scripted key sequences run against `scode_doc::ShadowDoc` and the
//! in-memory `TestDoc` double must leave the same text, cursor, mode and actions. The
//! `EditorDocument` bridge will run this same suite later.
//!
//! Scripts are the sequences of the ported nsvim tests (MIT).

mod common;

use common::*;
use scode_doc::ShadowDoc;
use scode_proto::DocId;
use scode_vim::{VimAction, VimDoc, VimKeymap};

struct Script {
    text: &'static str,
    at: Option<(usize, usize)>,
    keys: &'static str,
}

const SCRIPTS: &[Script] = &[
    Script {
        text: "foo.bar baz\n  qux",
        at: None,
        keys: "wweb0eWgeb",
    },
    Script {
        text: "foo bar baz",
        at: None,
        keys: "cwdwcec2w",
    },
    Script {
        text: "one two\nthree",
        at: Some((0, 4)),
        keys: "dw",
    },
    Script {
        text: "a b c d e f",
        at: None,
        keys: "3dwd3w2d2w",
    },
    Script {
        text: "one\ntwo\nthree\n",
        at: None,
        keys: "ddpggyyP",
    },
    Script {
        text: "a\nb",
        at: None,
        keys: "yyjpjddP",
    },
    Script {
        text: "let foo = bar;",
        at: Some((0, 5)),
        keys: "ciwbaz<esc>yiw\"ayw",
    },
    Script {
        text: "f(a, (b), c)",
        at: Some((0, 3)),
        keys: "ci(x<esc>",
    },
    Script {
        text: "say \"hi there\" now",
        at: Some((0, 7)),
        keys: "da\"ci\"yo<esc>",
    },
    Script {
        text: "fn f() {\n    a;\n    b;\n}\n",
        at: Some((1, 4)),
        keys: "di{",
    },
    Script {
        text: "foo bar baz",
        at: None,
        keys: "ciwxx<esc>w.w.",
    },
    Script {
        text: "a b c d e",
        at: None,
        keys: "dw..",
    },
    Script {
        text: "    if x {",
        at: None,
        keys: "A<cr>y<esc>",
    },
    Script {
        text: "  a",
        at: None,
        keys: "ob<esc>o<esc>2o",
    },
    Script {
        text: "ab\ncd",
        at: None,
        keys: "ji<bs><esc>",
    },
    Script {
        text: "a",
        at: None,
        keys: "A<cr>b<esc>",
    },
    Script {
        text: "",
        at: None,
        keys: "i<cr><cr>x<esc>",
    },
    Script {
        text: "1\n2\n3\n4\n",
        at: None,
        keys: "qaA!<esc>jq2@a",
    },
    Script {
        text: "a\n    b\nc",
        at: None,
        keys: "JgJ",
    },
    Script {
        text: "if (a[1]) {\n}",
        at: None,
        keys: "%$%",
    },
    Script {
        text: "x (y) z",
        at: None,
        keys: "d%f(d%",
    },
    Script {
        text: "a,b,c,d",
        at: None,
        keys: "f,;,0t,;",
    },
    Script {
        text: "a\nb\n\nc\nd\n\ne",
        at: None,
        keys: "}}{",
    },
    Script {
        text: "hello world",
        at: Some((0, 5)),
        keys: "D",
    },
    Script {
        text: "hello",
        at: None,
        keys: "3~0rx2rz",
    },
    Script {
        text: "hello world",
        at: None,
        keys: "gUiwguu",
    },
    Script {
        text: "a\n  b\nc",
        at: None,
        keys: "gcjgcc",
    },
    Script {
        text: "a\nb\nc",
        at: None,
        keys: "2>><lt>j",
    },
    Script {
        text: "x = 41;",
        at: None,
        keys: "<c-a>50<c-x>",
    },
    Script {
        text: "foo bar\nbaz foo\nfoo",
        at: None,
        keys: "/foo<cr>nnN",
    },
    Script {
        text: "ab abc ab",
        at: None,
        keys: "*g#0g*$#",
    },
    Script {
        text: "a\nb\nc\nd",
        at: None,
        keys: "jmaG'a''d'a",
    },
    Script {
        text: "abc def",
        at: None,
        keys: "i<c-o>wX<esc>",
    },
    Script {
        text: "héllo wörld",
        at: None,
        keys: "wx0ea!<esc>",
    },
    Script {
        text: "",
        at: None,
        keys: "xdddwcwfoo<esc>pP>>J~",
    },
    Script {
        text: "abc\ndef",
        at: None,
        keys: "jAx<esc>gggiy<esc>",
    },
    Script {
        text: "xyz",
        at: None,
        keys: "Rabc<bs><bs><esc>",
    },
    Script {
        text: "abcd",
        at: None,
        keys: "lR<cr><esc>",
    },
    Script {
        text: "abcdefgh",
        at: None,
        keys: "3Rxy<esc>",
    },
    Script {
        text: "Hello there. How are you? Fine.",
        at: None,
        keys: "))(dis",
    },
    Script {
        text: "<div><p>hi <b>x</b></p></div>",
        at: Some((0, 8)),
        keys: "dit",
    },
    Script {
        text: "<ul>\n  <li>a</li>\n  <br/>\n</ul>",
        at: Some((1, 6)),
        keys: "2dit",
    },
    Script {
        text: "one two three four",
        at: None,
        keys: "d/thr<cr>",
    },
    Script {
        text: "one two three",
        at: Some((0, 8)),
        keys: "c?one<cr>X<esc>",
    },
    Script {
        text: "foo bar foo bar foo",
        at: None,
        keys: "/foo<cr>cgnX<esc>..",
    },
    Script {
        text: "a foo b",
        at: None,
        keys: "/foo<cr>0gn<esc>0dgn",
    },
    Script {
        text: "hello world\nnext",
        at: None,
        keys: "xxU",
    },
    Script {
        text: "a\nb\nc\nd\ne",
        at: None,
        keys: "Vjd.w.",
    },
    Script {
        text: "abcdef abcdef",
        at: None,
        keys: "vlldw.",
    },
    Script {
        text: "ab\ncd\nef",
        at: None,
        keys: "<c-v>jrxj.",
    },
    Script {
        text: "a a\na",
        at: None,
        keys: ":%s/a/b/gc<cr>yny",
    },
    Script {
        text: "a a\na",
        at: None,
        keys: ":%s/a/b/gc<cr>yq",
    },
    Script {
        text: "a\nb\nc",
        at: None,
        keys: "jjmaggOnew<esc>gg'a:marks<cr>:delmarks a<cr>'a",
    },
    Script {
        text: "  foo bar  \nbaz qux\n\nend",
        at: None,
        keys: "g_g0g$4|+-2_<cr>gkwgE<bs><c-n><c-p><c-h><c-j><c-m>gj<home><end>",
    },
    Script {
        text: "ab cd",
        at: None,
        keys: "lr<cr>",
    },
    Script {
        text: "x abc",
        at: None,
        keys: "\"byiww@b",
    },
    Script {
        text: "abc",
        at: None,
        keys: "<del>.",
    },
    Script {
        text: "alpha\nbeta\n",
        at: None,
        keys: "ihello <bs><esc>:2<cr>/beta<cr>o<c-r>.<esc>",
    },
    Script {
        text: "ab",
        at: None,
        keys: "\"aylA<c-r>a<esc>A<c-t><esc>A<c-d><esc>A<c-h><esc>A<c-j>x<esc>A<c-m>y<esc>ggi<end>Z<home>Y<del><esc>0i<tab><esc>ji<right><left><down><up><c-c>i<c-[>",
    },
    Script {
        text: "one two\nthree\nfour\n",
        at: None,
        keys: "<c-o><tab>",
    },
    Script {
        text: "hello world",
        at: Some((0, 6)),
        keys: "Y",
    },
    Script {
        text: "abc",
        at: None,
        keys: "ylp",
    },
    Script {
        text: "a\nb\nc\nd",
        at: None,
        keys: "jjdd",
    },
    Script {
        text: "keep this",
        at: None,
        keys: "yiww\"_dw",
    },
    Script {
        text: "ab\ncd",
        at: None,
        keys: "<c-w>l<c-w>s<c-w>h",
    },
    Script {
        text: "x",
        at: None,
        keys: "\"a2d<esc>\"aggd",
    },
    Script {
        text: "one\ntwo\nthree\nfour\n",
        at: None,
        keys: "ddddxG\"2pyy",
    },
    Script {
        text: "a a\na a\na a",
        at: None,
        keys: ":s/a/b/g<cr>j:&&<cr>j&",
    },
    Script {
        text: "hello world",
        at: None,
        keys: "veUvecqux<esc>vlrx",
    },
    Script {
        text: "abc\ndef\nghi",
        at: None,
        keys: "<c-v>jjI// <esc>",
    },
    Script {
        text: "ab\ncd\nef",
        at: None,
        keys: "<c-v>jjA!<esc>",
    },
    Script {
        text: "abcd\nefgh\nijkl",
        at: Some((0, 1)),
        keys: "<c-v>jld",
    },
    Script {
        text: "abcd\nefgh",
        at: Some((0, 1)),
        keys: "<c-v>jlcX<esc>",
    },
    Script {
        text: "one two",
        at: None,
        keys: "yiwwviwp",
    },
    Script {
        text: "a\nb",
        at: None,
        keys: "yyjVp",
    },
    Script {
        text: "a\nb\nc",
        at: None,
        keys: "Vj:d<cr>",
    },
    Script {
        text: "a b c d",
        at: None,
        keys: "v/c<cr>d",
    },
    Script {
        text: "x\ny",
        at: None,
        keys: "Vjgc",
    },
    Script {
        text: "{\nx\n}",
        at: None,
        keys: "Vjj=",
    },
    Script {
        text: "ab\ncd\nef",
        at: None,
        keys: "vD",
    },
    Script {
        text: "a\n  b",
        at: None,
        keys: "VjgJ",
    },
    Script {
        text: "a a\na a\na a\n",
        at: None,
        keys: ":s/a/b/<cr>:%s/a/c/g<cr>:2,3s/c/d/<cr>",
    },
    Script {
        text: "key = value",
        at: None,
        keys: ":s/\\(\\w\\+\\) = \\(\\w\\+\\)/\\2: \\u\\1/<cr>",
    },
    Script {
        text: "a,b",
        at: None,
        keys: ":s/,/\\r/<cr>",
    },
    Script {
        text: "keep\ndrop 1\nkeep\ndrop 2\n",
        at: None,
        keys: ":g/drop/d<cr>",
    },
    Script {
        text: "1\n2\n3\n",
        at: None,
        keys: ":g/^/m0<cr>",
    },
    Script {
        text: "1\n2\n3\n4\n5\n",
        at: None,
        keys: ":4<cr>:.,+1d<cr>:1d 2<cr>:$<cr>",
    },
    Script {
        text: "a\nb\nc\n",
        at: None,
        keys: ":m+1<cr>:m-2<cr>:1t$<cr>:1,2j<cr>:sort<cr>:sort!<cr>:%><cr>",
    },
    Script {
        text: "a\nb\nc",
        at: None,
        keys: ":%norm A;<cr>",
    },
    Script {
        text: "x1\ny2\nz3",
        at: None,
        keys: ":3t0<cr>:1co$<cr>",
    },
    Script {
        text: "a\n  b\nc",
        at: None,
        keys: ":1,2j!<cr>",
    },
    Script {
        text: "b10\na2\nB1\na2",
        at: None,
        keys: ":sort n<cr>:sort u<cr>:sort! i<cr>",
    },
    Script {
        text: "aa\na\na",
        at: None,
        keys: ":%s/a//gn<cr>:1<cr>:s/a/b/ 2<cr>",
    },
    Script {
        text: "x",
        at: None,
        keys: ":>><cr>:<<<cr>:set ts=2 noet gd ww=h,l<cr>:set ts?<cr>:set nu?<cr>",
    },
    Script {
        text: "a\nb\nc\nd\ne",
        at: None,
        keys: "jmajjmb:'a,'bd<cr>",
    },
    Script {
        text: "a\nfoo\nb\nbar\nc",
        at: None,
        keys: ":/bar/d<cr>:?foo?d<cr>:-<cr>",
    },
    Script {
        text: "x\ny\nz",
        at: None,
        keys: ":2<cr>:abc<bs><bs><bs><bs>:<up><esc>",
    },
    Script {
        text: "a\nb\nc\n",
        at: None,
        keys: ":d<cr>@:",
    },
    Script {
        text: "a\nb\nc\n",
        at: None,
        keys: ":1,2!sort -r<cr>:!cargo fmt<cr>:!<cr>",
    },
    Script {
        text: "x\ny\nz",
        at: None,
        keys: ":abc def<c-w><c-b>X<c-e>Y<home><del><end><left>Z<right><c-h><tab><c-u>",
    },
    Script {
        text: "foo",
        at: None,
        keys: "/o<cr>:noh<cr>n",
    },
    Script {
        text: "a\nb\nc\nd",
        at: None,
        keys: "majmbjmcjmd:delm a-c<cr>'agg'd",
    },
    Script {
        text: "Foo\nfoo\n",
        at: None,
        keys: "/foo<cr>:set noignorecase<cr>/Foo<cr>:set ic noscs<cr>/FOO<cr>",
    },
    Script {
        text: "a b\nc d\n",
        at: None,
        keys: ":3;+1d<cr>",
    },
    Script {
        text: "ab\ncd",
        at: None,
        keys: "<c-v>jC!<esc>",
    },
    Script {
        text: "one two three\nfour",
        at: None,
        keys: ":e src/main.rs<cr>:w /abs/f.rs<cr>:q!<cr>:qa<cr>:frobnicate<cr>:Rename foo<cr>",
    },
    Script {
        text: "a\nb",
        at: None,
        keys: "gdgtZQK<c-w>lZZ",
    },
    Script {
        text: "日本語 テキスト",
        at: None,
        keys: "dwvly$p",
    },
    Script {
        text: "ab\ncd",
        at: None,
        keys: "<c-v>jjI// <esc><c-v>jjA!<esc><c-v>jlc-<esc>",
    },
    Script {
        text: "a\nb\nc",
        at: None,
        keys: "Vj><lt>gvVjjJ",
    },
    Script {
        text: "foo\nbar\nbaz\n",
        at: None,
        keys: "/ar<cr>nN:?foo?<cr>",
    },
    Script {
        text: "x",
        at: None,
        keys: "vllly0P",
    },
    Script {
        text: "  abc\nxyz",
        at: None,
        keys: "llllmaj`aj'a",
    },
    Script {
        text: "one\ntwo\nthree\nfour\n",
        at: None,
        keys: "G''",
    },
];

fn run_testdoc(s: &Script) -> (String, (usize, usize), scode_vim::VimMode, Vec<VimAction>) {
    let mut h = ed(s.text);
    if let Some((l, c)) = s.at {
        at(&mut h, l, c);
    }
    let actions = feed(&mut h, s.keys);
    (text(&h), cur(&h), mode(&h), actions)
}

fn run_shadow(s: &Script) -> (String, (usize, usize), scode_vim::VimMode, Vec<VimAction>) {
    let mut doc = ShadowDoc::new(DocId::new(7), s.text);
    let mut vm = VimKeymap::new();
    let mut opts = vm.options().clone();
    opts.autoclose = false;
    vm.set_options(opts);
    vm.set_rows(20);
    if let Some((l, c)) = s.at {
        vm.cursor = scode_vim::Pos::new(l, c);
        vm.want_col = c;
    }
    let mut actions = Vec::new();
    for k in keys(s.keys) {
        actions.extend(vm.handle_key(&mut doc, k));
    }
    let out = (
        doc.text(),
        (vm.cursor().line, vm.cursor().col),
        vm.mode(),
        actions,
    );
    assert_eq!(
        doc.line_count(),
        doc.text().split('\n').count()
            - usize::from(doc.text().ends_with('\n') && doc.text().contains('\n')),
        "ShadowDoc line_count follows Vim's rule"
    );
    out
}

#[test]
fn shadow_doc_and_test_doc_agree_on_every_script() {
    for s in SCRIPTS {
        let a = run_testdoc(s);
        let b = run_shadow(s);
        assert_eq!(a.0, b.0, "text differs for {:?} on {:?}", s.keys, s.text);
        assert_eq!(a.1, b.1, "cursor differs for {:?} on {:?}", s.keys, s.text);
        assert_eq!(a.2, b.2, "mode differs for {:?} on {:?}", s.keys, s.text);
        assert_eq!(a.3, b.3, "actions differ for {:?} on {:?}", s.keys, s.text);
    }
}

#[test]
fn shadow_doc_reports_lines_and_eol_like_the_double() {
    let doc = ShadowDoc::new(DocId::new(1), "a\nb\n");
    assert_eq!(doc.line_count(), 2);
    assert_eq!(doc.line_start(2), doc.len_bytes());
    assert_eq!(doc.line_slice(1), "b");
    assert_eq!(doc.char_before(2), Some('\n'));
    assert_eq!(doc.char_before(3), Some('b'));
    assert_eq!(doc.char_at(4), None);
    assert_eq!(doc.first_non_blank(1), 0);
    assert_eq!(doc.eol_kind(), scode_proto::EolKind::Lf);
    let crlf = ShadowDoc::new(DocId::new(2), "a\r\nb\r\n");
    assert_eq!(crlf.eol_kind(), scode_proto::EolKind::CrLf);
    assert_eq!(crlf.line_slice(0), "a");
    assert_eq!(crlf.slice_bytes(0, 100), "a\r\nb\r\n");
    let uni = ShadowDoc::new(DocId::new(3), "日本");
    assert_eq!(uni.slice_bytes(0, 1), "");
    assert_eq!(uni.slice_bytes(0, 4), "日");
    assert_eq!(uni.char_at(3), Some('本'));
}
