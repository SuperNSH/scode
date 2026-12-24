//! Command-line and Ex command tests, ported from nsvim `crates/editor-core/src/vim/ex_tests.rs`
//! (MIT), with the app's commands as `VimAction::Ex`.

mod common;

use common::*;
use scode_vim::{Pos, VimAction, VimMode, VisualKind};

fn ex(h: &mut Harness, line: &str) -> Vec<VimAction> {
    let all = scode_vim::run_ex(&mut h.vm, &mut h.doc, line);
    let mut out = Vec::new();
    for a in all {
        match &a {
            VimAction::Undo => h.doc.undo(),
            VimAction::Redo => h.doc.redo(),
            VimAction::ClipboardWrite { text, .. } => h.clipboard = text.clone(),
            _ => {}
        }
        if !matches!(a, VimAction::ModeChanged(_)) {
            out.push(a);
        }
    }
    out
}

fn feed_ex(h: &mut Harness, keys: &str) -> Vec<VimAction> {
    feed(h, keys)
        .into_iter()
        .filter(|a| !matches!(a, VimAction::ModeChanged(_) | VimAction::Search { .. }))
        .collect()
}

#[test]
fn substitute_with_g_and_ranges() {
    let mut h = ed("a a\na a\na a\n");
    feed_ex(&mut h, ":s/a/b/<cr>");
    assert_eq!(text(&h), "b a\na a\na a\n");
    feed_ex(&mut h, ":%s/a/c/g<cr>");
    assert_eq!(text(&h), "b c\nc c\nc c\n");
    assert_eq!(msg(&h).as_deref(), Some("5 substitutions on 3 lines"));
    feed_ex(&mut h, ":2,3s/c/d/<cr>");
    assert_eq!(text(&h), "b c\nd c\nd c\n");
    feed_ex(&mut h, "u");
    assert_eq!(text(&h), "b c\nc c\nc c\n", ":s undoes as one step");
}

#[test]
fn substitute_groups_case_and_newlines() {
    let mut h = ed("key = value");
    ex(&mut h, "s/\\(\\w\\+\\) = \\(\\w\\+\\)/\\2: \\u\\1/");
    assert_eq!(text(&h), "value: Key");
    let mut h = ed("a,b");
    ex(&mut h, "s/,/\\r/");
    assert_eq!(text(&h), "a\nb");
    let mut h = ed("x+y");
    ex(&mut h, "s#+#[&]#");
    assert_eq!(text(&h), "x[+]y");
}

#[test]
fn substitute_errors_when_nothing_matches() {
    let mut h = ed("abc");
    let a = ex(&mut h, "s/zz/y/");
    assert_eq!(
        a,
        vec![VimAction::Message("E486: Pattern not found: zz".into())]
    );
    assert!(ex(&mut h, "s/zz/y/e").is_empty());
}

#[test]
fn global_delete_and_vglobal() {
    let mut h = ed("keep\ndrop 1\nkeep\ndrop 2\n");
    feed_ex(&mut h, ":g/drop/d<cr>");
    assert_eq!(text(&h), "keep\nkeep\n");
    let units = h.doc.units;
    feed_ex(&mut h, "u");
    assert_eq!(
        text(&h),
        "keep\ndrop 1\nkeep\ndrop 2\n",
        ":g undoes as one step"
    );
    assert_eq!(h.doc.units, units);
    ex(&mut h, "v/drop/d");
    assert_eq!(text(&h), "drop 1\ndrop 2\n");
    let mut h = ed("1\n2\n3\n");
    ex(&mut h, "g/^/m0");
    assert_eq!(text(&h), "3\n2\n1\n", ":g/^/m0 reverses the lines");
    let mut h = ed("a b\na c\nx\n");
    ex(&mut h, "g/a/s/a/Z/g");
    assert_eq!(text(&h), "Z b\nZ c\nx\n");
}

