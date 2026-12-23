//! Visual mode tests, ported from nsvim `crates/editor-core/src/vim/visual_tests.rs` (MIT).

mod common;

use common::*;
use scode_vim::{Pos, VimAction, VimMode, VisualKind};

fn acts(h: &mut Harness, s: &str) -> Vec<VimAction> {
    feed(h, s)
        .into_iter()
        .filter(|a| !matches!(a, VimAction::ModeChanged(_) | VimAction::Search { .. }))
        .collect()
}

#[test]
fn visual_char_selects_both_ends() {
    let mut h = ed("hello world");
    feed(&mut h, "vee");
    assert_eq!(mode(&h), VimMode::Visual(VisualKind::Char));
    assert_eq!(anchor(&h), Some((0, 0)));
    feed(&mut h, "d");
    assert_eq!(text(&h), "");
    assert_eq!(mode(&h), VimMode::Normal);
    assert_eq!(anchor(&h), None);
}

#[test]
fn visual_line_delete_and_yank() {
    let mut h = ed("a\nb\nc\nd\n");
    feed(&mut h, "jVjd");
    assert_eq!(text(&h), "a\nd\n");
    assert_eq!(cur(&h), (1, 0));
    let a = acts(&mut h, "Vy");
    assert_eq!(writes(&a), vec!["d\n"]);
    assert!(h.vm.registers().unnamed.linewise);
}

#[test]
fn visual_o_swaps_ends_and_text_objects_extend() {
    let mut h = ed("one two three");
    at(&mut h, 0, 5);
    feed(&mut h, "viw");
    assert_eq!(anchor(&h), Some((0, 4)));
    assert_eq!(cur(&h), (0, 6));
    feed(&mut h, "o");
    assert_eq!(cur(&h), (0, 4));
    feed(&mut h, "<esc>vi(");
    assert_eq!(
        mode(&h),
        VimMode::Visual(VisualKind::Char),
        "no brackets keeps the selection as it was"
    );
}

#[test]
fn visual_case_shift_and_join() {
    let mut h = ed("abc def");
    feed(&mut h, "veU");
    assert_eq!(text(&h), "ABC def");
    let mut h = ed("a\nb\nc");
    feed(&mut h, "Vj>");
    assert_eq!(text(&h), "    a\n    b\nc");
    feed(&mut h, "gv<lt>");
    assert_eq!(text(&h), "a\nb\nc", "gv reselects the last selection");
    feed(&mut h, "VjjJ");
    assert_eq!(text(&h), "a b c");
}

#[test]
fn visual_change_and_replace() {
    let mut h = ed("foo bar baz");
    at(&mut h, 0, 4);
    feed(&mut h, "vecqux<esc>");
    assert_eq!(text(&h), "foo qux baz");
    let mut h = ed("abc");
    feed(&mut h, "vlrx");
    assert_eq!(text(&h), "xxc");
}

#[test]
fn block_insert_writes_every_line() {
    let mut h = ed("abc\ndef\nghi");
    feed(&mut h, "<c-v>jjI// <esc>");
    assert_eq!(text(&h), "// abc\n// def\n// ghi");
    let mut h = ed("ab\ncd\nef");
    feed(&mut h, "<c-v>jjA!<esc>");
    assert_eq!(text(&h), "a!b\nc!d\ne!f");
    let mut h = ed("ab\nc\nef");
    feed(&mut h, "<c-v>jj$A;<esc>");
    assert_eq!(text(&h), "ab;\nc;\nef;");
}

#[test]
fn block_delete_and_change() {
    let mut h = ed("abcd\nefgh\nijkl");
    at(&mut h, 0, 1);
    feed(&mut h, "<c-v>jld");
    assert_eq!(text(&h), "ad\neh\nijkl");
    let mut h = ed("abcd\nefgh");
    at(&mut h, 0, 1);
    feed(&mut h, "<c-v>jlcX<esc>");
    assert_eq!(text(&h), "aXd\neXh");
    let mut h = ed("ab\ncd\nef");
    feed(&mut h, "<c-v>jlD");
    assert_eq!(text(&h), "\n\nef");
    let mut h = ed("ab\ncd\nef");
    feed(&mut h, "<c-v>jC!<esc>");
    assert_eq!(text(&h), "!\n!\nef");
}

#[test]
fn visual_put_replaces_the_selection() {
    let mut h = ed("one two");
    feed(&mut h, "yiwwviwp");
    assert_eq!(text(&h), "one one");
    let mut h = ed("a\nb\nc");
    feed(&mut h, "yyjVp");
    assert_eq!(text(&h), "a\na\nc");
    let mut h = ed("a\nb");
    feed(&mut h, "yyjVp");
    assert_eq!(
        text(&h),
        "a\na\n",
        "a put over the last line lands after the line above"
    );
    let mut h = ed("ab cd");
    feed(&mut h, "viwy$p");
    assert_eq!(text(&h), "ab cdab");
}

