//! Normal and Insert mode tests, ported from nsvim `crates/editor-core/src/vim/{tests,
//! more_tests}.rs` (MIT): word motions, operators, counts, registers, dot, insert mode,
//! macros, joins, `%`, `f`/`t`, paragraphs, case, shift, Ctrl-a, search, marks, jumps,
//! Replace mode, sentences, tags, `gn`, `U`, Visual dot repeat, `:s///c`, scrolling.

mod common;

use common::*;
use scode_vim::{Pos, VimAction, VimDoc, VimKeymap, VimMode, VisualKind};

fn acts(h: &mut Harness, s: &str) -> Vec<VimAction> {
    feed(h, s)
        .into_iter()
        .filter(|a| !matches!(a, VimAction::ModeChanged(_) | VimAction::Message(_)))
        .collect()
}

fn undo_all(h: &mut Harness) {
    while !h.doc.undo.is_empty() {
        feed(h, "u");
    }
}

#[test]
fn w_e_b_follow_vim_word_classes() {
    let mut h = ed("foo.bar baz\n  qux");
    feed(&mut h, "w");
    assert_eq!(cur(&h), (0, 3), "w stops at punctuation");
    feed(&mut h, "w");
    assert_eq!(cur(&h), (0, 4));
    feed(&mut h, "w");
    assert_eq!(cur(&h), (0, 8));
    feed(&mut h, "w");
    assert_eq!(cur(&h), (1, 2), "w crosses the line end to the first word");
    feed(&mut h, "b");
    assert_eq!(cur(&h), (0, 8));
    feed(&mut h, "0e");
    assert_eq!(cur(&h), (0, 2));
    feed(&mut h, "e");
    assert_eq!(cur(&h), (0, 3));
    feed(&mut h, "0W");
    assert_eq!(cur(&h), (0, 8), "W skips the punctuation inside a WORD");
    feed(&mut h, "ge");
    assert_eq!(cur(&h), (0, 6));
}

#[test]
fn w_stops_on_an_empty_line() {
    let mut h = ed("a\n\nb");
    feed(&mut h, "w");
    assert_eq!(cur(&h), (1, 0));
    feed(&mut h, "w");
    assert_eq!(cur(&h), (2, 0));
    feed(&mut h, "b");
    assert_eq!(cur(&h), (1, 0));
}

#[test]
fn cw_changes_to_the_word_end_but_dw_takes_the_blank() {
    let mut h = ed("foo bar baz");
    feed(&mut h, "cwX<esc>");
    assert_eq!(text(&h), "X bar baz");
    let mut h = ed("foo bar baz");
    feed(&mut h, "dw");
    assert_eq!(text(&h), "bar baz");
    let mut h = ed("foo bar baz");
    feed(&mut h, "ceY<esc>");
    assert_eq!(text(&h), "Y bar baz");
    let mut h = ed("a foo bar");
    at(&mut h, 0, 2);
    feed(&mut h, "c2wZ<esc>");
    assert_eq!(text(&h), "a Z");
}

#[test]
fn dw_on_the_last_word_of_a_line_does_not_join() {
    let mut h = ed("one two\nthree");
    at(&mut h, 0, 4);
    feed(&mut h, "dw");
    assert_eq!(text(&h), "one \nthree");
    let mut h = ed("x\n\ny");
    at(&mut h, 1, 0);
    feed(&mut h, "dw");
    assert_eq!(text(&h), "x\ny", "dw on an empty line deletes it");
}

#[test]
fn counts_multiply_and_repeat() {
    let mut h = ed("a b c d e f");
    feed(&mut h, "3dw");
    assert_eq!(text(&h), "d e f");
    let mut h = ed("a b c d e f");
    feed(&mut h, "d3w");
    assert_eq!(text(&h), "d e f");
    let mut h = ed("a b c d e f");
    feed(&mut h, "2d2w");
    assert_eq!(text(&h), "e f");
    let mut h = ed("1\n2\n3\n4\n5\n");
    feed(&mut h, "3j");
    assert_eq!(cur(&h), (3, 0));
    feed(&mut h, "gg2dd");
    assert_eq!(text(&h), "3\n4\n5\n");
}

#[test]
fn dd_p_and_big_p_put_whole_lines() {
    let mut h = ed("one\ntwo\nthree\n");
    feed(&mut h, "ddp");
    assert_eq!(text(&h), "two\none\nthree\n");
    assert_eq!(cur(&h), (1, 0));
    feed(&mut h, "ggyyP");
    assert_eq!(text(&h), "two\ntwo\none\nthree\n");
    let mut h = ed("a\nb");
    feed(&mut h, "jddP");
    assert_eq!(text(&h), "b\na");
    let mut h = ed("a\nb");
    feed(&mut h, "yyjp");
    assert_eq!(
        text(&h),
        "a\nb\na\n",
        "a put below a last line without a newline ends in one"
    );
}

#[test]
fn yank_copies_to_the_clipboard() {
    let mut h = ed("hello world");
    let a = acts(&mut h, "yiw");
    assert_eq!(writes(&a), vec!["hello"]);
    assert_eq!(h.vm.registers().unnamed.text, "hello");
    let a = acts(&mut h, "\"ayw");
    assert!(
        writes(&a).is_empty(),
        "a named register stays out of the clipboard"
    );
    assert_eq!(h.vm.registers().named[&'a'].text, "hello ");
}

#[test]
fn p_puts_the_unnamed_register_and_clipboard_registers_ask_the_app() {
    let mut h = ed("abc");
    feed(&mut h, "yl");
    feed(&mut h, "p");
    assert_eq!(
        text(&h),
        "aabc",
        "the unnamed register is put at once, no round trip"
    );
    let mut h = ed("abc");
    feed(&mut h, "yl");
    let a: Vec<VimAction> = keys("\"*2p")
        .into_iter()
        .flat_map(|k| h.vm.handle_key(&mut h.doc, k))
        .collect();
    assert_eq!(a, vec![VimAction::ClipboardRead { register: '*' }]);
    assert_eq!(
        text(&h),
        "abc",
        "nothing changes until the clipboard answers"
    );
    h.vm.clipboard_arrived(&mut h.doc, "XY");
    assert_eq!(text(&h), "aXYXYbc");
    assert_eq!(cur(&h), (0, 4));
    let a = acts(&mut h, "\"+yiw");
    assert_eq!(
        a,
        vec![VimAction::ClipboardWrite {
            register: '+',
            text: "aXYXYbc".into()
        }]
    );
}