#[test]
fn write_quit_and_open_return_actions() {
    let mut h = ed("x");
    assert_eq!(
        ex(&mut h, "w"),
        vec![VimAction::Save {
            path: None,
            force: false,
        }]
    );
    assert_eq!(
        ex(&mut h, "wq"),
        vec![
            VimAction::Save {
                path: None,
                force: false,
            },
            VimAction::Quit { force: false }
        ]
    );
    assert_eq!(ex(&mut h, "q!"), vec![VimAction::Quit { force: true }]);
    assert_eq!(ex(&mut h, "qa"), vec![VimAction::QuitAll { force: false }]);
    assert_eq!(ex(&mut h, "wa"), vec![VimAction::SaveAll]);
    assert_eq!(
        ex(&mut h, "e src/main.rs"),
        vec![VimAction::Open("src/main.rs".into())]
    );
    assert_eq!(ex(&mut h, "e!"), vec![VimAction::Reload]);
    assert_eq!(
        ex(&mut h, "w /abs/f.rs"),
        vec![VimAction::Save {
            path: Some("/abs/f.rs".into()),
            force: false,
        }]
    );
    assert_eq!(
        ex(&mut h, "wqa"),
        vec![VimAction::SaveAll, VimAction::QuitAll { force: false }]
    );
    assert_eq!(
        ex(&mut h, "xa"),
        vec![VimAction::SaveAll, VimAction::QuitAll { force: false }]
    );
}

#[test]
fn unknown_commands_are_errors_and_app_commands_pass_through() {
    let mut h = ed("x");
    let a = ex(&mut h, "frobnicate");
    assert_eq!(
        a,
        vec![VimAction::Message(
            "E492: Not an editor command: frobnicate".into()
        )]
    );
    assert!(msg(&h).is_some_and(|m| m.starts_with("E492")));
    let one = [
        ("bn", "bn"),
        ("bp", "bp"),
        ("bd", "bd"),
        ("ls", "ls"),
        ("buffers", "buffers"),
        ("Find", "Find"),
        ("Grep", "Grep"),
        ("Explore", "Explore"),
        ("Format", "Format"),
        ("vsplit", "vsplit"),
        ("vsplit /abs/f.rs", "vsplit /abs/f.rs"),
        ("Rename foo", "Rename foo"),
    ];
    for (cmd, want) in one {
        assert_eq!(
            ex(&mut h, cmd),
            vec![VimAction::Ex { cmd: want.into() }],
            ":{cmd}"
        );
    }
}

#[test]
fn line_numbers_jump_and_ranges_delete() {
    let mut h = ed("1\n2\n3\n4\n5\n");
    feed_ex(&mut h, ":4<cr>");
    assert_eq!(cur(&h), (3, 0));
    feed_ex(&mut h, ":.,+1d<cr>");
    assert_eq!(text(&h), "1\n2\n3\n");
    feed_ex(&mut h, ":1d 2<cr>");
    assert_eq!(text(&h), "3\n");
    feed_ex(&mut h, ":$<cr>");
    assert_eq!(cur(&h), (0, 0));
}

#[test]
fn move_copy_join_sort_and_shift() {
    let mut h = ed("a\nb\nc\n");
    ex(&mut h, "m+1");
    assert_eq!(text(&h), "b\na\nc\n");
    assert_eq!(cur(&h), (1, 0));
    ex(&mut h, "m-2");
    assert_eq!(text(&h), "a\nb\nc\n");
    ex(&mut h, "1t$");
    assert_eq!(text(&h), "a\nb\nc\na\n");
    ex(&mut h, "1,2j");
    assert_eq!(text(&h), "a b\nc\na\n");
    ex(&mut h, "sort");
    assert_eq!(text(&h), "a\na b\nc\n");
    ex(&mut h, "sort!");
    assert_eq!(text(&h), "c\na b\na\n");
    ex(&mut h, "%>");
    assert_eq!(text(&h), "    c\n    a b\n    a\n");
}