#[test]
fn visual_put_from_the_clipboard_asks_first() {
    let mut h = ed("one two");
    feed(&mut h, "yiwwviw");
    let a: Vec<VimAction> = keys("\"+p")
        .into_iter()
        .flat_map(|k| h.vm.handle_key(&mut h.doc, k))
        .filter(|a| !matches!(a, VimAction::ModeChanged(_)))
        .collect();
    assert_eq!(a, vec![VimAction::ClipboardRead { register: '+' }]);
    assert_eq!(
        text(&h),
        "one ",
        "the selection goes before the clipboard answers"
    );
    h.vm.clipboard_arrived(&mut h.doc, "one");
    assert_eq!(text(&h), "one one");
}

#[test]
fn colon_from_visual_prefills_the_range() {
    let mut h = ed("a\nb\nc");
    feed(&mut h, "Vj:");
    assert_eq!(mode(&h), VimMode::Command);
    assert_eq!(h.vm.cmdline().map(|c| c.text.as_str()), Some("'<,'>"));
    feed(&mut h, "d<cr>");
    assert_eq!(text(&h), "c");
    assert_eq!(mode(&h), VimMode::Normal);
}

#[test]
fn search_from_visual_extends_the_selection() {
    let mut h = ed("a b c d");
    feed(&mut h, "v/c<cr>");
    assert_eq!(mode(&h), VimMode::Visual(VisualKind::Char));
    assert_eq!(cur(&h), (0, 4));
    feed(&mut h, "d");
    assert_eq!(text(&h), " d");
}

#[test]
fn visual_comment_lines() {
    let mut h = ed("x\ny");
    feed(&mut h, "Vjgc");
    assert_eq!(text(&h), "// x\n// y");
}

#[test]
fn visual_line_keys_and_kind_switches() {
    let steps = [
        ("ab\ncd", "vD", "cd"),
        ("ab\ncd", "vX", "cd"),
        ("ab\ncd", "vSx<esc>", "x\ncd"),
        ("ab\ncd", "vRx<esc>", "x\ncd"),
        ("ab\ncd", "vCx<esc>", "x\ncd"),
        ("ab\ncd", "vlAX<esc>", "abX\ncd"),
        ("ab\ncd", "vlIX<esc>", "Xab\ncd"),
        ("ab\ncd", "VjAX<esc>", "ab\ncdX"),
        ("a\n  b", "VjgJ", "a  b"),
        ("{\nx\n}", "Vjj=", "{\n    x\n}"),
        ("x", "V3>", "            x"),
        ("ab cd", "viwy$p", "ab cdab"),
    ];
    for (src, keys, want) in steps {
        let mut h = ed(src);
        feed(&mut h, keys);
        assert_eq!(text(&h), want, "{keys} on {src:?}");
    }
    let mut h = ed("ab\ncd");
    feed(&mut h, "vY");
    assert_eq!(
        (
            h.vm.registers().unnamed.text.as_str(),
            h.vm.registers().unnamed.linewise
        ),
        ("ab\n", true)
    );
    feed(&mut h, "v\"ayl");
    assert_eq!(reg(&h, Some('a')).as_deref(), Some("a"));
    feed(&mut h, "vv");
    assert_eq!(mode(&h), VimMode::Normal, "v again ends Visual mode");
    feed(&mut h, "vV");
    assert_eq!(mode(&h), VimMode::Visual(VisualKind::Line));
    feed(&mut h, "<c-v>");
    assert_eq!(mode(&h), VimMode::Visual(VisualKind::Block));
    feed(&mut h, "<c-q>");
    assert_eq!(mode(&h), VimMode::Normal);
    feed(&mut h, "0vlO");
    assert_eq!((cur(&h), anchor(&h)), ((0, 0), Some((0, 1))));
    feed(&mut h, "<esc>v?c<cr>");
    assert_eq!(
        (mode(&h), cur(&h)),
        (VimMode::Visual(VisualKind::Char), (1, 0))
    );
    feed(&mut h, "<esc>");
    at(&mut h, 0, 0);
    feed(&mut h, "vap");
    assert_eq!(mode(&h), VimMode::Visual(VisualKind::Line));
    assert_eq!(
        feed(&mut h, "<esc>"),
        vec![VimAction::ModeChanged(VimMode::Normal)]
    );
}

#[test]
fn visual_selection_reported_to_the_app() {
    let mut h = ed("abc\ndef");
    feed(&mut h, "lvj");
    assert_eq!(
        h.vm.visual(),
        Some(scode_vim::Visual {
            kind: VisualKind::Char,
            start: Pos::new(0, 1),
            end: Pos::new(1, 1)
        })
    );
    feed(&mut h, "<c-v>");
    assert_eq!(h.vm.visual().map(|v| v.kind), Some(VisualKind::Block));
    feed(&mut h, "<esc>");
    assert_eq!(h.vm.visual(), None);
}

#[test]
fn visual_dot_repeat_of_block_replace_repeats_downwards() {
    let mut h = ed("ab\ncd\nef");
    feed(&mut h, "<c-v>jrxj.");
    assert_eq!(text(&h), "xb\nxd\nxf");
}