#[test]
fn registers_append_with_uppercase() {
    let mut h = ed("one two");
    feed(&mut h, "\"ayw");
    feed(&mut h, "w\"Ayw");
    assert_eq!(h.vm.registers().named[&'a'].text, "one two");
    feed(&mut h, "0\"ap");
    assert_eq!(text(&h), "oone twone two");
}

#[test]
fn ciw_ci_paren_and_da_quote() {
    let mut h = ed("let foo = bar;");
    at(&mut h, 0, 5);
    feed(&mut h, "ciwbaz<esc>");
    assert_eq!(text(&h), "let baz = bar;");
    let mut h = ed("f(a, (b), c)");
    at(&mut h, 0, 3);
    feed(&mut h, "ci(x<esc>");
    assert_eq!(text(&h), "f(x)");
    let mut h = ed("f(a, (b), c)");
    at(&mut h, 0, 6);
    feed(&mut h, "di(");
    assert_eq!(text(&h), "f(a, (), c)");
    let mut h = ed("say \"hi there\" now");
    at(&mut h, 0, 7);
    feed(&mut h, "da\"");
    assert_eq!(text(&h), "say now");
    let mut h = ed("say \"hi there\" now");
    feed(&mut h, "ci\"yo<esc>");
    assert_eq!(
        text(&h),
        "say \"yo\" now",
        "the first quoted string after the cursor"
    );
}

#[test]
fn inner_braces_across_lines_keep_the_brace_lines() {
    let mut h = ed("fn f() {\n    a;\n    b;\n}\n");
    at(&mut h, 1, 4);
    feed(&mut h, "di{");
    assert_eq!(text(&h), "fn f() {\n}\n");
}

#[test]
fn dot_repeats_a_change_with_its_text() {
    let mut h = ed("foo bar baz");
    feed(&mut h, "ciwxx<esc>");
    feed(&mut h, "w.");
    assert_eq!(text(&h), "xx xx baz");
    feed(&mut h, "w.");
    assert_eq!(text(&h), "xx xx xx");
    let mut h = ed("a b c d e");
    feed(&mut h, "dw..");
    assert_eq!(text(&h), "d e");
    let mut h = ed("1\n2\n3\n4\n5\n6\n");
    feed(&mut h, "dd2.");
    assert_eq!(text(&h), "4\n5\n6\n", "a count replaces the old one");
}

#[test]
fn an_insert_session_undoes_step_by_step() {
    let mut h = ed("abc");
    feed(&mut h, "ifoo<cr>bar<esc>");
    assert_eq!(text(&h), "foo\nbarabc");
    undo_all(&mut h);
    assert_eq!(text(&h), "abc");
    while !h.doc.redo.is_empty() {
        feed(&mut h, "<c-r>");
    }
    assert_eq!(text(&h), "foo\nbarabc");
    let mut h = ed("abc");
    feed(&mut h, "3ix<esc>");
    assert_eq!(text(&h), "xxxabc");
    undo_all(&mut h);
    assert_eq!(text(&h), "abc");
}

#[test]
fn one_edit_call_is_one_undo_unit() {
    let mut h = ed("a\nb\nc\nd");
    let before = h.doc.units;
    feed(&mut h, ":%s/./x/g<cr>");
    assert_eq!(h.doc.units, before + 1, ":%s over four lines is one unit");
    feed(&mut h, "u");
    assert_eq!(text(&h), "a\nb\nc\nd");
}

#[test]
fn insert_mode_keeps_and_adds_indent() {
    let mut h = ed("    if x {");
    feed(&mut h, "A<cr>y<esc>");
    assert_eq!(text(&h), "    if x {\n        y");
    let mut h = ed("  a");
    feed(&mut h, "ob<esc>");
    assert_eq!(text(&h), "  a\n  b");
    feed(&mut h, "o<esc>");
    assert_eq!(
        text(&h),
        "  a\n  b\n\n",
        "an unused auto-indent goes, the empty line stays"
    );
    assert_eq!(cur(&h), (2, 0));
}

#[test]
fn insert_backspace_and_auto_close() {
    let mut h = ed("");
    h.vm.options_mut().autoclose = true;
    feed(&mut h, "ifoo(x<esc>");
    assert_eq!(text(&h), "foo(x)");
    let mut h = ed("");
    h.vm.options_mut().autoclose = true;
    feed(&mut h, "i(<bs><esc>");
    assert_eq!(text(&h), "");
    let mut h = ed("        x");
    feed(&mut h, "I<bs><esc>");
    assert_eq!(text(&h), "    x", "backspace steps back one indent level");
    let mut h = ed("ab\ncd");
    feed(&mut h, "ji<bs><esc>");
    assert_eq!(text(&h), "abcd");
}

#[test]
fn enter_at_the_end_of_a_file_makes_a_real_line() {
    let mut h = ed("a");
    feed(&mut h, "A<cr>b<esc>");
    assert_eq!(text(&h), "a\nb\n");
    assert_eq!(cur(&h), (1, 0));
    let mut h = ed("");
    feed(&mut h, "i<cr><cr>x<esc>");
    assert_eq!(text(&h), "\n\nx\n");
}

#[test]
fn ctrl_w_and_ctrl_u_in_insert() {
    let mut h = ed("");
    feed(&mut h, "ifoo bar<c-w>baz<esc>");
    assert_eq!(text(&h), "foo baz");
    let mut h = ed("  ");
    feed(&mut h, "Afoo bar<c-u>x<esc>");
    assert_eq!(text(&h), "  x");
}

#[test]
fn o_and_big_o_with_counts() {
    let mut h = ed("a");
    feed(&mut h, "2ob<esc>");
    assert_eq!(text(&h), "a\nb\nb\n");
    let mut h = ed("a");
    feed(&mut h, "Oz<esc>");
    assert_eq!(text(&h), "z\na");
}

#[test]
fn macros_record_and_replay() {
    let mut h = ed("1\n2\n3\n4\n");
    feed(&mut h, "qaA!<esc>jq");
    assert_eq!(h.vm.recording(), None);
    feed(&mut h, "2@a");
    assert_eq!(text(&h), "1!\n2!\n3!\n4\n");
    feed(&mut h, "@@");
    assert_eq!(
        text(&h),
        "1!\n2!\n3!\n4!\n",
        "@@ replays the last macro on the line the last one ended on"
    );
}