#[test]
fn move_lines_moves_the_cursor_too() {
    let mut h = ed("a\nb\nc");
    h.vm.move_lines(&mut h.doc, 0, 0, true);
    assert_eq!(text(&h), "b\na\nc");
    assert_eq!(cur(&h), (1, 0));
    h.vm.move_lines(&mut h.doc, 1, 2, false);
    assert_eq!(text(&h), "a\nc\nb");
    assert_eq!(cur(&h), (0, 0));
    h.vm.move_lines(&mut h.doc, 0, 0, false);
    assert_eq!(text(&h), "a\nc\nb", "the first line cannot move up");
}

#[test]
fn set_applies_core_options_and_reports_all() {
    let mut h = ed("x");
    let a = ex(&mut h, "set ts=2 noet wrap keymap=classic");
    assert_eq!(h.vm.options().tab_width, 2);
    assert!(!h.vm.options().spaces);
    assert!(a.contains(&VimAction::SetOption {
        name: "keymap".into(),
        value: "classic".into()
    }));
    assert!(a.contains(&VimAction::SetOption {
        name: "expandtab".into(),
        value: "false".into()
    }));
}

#[test]
fn normal_runs_keys_on_each_line() {
    let mut h = ed("a\nb\nc");
    ex(&mut h, "%norm A;");
    assert_eq!(text(&h), "a;\nb;\nc;");
    assert_eq!(mode(&h), VimMode::Normal);
    let mut h = ed("one two\nthree four");
    ex(&mut h, "%norm daw");
    assert_eq!(text(&h), "two\nfour");
}

#[test]
fn noh_turns_highlight_off_until_the_next_search() {
    let mut h = ed("foo");
    feed_ex(&mut h, "/o<cr>");
    assert!(h.vm.options().hlsearch);
    ex(&mut h, "noh");
    assert!(!h.vm.options().hlsearch);
    let a = feed(&mut h, "n");
    assert!(h.vm.options().hlsearch);
    assert_eq!(
        a,
        vec![VimAction::Search {
            pattern: "o".into(),
            backward: false
        }],
        "the search re-enables highlighting"
    );
}

#[test]
fn cmdline_editing_and_history() {
    let mut h = ed("x\ny\nz");
    feed_ex(&mut h, ":2<cr>");
    feed_ex(&mut h, ":abc<bs><bs><bs><bs>");
    assert_eq!(
        mode(&h),
        VimMode::Normal,
        "backspace on an empty line cancels"
    );
    feed_ex(&mut h, ":<up>");
    assert_eq!(h.vm.cmdline().map(|c| c.text.as_str()), Some("2"));
    feed_ex(&mut h, "<esc>");
    assert_eq!(mode(&h), VimMode::Normal);
    assert_eq!(h.vm.cmdline(), None);
}

#[test]
fn search_matches_for_highlighting() {
    let h = ed("Foo foo\nbar foo");
    assert_eq!(
        h.vm.search_matches(&h.doc, "foo", 0, 1),
        vec![(0, 3), (4, 7), (12, 15)]
    );
    assert_eq!(
        h.vm.search_matches(&h.doc, "Foo", 0, 1),
        vec![(0, 3)],
        "an uppercase letter makes case count"
    );
    assert!(h.vm.search_matches(&h.doc, "", 0, 1).is_empty());
}

#[test]
fn at_colon_repeats_the_last_ex_command() {
    let mut h = ed("a\nb\nc\n");
    at(&mut h, 0, 0);
    feed_ex(&mut h, ":d<cr>");
    feed_ex(&mut h, "@:");
    assert_eq!(text(&h), "c\n");
}

#[test]
fn bang_filters_a_range_or_runs_a_command() {
    let mut h = ed("a\nb\nc\n");
    assert_eq!(
        ex(&mut h, "1,2!sort -r"),
        vec![VimAction::Filter {
            first: 0,
            last: 1,
            cmd: "sort -r".into()
        }]
    );
    assert_eq!(
        ex(&mut h, "!cargo fmt"),
        vec![VimAction::Shell("cargo fmt".into())]
    );
    assert!(matches!(ex(&mut h, "!").as_slice(), [VimAction::Message(m)] if m.starts_with("E471")));
}