#[test]
fn j_joins_with_one_space() {
    let mut h = ed("a\n    b\nc");
    feed(&mut h, "J");
    assert_eq!(text(&h), "a b\nc");
    assert_eq!(cur(&h), (0, 1));
    let mut h = ed("a\nb\nc\nd");
    feed(&mut h, "3J");
    assert_eq!(text(&h), "a b c\nd");
    let mut h = ed("a\n  b");
    feed(&mut h, "gJ");
    assert_eq!(text(&h), "a  b");
}

#[test]
fn percent_jumps_between_brackets() {
    let mut h = ed("if (a[1]) {\n}");
    feed(&mut h, "%");
    assert_eq!(cur(&h), (0, 8));
    feed(&mut h, "%");
    assert_eq!(cur(&h), (0, 3));
    feed(&mut h, "$%");
    assert_eq!(cur(&h), (1, 0));
    let mut h = ed("x (y) z");
    feed(&mut h, "d%");
    assert_eq!(
        text(&h),
        " z",
        "d% runs from the cursor to the bracket's match"
    );
    let mut h = ed("x (y) z");
    feed(&mut h, "f(d%");
    assert_eq!(text(&h), "x  z");
}

#[test]
fn f_and_t_repeat_with_semicolon_and_comma() {
    let mut h = ed("a,b,c,d");
    feed(&mut h, "f,");
    assert_eq!(cur(&h), (0, 1));
    feed(&mut h, ";");
    assert_eq!(cur(&h), (0, 3));
    feed(&mut h, ",");
    assert_eq!(cur(&h), (0, 1));
    feed(&mut h, "0t,");
    assert_eq!(cur(&h), (0, 0));
    feed(&mut h, ";");
    assert_eq!(cur(&h), (0, 2), "a repeated till moves on to the next char");
    let mut h = ed("a,b,c");
    feed(&mut h, "dt,");
    assert_eq!(text(&h), ",b,c");
    feed(&mut h, "$dF,");
    assert_eq!(text(&h), ",bc");
}

#[test]
fn paragraph_motions_and_d_brace() {
    let mut h = ed("a\nb\n\nc\nd\n\ne");
    feed(&mut h, "}");
    assert_eq!(cur(&h), (2, 0));
    feed(&mut h, "}");
    assert_eq!(cur(&h), (5, 0));
    feed(&mut h, "{");
    assert_eq!(cur(&h), (2, 0));
    let mut h = ed("a\nb\n\nc");
    feed(&mut h, "d}");
    assert_eq!(
        text(&h),
        "\nc",
        "d}} from a line start is linewise up to the blank line"
    );
}

#[test]
fn x_s_big_d_big_c_tilde_and_r() {
    let mut h = ed("hello");
    feed(&mut h, "x");
    assert_eq!(text(&h), "ello");
    feed(&mut h, "$x");
    assert_eq!(text(&h), "ell");
    assert_eq!(cur(&h), (0, 2));
    let mut h = ed("hello world");
    at(&mut h, 0, 5);
    feed(&mut h, "D");
    assert_eq!(text(&h), "hello");
    let mut h = ed("hello world");
    at(&mut h, 0, 5);
    feed(&mut h, "C!<esc>");
    assert_eq!(text(&h), "hello!");
    let mut h = ed("hello");
    feed(&mut h, "3~");
    assert_eq!(text(&h), "HELlo");
    feed(&mut h, "0rx");
    assert_eq!(text(&h), "xELlo");
    feed(&mut h, "2rz");
    assert_eq!(text(&h), "zzLlo");
    let mut h = ed("");
    feed(&mut h, "sabc<esc>");
    assert_eq!(text(&h), "abc", "s on an empty line still inserts");
}

#[test]
fn case_and_comment_operators() {
    let mut h = ed("hello world");
    feed(&mut h, "gUiw");
    assert_eq!(text(&h), "HELLO world");
    feed(&mut h, "guu");
    assert_eq!(text(&h), "hello world");
    let mut h = ed("a\n  b\nc");
    feed(&mut h, "gcj");
    assert_eq!(text(&h), "// a\n//   b\nc");
    feed(&mut h, "gcc");
    assert_eq!(text(&h), "a\n//   b\nc");
    let mut h = ed("a\nb");
    h.vm.set_path(Some("x.py".into()));
    feed(&mut h, "gcj");
    assert_eq!(text(&h), "# a\n# b");
}

#[test]
fn shift_lines_with_counts() {
    let mut h = ed("a\nb\nc");
    feed(&mut h, "2>>");
    assert_eq!(text(&h), "    a\n    b\nc");
    feed(&mut h, "<lt>j");
    assert_eq!(text(&h), "a\nb\nc");
}

#[test]
fn ctrl_a_and_ctrl_x_change_numbers() {
    let mut h = ed("x = 41;");
    feed(&mut h, "<c-a>");
    assert_eq!(text(&h), "x = 42;");
    assert_eq!(cur(&h), (0, 5));
    feed(&mut h, "50<c-x>");
    assert_eq!(text(&h), "x = -8;");
}

#[test]
fn search_star_and_n() {
    let mut h = ed("foo bar\nbaz foo\nfoo");
    feed(&mut h, "/foo<cr>");
    assert_eq!(cur(&h), (1, 4));
    feed(&mut h, "n");
    assert_eq!(cur(&h), (2, 0));
    feed(&mut h, "n");
    assert_eq!(cur(&h), (0, 0));
    assert!(msg(&h).is_some_and(|m| m.contains("BOTTOM")));
    feed(&mut h, "N");
    assert_eq!(cur(&h), (2, 0));
    let mut h = ed("ab abc ab");
    feed(&mut h, "*");
    assert_eq!(cur(&h), (0, 7), "* matches whole words");
    feed(&mut h, "/zzz<cr>");
    assert!(msg(&h).is_some_and(|m| m.starts_with("E486")));
    let mut h = ed("foo");
    let a = acts(&mut h, "/o<cr>");
    assert_eq!(
        a,
        vec![VimAction::Search {
            pattern: "o".into(),
            backward: false
        }]
    );
    assert_eq!(
        msg(&h).as_deref(),
        Some("/o"),
        "and the pattern shows on the command line"
    );
}

#[test]
fn marks_and_jumps() {
    let mut h = ed("a\nb\nc\nd");
    feed(&mut h, "jmaG");
    assert_eq!(cur(&h), (3, 0));
    feed(&mut h, "'a");
    assert_eq!(cur(&h), (1, 0));
    feed(&mut h, "''");
    assert_eq!(cur(&h), (3, 0));
    feed(&mut h, "d'a");
    assert_eq!(text(&h), "a");
}

#[test]
fn app_keys_return_ex_actions() {
    let mut h = ed("x");
    assert_eq!(acts(&mut h, "gd"), vec![VimAction::Ex { cmd: "gd".into() }]);
    assert_eq!(acts(&mut h, "gt"), vec![VimAction::Ex { cmd: "gt".into() }]);
    assert_eq!(acts(&mut h, "ZQ"), vec![VimAction::Ex { cmd: "ZQ".into() }]);
    assert_eq!(cur(&h), (0, 0));
}

#[test]
fn ctrl_w_chords_go_to_the_app() {
    let mut h = ed("x");
    for keys in ["<c-w>h", "<c-w>w", "<c-w>p", "<c-w><c-w>", "<c-w><c-h>"] {
        let a = acts(&mut h, keys);
        assert!(
            matches!(a.as_slice(), [VimAction::Ex { .. }]),
            "{keys}: {a:?}"
        );
    }
    assert_eq!(
        acts(&mut h, "<c-w>l"),
        vec![VimAction::Ex {
            cmd: "<C-w>l".into()
        }]
    );
    assert_eq!(
        acts(&mut h, "<c-w>s"),
        vec![VimAction::Ex {
            cmd: "<C-w>s".into()
        }]
    );
    assert_eq!(text(&h), "x");
    assert_eq!(cur(&h), (0, 0));
}

#[test]
fn pending_lists_half_typed_keys_and_the_mode() {
    let mut h = ed("x");
    feed(&mut h, "\"a2d");
    assert_eq!(h.vm.pending(), "\"a2d");
    assert_eq!(mode(&h), VimMode::OperatorPending);
    feed(&mut h, "<esc>");
    assert_eq!(h.vm.pending(), "");
    assert_eq!(mode(&h), VimMode::Normal);
    let a = feed(&mut h, "v");
    assert_eq!(
        a,
        vec![VimAction::ModeChanged(VimMode::Visual(VisualKind::Char))]
    );
    feed(&mut h, "<c-v>");
    assert_eq!(mode(&h), VimMode::Visual(VisualKind::Block));
    feed(&mut h, "<esc>i");
    assert_eq!(mode(&h), VimMode::Insert);
    feed(&mut h, "<esc>R");
    assert_eq!(mode(&h), VimMode::Replace);
}

#[test]
fn ctrl_o_runs_one_normal_command() {
    let mut h = ed("abc def");
    feed(&mut h, "i<c-o>wX<esc>");
    assert_eq!(text(&h), "abc Xdef");
}

#[test]
fn word_range_for_double_click() {
    let h = ed("foo.bar baz");
    assert_eq!(h.vm.word_range_at(&h.doc, Pos::new(0, 5)), (4, 7));
    assert_eq!(h.vm.word_range_at(&h.doc, Pos::new(0, 3)), (3, 4));
}

#[test]
fn unicode_columns_are_chars() {
    let mut h = ed("héllo wörld");
    feed(&mut h, "wx");
    assert_eq!(text(&h), "héllo örld");
    feed(&mut h, "0ea!<esc>");
    assert_eq!(text(&h), "héllo! örld");
    let mut h = ed("日本語 テキスト");
    feed(&mut h, "dw");
    assert_eq!(text(&h), "テキスト");
    feed(&mut h, "vly$p");
    assert_eq!(text(&h), "テキストテキ");
}

#[test]
fn empty_buffer_does_not_panic() {
    let mut h = ed("");
    feed(&mut h, "xdddwcwfoo<esc>uu<c-r>pP>>J~");
    let mut h = ed("");
    feed(&mut h, "vjd");
    feed(&mut h, "<c-v>jIx<esc>");
    assert_eq!(text(&h), "x");
}

#[test]
fn ctrl_d_and_ctrl_u_move_half_a_screen() {
    let lines: String = (0..100).map(|i| format!("{i}\n")).collect();
    let mut h = ed(&lines);
    feed(&mut h, "<c-d>");
    assert_eq!(cur(&h).0, 10);
    feed(&mut h, "<c-u>");
    assert_eq!(cur(&h).0, 0);
    feed(&mut h, "50Gzt");
    assert_eq!(h.vm.top_line(), 49 - h.vm.options().scrolloff);
}

#[test]
fn cc_keeps_the_indent_and_dot_repeats_append() {
    let mut h = ed("    old\nb");
    feed(&mut h, "ccnew<esc>");
    assert_eq!(text(&h), "    new\nb");
    let mut h = ed("a\nb\nc");
    feed(&mut h, "A;<esc>j.j.");
    assert_eq!(text(&h), "a;\nb;\nc;");
}

#[test]
fn black_hole_and_neovim_y() {
    let mut h = ed("keep this");
    feed(&mut h, "yiw");
    let a = acts(&mut h, "w\"_dw");
    assert!(a.is_empty());
    assert_eq!(h.vm.registers().unnamed.text, "keep");
    let mut h = ed("hello world");
    at(&mut h, 0, 6);
    feed(&mut h, "Y");
    assert_eq!(
        h.vm.registers().unnamed.text,
        "world",
        "Y yanks to the line end, as in Neovim"
    );
}

#[test]
fn undo_is_the_editors_and_redo_comes_back() {
    let mut h = ed("one\ntwo\nthree");
    feed(&mut h, "jjdd");
    assert_eq!(cur(&h), (1, 0));
    let a = acts(&mut h, "u");
    assert_eq!(a, vec![VimAction::Undo]);
    assert_eq!(text(&h), "one\ntwo\nthree");
    let a = acts(&mut h, "<c-r>");
    assert_eq!(a, vec![VimAction::Redo]);
    assert_eq!(text(&h), "one\ntwo");
}

#[test]
fn gi_returns_to_the_last_insert() {
    let mut h = ed("abc\ndef");
    feed(&mut h, "jAx<esc>gg");
    feed(&mut h, "giy<esc>");
    assert_eq!(text(&h), "abc\ndefxy");
}

#[test]
fn remember_jump_and_jump_list_go_back_and_forward() {
    let mut h = ed("one\ntwo\nthree\nfour\n");
    h.vm.remember_jump(&h.doc);
    h.vm.cursor = Pos::new(3, 0);
    assert!(h.vm.jump_list(&mut h.doc, -1).is_empty());
    assert_eq!(h.vm.cursor(), Pos::new(0, 0));
    h.vm.jump_list(&mut h.doc, 1);
    assert_eq!(h.vm.cursor(), Pos::new(3, 0));
}