#[test]
fn put_copy_join_sort_and_counts() {
    let mut h = ed("a\nb\nc");
    ex(&mut h, "1y x");
    ex(&mut h, "$put x");
    assert_eq!(text(&h), "a\nb\nc\na\n");
    ex(&mut h, "1put! x");
    assert_eq!(text(&h), "a\na\nb\nc\na\n");
    let mut h = ed("x1\ny2\nz3");
    ex(&mut h, "3t0");
    assert_eq!(text(&h), "z3\nx1\ny2\nz3");
    ex(&mut h, "1co$");
    assert_eq!(text(&h), "z3\nx1\ny2\nz3\nz3\n");
    let mut h = ed("a\n  b\nc");
    ex(&mut h, "1,2j!");
    assert_eq!(text(&h), "a  b\nc");
    let mut h = ed("b10\na2\nB1\na2");
    ex(&mut h, "sort n");
    assert_eq!(text(&h), "B1\na2\na2\nb10");
    ex(&mut h, "sort u");
    assert_eq!(text(&h), "B1\na2\nb10");
    ex(&mut h, "sort! i");
    assert_eq!(text(&h), "b10\nB1\na2");
    let mut h = ed("aa\na\na");
    ex(&mut h, "%s/a//gn");
    assert_eq!(text(&h), "aa\na\na");
    assert_eq!(msg(&h).as_deref(), Some("4 matches on 3 lines"));
    ex(&mut h, "1");
    ex(&mut h, "s/a/b/ 2");
    assert_eq!(text(&h), "ba\nb\na");
    ex(&mut h, "u");
    assert_eq!(text(&h), "aa\na\na");
    ex(&mut h, "red");
    assert_eq!(text(&h), "ba\nb\na");
    let mut h = ed("x");
    ex(&mut h, ">>");
    assert_eq!(text(&h), "        x");
    ex(&mut h, "<");
    assert_eq!(text(&h), "    x");
}

#[test]
fn addresses_marks_and_patterns() {
    let mut h = ed("a\nb\nc\nd\ne");
    feed_ex(&mut h, "jmajjmb");
    ex(&mut h, "'a,'bd");
    assert_eq!(text(&h), "a\ne");
    let mut h = ed("a\nfoo\nb\nbar\nc");
    ex(&mut h, "/bar/d");
    assert_eq!(text(&h), "a\nfoo\nb\nc");
    ex(&mut h, "?foo?d");
    assert_eq!(text(&h), "a\nb\nc");
    ex(&mut h, "$");
    assert_eq!(cur(&h).0, 2);
    ex(&mut h, "1");
    ex(&mut h, ".+1");
    assert_eq!(cur(&h).0, 1);
    ex(&mut h, "-");
    assert_eq!(cur(&h).0, 0);
    let mut h = ed("a\nb\nc\nd");
    feed_ex(&mut h, "majmbjmcjmd");
    ex(&mut h, "delm a-c");
    feed_ex(&mut h, "'a");
    assert!(msg(&h).is_some_and(|m| m.starts_with("E20")));
    h.vm.clear_message();
    feed_ex(&mut h, "gg'd");
    assert_eq!((cur(&h).0, msg(&h)), (3, None));
    ex(&mut h, "delm!");
    feed_ex(&mut h, "gg'd");
    assert_eq!(cur(&h).0, 0);
    let mut h = ed("x");
    for (q, want) in [
        ("ts?", "  ts=4"),
        ("sw?", "  sw=4"),
        ("et?", "  et=true"),
        ("so?", "  so=8"),
        ("hls?", "  hls=true"),
    ] {
        ex(&mut h, &format!("set {q}"));
        assert_eq!(msg(&h).as_deref(), Some(want));
    }
}

#[test]
fn mark_command_sets_a_mark() {
    let mut h = ed("a\n  b\nc");
    ex(&mut h, "2k m");
    feed_ex(&mut h, "`m");
    assert_eq!(cur(&h), (1, 2));
    feed_ex(&mut h, "'m");
    assert_eq!(cur(&h), (1, 2));
}