#[test]
fn replace_mode_overtypes_and_backspace_restores() {
    let mut h = ed("xyz");
    feed(&mut h, "Rabc");
    assert_eq!(mode(&h), VimMode::Replace);
    assert_eq!(text(&h), "abc");
    feed(&mut h, "<bs><bs>");
    assert_eq!(
        text(&h),
        "ayz",
        "Backspace brings back what each char covered"
    );
    feed(&mut h, "<esc>");
    assert_eq!(mode(&h), VimMode::Normal);
    assert_eq!(cur(&h), (0, 0));
    undo_all(&mut h);
    assert_eq!(text(&h), "xyz");
}

#[test]
fn replace_mode_appends_past_the_end_and_splits_lines() {
    let mut h = ed("ab");
    feed(&mut h, "Rxyz<bs><esc>");
    assert_eq!(text(&h), "xy");
    let mut h = ed("abcd");
    feed(&mut h, "lR<cr><esc>");
    assert_eq!(
        text(&h),
        "a\nbcd",
        "Enter splits the line without eating a char"
    );
}

#[test]
fn replace_mode_counts_and_dot() {
    let mut h = ed("abcdefgh");
    feed(&mut h, "3Rxy<esc>");
    assert_eq!(text(&h), "xyxyxygh");
    let mut h = ed("aaaa\naaaa");
    feed(&mut h, "Rxy<esc>j0.");
    assert_eq!(text(&h), "xyaa\nxyaa");
}

#[test]
fn sentence_motions_and_objects() {
    let s = "Hello there. How are you? Fine.";
    let mut h = ed(s);
    feed(&mut h, ")");
    assert_eq!(cur(&h), (0, 13));
    feed(&mut h, ")");
    assert_eq!(cur(&h), (0, 26));
    feed(&mut h, "(");
    assert_eq!(cur(&h), (0, 13));
    feed(&mut h, "dis");
    assert_eq!(text(&h), "Hello there.  Fine.");
    let mut h = ed(s);
    at(&mut h, 0, 15);
    feed(&mut h, "das");
    assert_eq!(text(&h), "Hello there. Fine.");
    let mut h = ed(s);
    at(&mut h, 0, 28);
    feed(&mut h, "das");
    assert_eq!(
        text(&h),
        "Hello there. How are you?",
        "the last sentence takes the white space before it"
    );
}

#[test]
fn sentences_stop_at_empty_lines() {
    let mut h = ed("One. Two\n\nThree.");
    feed(&mut h, "))");
    assert_eq!(cur(&h), (1, 0));
    feed(&mut h, ")");
    assert_eq!(cur(&h), (2, 0));
}

#[test]
fn tag_objects_nest_and_count() {
    let s = "<div><p>hi <b>x</b></p></div>";
    let mut h = ed(s);
    at(&mut h, 0, 8);
    feed(&mut h, "dit");
    assert_eq!(text(&h), "<div><p></p></div>");
    let mut h = ed(s);
    at(&mut h, 0, 14);
    feed(&mut h, "dat");
    assert_eq!(text(&h), "<div><p>hi </p></div>");
    let mut h = ed(s);
    at(&mut h, 0, 14);
    feed(&mut h, "3dit");
    assert_eq!(text(&h), "<div></div>");
    let mut h = ed("<ul>\n  <li>a</li>\n  <br/>\n</ul>");
    at(&mut h, 1, 6);
    feed(&mut h, "2dit");
    assert_eq!(text(&h), "<ul></ul>", "self-closing tags don't count");
}

#[test]
fn operators_take_a_search_as_their_motion() {
    let mut h = ed("one two three four");
    feed(&mut h, "d/thr<cr>");
    assert_eq!(text(&h), "three four");
    assert_eq!(mode(&h), VimMode::Normal);
    let mut h = ed("one two three");
    at(&mut h, 0, 8);
    feed(&mut h, "c?one<cr>X<esc>");
    assert_eq!(text(&h), "Xthree");
    let mut h = ed("one two");
    feed(&mut h, "d/<esc>w");
    assert_eq!(text(&h), "one two", "Esc drops the operator");
    assert_eq!(cur(&h), (0, 4));
    feed(&mut h, "lx");
    assert_eq!(
        text(&h),
        "one to",
        "the dropped operator leaves nothing pending"
    );
}

#[test]
fn y_slash_yanks_up_to_the_match() {
    let mut h = ed("abc def ghi");
    feed(&mut h, "y/gh<cr>");
    assert_eq!(h.vm.registers().unnamed.text, "abc def ");
    assert_eq!(text(&h), "abc def ghi");
}

#[test]
fn cgn_and_dot_change_match_after_match() {
    let mut h = ed("foo bar foo bar foo");
    feed(&mut h, "/foo<cr>");
    assert_eq!(cur(&h), (0, 8));
    feed(&mut h, "cgnX<esc>");
    assert_eq!(text(&h), "foo bar X bar foo");
    feed(&mut h, ".");
    assert_eq!(text(&h), "foo bar X bar X");
    feed(&mut h, ".");
    assert_eq!(text(&h), "X bar X bar X");
}

#[test]
fn gn_selects_the_match_and_dgn_deletes_it() {
    let mut h = ed("a foo b");
    feed(&mut h, "/foo<cr>0gn");
    assert_eq!(mode(&h), VimMode::Visual(VisualKind::Char));
    assert_eq!(anchor(&h), Some((0, 2)));
    assert_eq!(cur(&h), (0, 4));
    feed(&mut h, "<esc>0dgn");
    assert_eq!(text(&h), "a  b");
}

#[test]
fn big_u_restores_the_last_changed_line() {
    let mut h = ed("hello world\nnext");
    feed(&mut h, "xx");
    assert_eq!(text(&h), "llo world\nnext");
    feed(&mut h, "U");
    assert_eq!(text(&h), "hello world\nnext");
    feed(&mut h, "u");
    assert_eq!(text(&h), "llo world\nnext", "U is a change that u undoes");
}

#[test]
fn dot_repeats_visual_commands_on_the_same_size() {
    let mut h = ed("a\nb\nc\nd\ne");
    feed(&mut h, "Vjd");
    assert_eq!(text(&h), "c\nd\ne");
    feed(&mut h, ".");
    assert_eq!(text(&h), "e");
    let mut h = ed("abcdef abcdef");
    feed(&mut h, "vlld");
    assert_eq!(text(&h), "def abcdef");
    feed(&mut h, "w.");
    assert_eq!(text(&h), "def def");
    let mut h = ed("foo foo");
    feed(&mut h, "vecX<esc>");
    assert_eq!(text(&h), "X foo");
    feed(&mut h, "w.");
    assert_eq!(text(&h), "X X", "a Visual change repeats with its text");
    let mut h = ed("abcd");
    feed(&mut h, "vl~ll.");
    assert_eq!(text(&h), "ABCD");
    let mut h = ed("ab\ncd\nef");
    feed(&mut h, "<c-v>jrxj.");
    assert_eq!(text(&h), "xb\nxd\nxf");
}

#[test]
fn substitute_confirm_asks_for_each_match() {
    let mut h = ed("a a\na");
    feed(&mut h, ":%s/a/b/gc<cr>");
    assert_eq!(mode(&h), VimMode::Visual(VisualKind::Char));
    assert!(msg(&h).is_some_and(|m| m.starts_with("replace with b (y/n/a/q/l")));
    assert_eq!(anchor(&h), Some((0, 0)), "the match is selected");
    feed(&mut h, "yny");
    assert_eq!(mode(&h), VimMode::Normal);
    assert_eq!(text(&h), "b a\nb");
    assert_eq!(msg(&h).as_deref(), Some("2 substitutions on 2 lines"));
    feed(&mut h, "uu");
    assert_eq!(text(&h), "a a\na", "each replacement undoes");
}

#[test]
fn substitute_confirm_all_quit_and_last() {
    let mut h = ed("a a\na");
    feed(&mut h, ":%s/a/b/gc<cr>a");
    assert_eq!(text(&h), "b b\nb");
    let mut h = ed("a a\na");
    feed(&mut h, ":%s/a/b/gc<cr>yq");
    assert_eq!(text(&h), "b a\na");
    let mut h = ed("a a\na");
    feed(&mut h, ":%s/a/b/gc<cr>nl");
    assert_eq!(text(&h), "a b\na");
    let mut h = ed("a a\na");
    feed(&mut h, ":%s/a/b/c<cr>yy");
    assert_eq!(text(&h), "b a\nb", "without g, one match a line");
}

#[test]
fn marks_follow_edits_above_them() {
    let mut h = ed("a\nb\nc");
    feed(&mut h, "jjma");
    feed(&mut h, "ggOnew<esc>");
    feed(&mut h, "gg'a");
    assert_eq!(cur(&h), (3, 0));
    feed(&mut h, ":marks<cr>");
    assert!(msg(&h).is_some_and(|m| m.contains("a 4:0")));
    feed(&mut h, ":delmarks a<cr>'a");
    assert!(msg(&h).is_some_and(|m| m.starts_with("E20")));
}

#[test]
fn app_ex_commands_pass_through() {
    let mut h = ed("x");
    assert_eq!(
        acts(&mut h, ":Rename new_name<cr>"),
        vec![VimAction::Ex {
            cmd: "Rename new_name".into()
        }]
    );
    assert_eq!(
        acts(&mut h, ":CodeAction<cr>"),
        vec![VimAction::Ex {
            cmd: "CodeAction".into()
        }]
    );
    assert_eq!(
        acts(&mut h, ":enew<cr>"),
        vec![VimAction::Ex { cmd: "enew".into() }]
    );
    assert_eq!(
        acts(&mut h, ":bd<cr>"),
        vec![VimAction::Ex { cmd: "bd".into() }]
    );
    assert_eq!(
        acts(&mut h, ":ls<cr>"),
        vec![VimAction::Ex { cmd: "ls".into() }]
    );
}

#[test]
fn code_objects_without_a_tree_say_why() {
    let mut h = ed("fn main() {\n    let x = 1;\n}");
    at(&mut h, 1, 4);
    feed(&mut h, "daf");
    assert_eq!(text(&h), "fn main() {\n    let x = 1;\n}");
    assert!(msg(&h).is_some_and(|m| m.starts_with("E: no")));
    let a = acts(&mut h, "]f");
    assert_eq!(
        a,
        vec![VimAction::Symbols],
        "no tree: the app may show its symbols"
    );
    assert_eq!(cur(&h), (1, 4));
    feed(&mut h, "vic");
    assert_eq!(
        mode(&h),
        VimMode::Visual(VisualKind::Char),
        "Visual stays as it was"
    );
    assert_eq!(anchor(&h), Some((1, 4)));
    feed(&mut h, "<esc>[a]F[C");
    assert_eq!(cur(&h), (1, 4));
}

#[test]
fn g_forms_columns_and_line_motions() {
    let mut h = ed("  foo bar  \nbaz qux\n\nend");
    let steps = [
        ("g_", (0, 8)),
        ("g0", (0, 0)),
        ("g$", (0, 10)),
        ("4|", (0, 3)),
        ("+", (1, 0)),
        ("-", (0, 2)),
        ("2_", (1, 0)),
        ("<cr>", (2, 0)),
        ("gk", (1, 0)),
        ("wgE", (1, 2)),
        ("<bs>", (1, 1)),
        ("<c-n>", (2, 0)),
        ("<c-p>", (1, 1)),
        ("<c-h>", (1, 0)),
        ("<c-j>", (2, 0)),
        ("<c-m>", (3, 0)),
        ("gj", (3, 0)),
        ("<home>", (3, 0)),
        ("<end>", (3, 2)),
    ];
    for (keys, want) in steps {
        feed(&mut h, keys);
        assert_eq!(cur(&h), want, "after {keys}");
    }
}

#[test]
fn star_forms_screen_lines_percent_and_scrolling() {
    let mut h = ed("foo foobar foo");
    for (keys, col) in [("*", 11), ("g#", 4), ("0g*", 4), ("$#", 0)] {
        feed(&mut h, keys);
        assert_eq!(cur(&h), (0, col), "after {keys}");
    }
    let src: String = (0..50).map(|i| format!("l{i}\n")).collect();
    let mut h = ed(&src);
    h.vm.options_mut().scrolloff = 0;
    for (keys, line) in [("L", 19), ("M", 9), ("3H", 2), ("3L", 17), ("50%", 24)] {
        feed(&mut h, keys);
        assert_eq!(cur(&h).0, line, "after {keys}");
    }
    assert_eq!(h.vm.top_line(), 5);
    for (keys, want) in [
        ("<c-e>", 6),
        ("<c-y>", 5),
        ("zt", 24),
        ("zb", 5),
        ("zz", 14),
        ("z<cr>", 24),
        ("z-", 5),
        ("z.", 14),
    ] {
        feed(&mut h, keys);
        assert_eq!(h.vm.top_line(), want, "after {keys}");
    }
    feed(&mut h, "10zt");
    assert_eq!((cur(&h).0, h.vm.top_line()), (9, 9));
    feed(&mut h, "<c-f>");
    assert_eq!((cur(&h).0, h.vm.top_line()), (27, 27));
    feed(&mut h, "<c-b>");
    assert_eq!(h.vm.top_line(), 9);
    feed(&mut h, "<pgdn>");
    assert_eq!(h.vm.top_line(), 27);
    feed(&mut h, "<pgup>");
    assert_eq!(h.vm.top_line(), 9);
}