#[test]
fn cmdline_moves_deletes_and_recalls() {
    let mut h = ed("x");
    let line = |h: &Harness| h.vm.cmdline().map(|c| c.text.clone()).unwrap_or_default();
    let steps = [
        (":abc def<c-w>", "abc "),
        ("<c-b>X", "Xabc "),
        ("<c-e>Y", "Xabc Y"),
        ("<home><del>", "abc Y"),
        ("<end><left>Z", "abc ZY"),
        ("<right><c-h>", "abc Z"),
        ("<tab>", "abc Z\t"),
        ("<c-u>", ""),
    ];
    for (keys, want) in steps {
        feed_ex(&mut h, keys);
        assert_eq!(line(&h), want, "after {keys}");
    }
    feed_ex(&mut h, "set ts=3<c-j>");
    assert_eq!((h.vm.options().tab_width, mode(&h)), (3, VimMode::Normal));
    feed_ex(&mut h, ":se<c-p>");
    assert_eq!(line(&h), "set ts=3");
    feed_ex(&mut h, "<c-n>");
    assert_eq!(line(&h), "se");
    feed_ex(&mut h, "<c-c>");
    assert_eq!(
        (mode(&h), h.vm.cmdline().is_none()),
        (VimMode::Normal, true)
    );
    let src: String = (0..40).map(|_| "a\n").collect();
    let mut h = ed(&src);
    feed_ex(&mut h, ":%s/a/b/gc<cr><c-e>");
    assert_eq!(h.vm.top_line(), 1);
    assert_eq!(mode(&h), VimMode::Visual(VisualKind::Char));
    feed_ex(&mut h, "<c-y>q");
    assert_eq!(h.vm.top_line(), 0);
    assert_eq!(mode(&h), VimMode::Normal);
}

#[test]
fn vim_delete_still_deletes_lines() {
    let mut h = ed("x\n");
    ex(&mut h, "delete");
    assert_eq!(text(&h), "");
}

#[test]
fn undo_and_redo_commands_return_actions() {
    let mut h = ed("x\n");
    assert_eq!(ex(&mut h, "u"), vec![VimAction::Undo]);
    assert_eq!(ex(&mut h, "red"), vec![VimAction::Redo]);
    assert_eq!(ex(&mut h, "undo"), vec![VimAction::Undo]);
}

#[test]
fn visual_marks_drive_ranges_after_the_selection() {
    let mut h = ed("a\nb\nc\nd");
    feed_ex(&mut h, "jVj<esc>");
    assert_eq!(text(&h), "a\nb\nc\nd");
    ex(&mut h, "'<,'>d");
    assert_eq!(text(&h), "a\nd");
}

#[test]
fn gdefault_flips_the_substitute_default() {
    let mut h = ed("a a\na a");
    ex(&mut h, "set gdefault");
    ex(&mut h, "%s/a/b/");
    assert_eq!(text(&h), "b b\nb b");
    ex(&mut h, "%s/b/c/g");
    assert_eq!(text(&h), "c b\nc b", "g means once with gdefault");
    ex(&mut h, "set nogdefault");
    ex(&mut h, "%s/c/d/");
    assert_eq!(text(&h), "d b\nd b");
}

#[test]
fn gf_hands_the_app_the_file_name_position() {
    let mut h = ed("see x.txt here");
    at(&mut h, 0, 5);
    let a = feed_ex(&mut h, "gf");
    assert_eq!(a, vec![VimAction::GotoFile(Pos::new(0, 4))]);
    let mut h = ed("!!! ???");
    let a = feed_ex(&mut h, "gf");
    assert!(matches!(a.as_slice(), [VimAction::Message(m)] if m.starts_with("E446")));
    let mut h = ed("see x.txt here");
    at(&mut h, 0, 0);
    let a = feed_ex(&mut h, "gf");
    assert_eq!(a, vec![VimAction::GotoFile(Pos::new(0, 0))]);
}