#[test]
fn registers_macros_marks_and_substitute_repeats() {
    let mut h = ed("ab cd");
    feed(&mut h, "lr<cr>");
    assert_eq!(text(&h), "a\n cd");
    let mut h = ed("a a\na a\na a");
    scode_vim::run_ex(&mut h.vm, &mut h.doc, "s/a/b/g");
    feed(&mut h, "j:&&<cr>");
    assert_eq!(text(&h), "b b\nb b\na a");
    feed(&mut h, "j&");
    assert_eq!(text(&h), "b b\nb b\nb a");
    let mut h = ed("one\ntwo");
    feed(&mut h, "yyjdd\"0p");
    assert_eq!(text(&h), "one\none\n");
    let mut h = ed("a\nb\nc");
    feed(&mut h, "qaA1<esc>q");
    feed(&mut h, "qAA2<esc>q");
    feed(&mut h, "j@a");
    assert_eq!(text(&h), "a12\nb12\nc");
    let mut h = ed("x abc");
    feed(&mut h, "\"byiww@b");
    assert_eq!(text(&h), "x bc");
    let mut h = ed("  abc\nxyz");
    feed(&mut h, "llllmaj`a");
    assert_eq!(cur(&h), (0, 4));
    feed(&mut h, "j'a");
    assert_eq!(cur(&h), (0, 2));
    let mut h = ed("abc");
    feed(&mut h, "<del>.");
    assert_eq!(text(&h), "c");
}

#[test]
fn deletes_fill_the_numbered_and_small_delete_registers() {
    let mut h = ed("one\ntwo\nthree\nfour\n");
    feed(&mut h, "dd");
    feed(&mut h, "dd");
    assert_eq!(
        reg(&h, Some('1')).as_deref(),
        Some("two\n"),
        "the newest line delete is 1"
    );
    assert_eq!(
        reg(&h, Some('2')).as_deref(),
        Some("one\n"),
        "the one before moves to 2"
    );
    feed(&mut h, "x");
    assert_eq!(
        reg(&h, Some('-')).as_deref(),
        Some("t"),
        "a delete inside a line goes to -"
    );
    assert_eq!(
        reg(&h, Some('1')).as_deref(),
        Some("two\n"),
        "and leaves 1 alone"
    );
    feed(&mut h, "G\"2p");
    assert!(text(&h).ends_with("four\none\n"), "{:?}", text(&h));
    feed(&mut h, "yy");
    assert_eq!(
        reg(&h, Some('1')).as_deref(),
        Some("two\n"),
        "a yank never shifts 1-9"
    );
    assert!(
        reg(&h, Some('9')).is_none(),
        "an unused numbered register is empty"
    );
}

#[test]
fn the_dot_colon_and_slash_registers_hold_the_last_insert_command_and_search() {
    let mut h = ed("alpha\nbeta\n");
    feed(&mut h, "ihello <bs><esc>");
    assert_eq!(reg(&h, Some('.')).as_deref(), Some("hello"));
    feed(&mut h, ":2<cr>");
    assert_eq!(reg(&h, Some(':')).as_deref(), Some("2"));
    feed(&mut h, "/beta<cr>");
    assert_eq!(reg(&h, Some('/')).as_deref(), Some("beta"));
    feed(&mut h, "o<c-r>.<esc>");
    assert_eq!(
        text(&h),
        "helloalpha\nbeta\nhello\n",
        "Ctrl r . types the last insert"
    );
}

#[test]
fn ctrl_r_plus_asks_the_app_for_the_clipboard() {
    let mut h = ed("x\n");
    let a = acts(&mut h, "i<c-r>+");
    assert_eq!(a, vec![VimAction::ClipboardRead { register: '+' }]);
    assert_eq!(mode(&h), VimMode::Insert, "still typing");
    h.vm.insert_text(&mut h.doc, "clip");
    feed(&mut h, "<esc>");
    assert_eq!(text(&h), "clipx\n");
    undo_all(&mut h);
    assert_eq!(text(&h), "x\n");
}

#[test]
fn app_keys_and_prefixes_in_normal_mode() {
    let mut h = ed("abc\ndef\nghi");
    assert_eq!(acts(&mut h, "gD"), vec![VimAction::Ex { cmd: "gD".into() }]);
    assert_eq!(acts(&mut h, "gT"), vec![VimAction::Ex { cmd: "gT".into() }]);
    assert_eq!(acts(&mut h, "K"), vec![VimAction::Ex { cmd: "K".into() }]);
    assert_eq!(
        acts(&mut h, "ZZ"),
        vec![
            VimAction::Save {
                path: None,
                force: false,
            },
            VimAction::Quit { force: false }
        ]
    );
    let a = acts(&mut h, "xZZ");
    assert!(
        a.contains(&VimAction::Save {
            path: None,
            force: false,
        }) && a.contains(&VimAction::Quit { force: false }),
        "{a:?}"
    );
    feed(&mut h, "<c-q>");
    assert_eq!(mode(&h), VimMode::Visual(VisualKind::Block));
    feed(&mut h, "<esc>3:");
    assert_eq!(h.vm.cmdline().map(|c| c.text.as_str()), Some(".,.+2"));
    feed(&mut h, "<esc>Gggk<tab>");
    assert_eq!(
        cur(&h).0,
        2,
        "Tab goes forward in the jump list, as Ctrl-i does"
    );
}

#[test]
fn insert_mode_ctrl_keys() {
    let mut h = ed("ab");
    let steps = [
        ("\"aylA<c-r>a<esc>", "aba"),
        ("A<c-t><esc>", "    aba"),
        ("A<c-d><esc>", "aba"),
        ("A<c-h><esc>", "ab"),
        ("A<c-j>x<esc>", "ab\nx\n"),
        ("A<c-m>y<esc>", "ab\nx\ny\n"),
        ("ggi<end>Z<home>Y<del><esc>", "YbZ\nx\ny\n"),
        ("0i<tab><esc>", "    YbZ\nx\ny\n"),
        ("ji<right><left><down><up><c-c>", "    YbZ\nx\ny\n"),
        ("i<c-[>", "    YbZ\nx\ny\n"),
    ];
    for (keys, want) in steps {
        feed(&mut h, keys);
        assert_eq!(text(&h), want, "after {keys}");
        assert_eq!(mode(&h), VimMode::Normal, "after {keys}");
    }
}

#[test]
fn insert_editing_keys_act_on_words() {
    let mut h = ed("foo.bar baz");
    feed(&mut h, "A");
    feed(&mut h, "<c-bs>");
    assert_eq!(text(&h), "foo.bar ", "Ctrl Backspace deletes the word");
    feed(&mut h, "<c-left>");
    assert_eq!(cur(&h), (0, 4));
    feed(&mut h, "<c-del>");
    assert_eq!(text(&h), "foo. ");
    feed(&mut h, "<c-right>");
    assert_eq!(cur(&h), (0, 5));
    let mut h = ed("a\n  bc\nd");
    feed(&mut h, "jA<c-end>");
    assert_eq!(cur(&h), (2, 1), "Ctrl End goes to the file end");
    feed(&mut h, "<c-home>");
    assert_eq!(cur(&h), (0, 0));
}

#[test]
fn whichwrap_lets_h_and_l_cross_lines() {
    let mut h = ed("ab\ncd");
    feed(&mut h, "h");
    assert_eq!(cur(&h), (0, 0), "off by default");
    h.vm.options_mut().whichwrap = "h,l".into();
    feed(&mut h, "h");
    assert_eq!(cur(&h), (0, 0));
    feed(&mut h, "jl");
    assert_eq!(cur(&h), (1, 1));
    feed(&mut h, "l");
    assert_eq!(cur(&h), (1, 1), "no line below");
    feed(&mut h, "hh");
    assert_eq!(cur(&h), (0, 1), "h wraps to the line above");
    feed(&mut h, "l");
    assert_eq!(cur(&h), (1, 0), "l wraps to the line below");
}

#[test]
fn semicolon_range_counts_from_its_first_line() {
    let src = "a\nb\nc\nd\ne\nf\n";
    let mut h = ed(src);
    feed(&mut h, ":3;+1d<cr>");
    assert_eq!(text(&h), "a\nb\ne\nf\n", "lines 3 and 4");
    let mut h = ed(src);
    feed(&mut h, ":3,+1d<cr>");
    assert_eq!(
        text(&h),
        "a\nd\ne\nf\n",
        "a comma counts from the cursor: lines 2 and 3"
    );
}

#[test]
fn block_change_reaches_an_empty_last_line() {
    let mut h = ed("ab\ncd");
    feed(&mut h, "<c-v>jC!<esc>");
    assert_eq!(text(&h), "!\n!");
    let mut h = ed("ab\ncd");
    feed(&mut h, "<c-v>j$c-<esc>");
    assert_eq!(text(&h), "-\n-");
}

#[test]
fn ignorecase_and_smartcase_decide_how_search_treats_case() {
    let mut h = ed("Foo\nfoo\n");
    feed(&mut h, "/foo<cr>");
    assert_eq!(
        cur(&h),
        (1, 0),
        "smartcase: a lowercase pattern ignores case, and the next match is line 2"
    );
    at(&mut h, 1, 0);
    feed(&mut h, ":set noignorecase<cr>/Foo<cr>");
    assert_eq!(cur(&h), (0, 0));
    at(&mut h, 0, 0);
    feed(&mut h, ":set noic<cr>/foo<cr>");
    assert_eq!(cur(&h), (1, 0), "case counts");
    at(&mut h, 1, 0);
    feed(&mut h, ":set ic noscs<cr>/FOO<cr>");
    assert_eq!(
        cur(&h),
        (0, 0),
        "ignorecase without smartcase ignores an uppercase letter too"
    );
    assert!(h.vm.options().hlsearch);
    feed(&mut h, ":set hls!<cr>");
    assert!(!h.vm.options().hlsearch);
}

#[test]
fn set_flips_and_shows_core_options_and_hands_the_others_to_the_app() {
    let mut h = ed("x\n");
    feed(&mut h, ":set ts=2 noet<cr>");
    assert_eq!(h.vm.options().tab_width, 2);
    assert!(!h.vm.options().spaces);
    let a = acts(&mut h, ":set ts?<cr>");
    assert!(a.is_empty());
    assert_eq!(msg(&h).as_deref(), Some("  ts=2"));
    let a = acts(&mut h, ":set nu?<cr>");
    assert_eq!(
        a,
        vec![VimAction::SetOption {
            name: "number".into(),
            value: "?".into()
        }]
    );
    let a = acts(&mut h, ":set cul!<cr>");
    assert_eq!(
        a,
        vec![VimAction::SetOption {
            name: "cursorline".into(),
            value: "!".into()
        }]
    );
    feed(&mut h, ":set ts!<cr>");
    assert!(
        msg(&h).is_some_and(|m| m.starts_with("E488")),
        "a number cannot flip"
    );
    feed(&mut h, ":set gd<cr>");
    assert!(h.vm.options().gdefault);
    feed(&mut h, ":set ww=h,l<cr>");
    assert_eq!(h.vm.options().whichwrap, "h,l");
}

#[test]
fn undo_that_shrinks_the_line_keeps_the_cursor_on_the_text() {
    let mut h = ed("  r\n");
    feed(&mut h, "Axyz<esc>");
    assert_eq!(text(&h), "  rxyz\n");
    assert_eq!(cur(&h), (0, 5));
    feed(&mut h, "uuu");
    assert_eq!(text(&h), "  r\n");
    assert_eq!(
        cur(&h),
        (0, 2),
        "the host reports the undo through document_changed and the cursor is clamped"
    );
    feed(&mut h, "<c-r><c-r><c-r>");
    assert_eq!(text(&h), "  rxyz\n");
    assert_eq!(
        cur(&h),
        (0, 2),
        "where the undo left it; the Editor may move the cursor itself"
    );
    feed(&mut h, "A!");
    assert_eq!(text(&h), "  rxyz!\n");
    let mut vm = VimKeymap::new();
    let mut doc = TestDoc::new("abcdef");
    vm.cursor = Pos::new(0, 5);
    doc.edit(vec![scode_proto::ByteChange::delete(2, 6).unwrap()])
        .unwrap();
    vm.document_changed(&doc);
    assert_eq!(
        vm.cursor(),
        Pos::new(0, 1),
        "an external EditBatch: the keymap only needs to be told"
    );
}
