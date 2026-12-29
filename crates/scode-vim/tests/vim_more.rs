//! More ported and adapted tests: text objects (`ip` `ap` `ib` `iB` `i'`), Ex pass-through and
//! `:s` flags, the command-line history, Insert-mode navigation keys, `comment_token`, the
//! language tables, key parsing, and the DTO round trip of every `VimAction`.
//! Ported from nsvim `vim/{tests,more_tests,ex_tests,audit_tests}.rs` and `syntax/langs.rs`
//! (MIT).

mod common;

use common::*;
use scode_vim::key::parse_key;
use scode_vim::{
    KeyCode, KeyInput, Pos, VimAction, VimMode, comment_token,
    langs::{Lang, lang_for},
};

#[test]
fn paragraph_objects_ip_and_ap() {
    let src = "a\nb\n\nc\nd\n\ne";
    let cases = [
        ("dip", "\nc\nd\n\ne"),
        ("dap", "c\nd\n\ne"),
        ("d2ap", "e"),
        ("vip", "a\nb\n\nc\nd\n\ne"),
    ];
    for (keys, want) in cases {
        let mut h = ed(src);
        feed(&mut h, keys);
        assert_eq!(text(&h), want, "{keys}");
    }
    let mut h = ed(src);
    at(&mut h, 3, 0);
    feed(&mut h, "vap");
    assert_eq!(
        h.vm.visual().map(|v| (v.start.line, v.end.line)),
        Some((3, 5)),
        "ap takes the blank lines after"
    );
    at(&mut h, 1, 0);
    feed(&mut h, "<esc>vap");
    assert_eq!(
        h.vm.visual().map(|v| (v.start.line, v.end.line)),
        Some((0, 2))
    );
}

#[test]
fn bracket_and_quote_objects() {
    let mut h = ed("f(a, (b), c)");
    at(&mut h, 0, 6);
    feed(&mut h, "dib");
    assert_eq!(text(&h), "f(a, (), c)");
    let mut h = ed("x = { 1; 2; };");
    at(&mut h, 0, 8);
    feed(&mut h, "diB");
    assert_eq!(text(&h), "x = {};");
    feed(&mut h, "u");
    assert_eq!(text(&h), "x = { 1; 2; };");
    at(&mut h, 0, 8);
    feed(&mut h, "daB");
    assert_eq!(text(&h), "x = ;");
    let mut h = ed("x = <T> y;");
    at(&mut h, 0, 5);
    feed(&mut h, "di<lt>");
    assert_eq!(text(&h), "x = <> y;");
    let mut h = ed("say 'hi' now");
    at(&mut h, 0, 6);
    feed(&mut h, "ci'new<esc>");
    assert_eq!(text(&h), "say 'new' now");
    let mut h = ed("say `code` now");
    at(&mut h, 0, 6);
    feed(&mut h, "di`");
    assert_eq!(text(&h), "say `` now");
}

#[test]
fn word_objects_with_counts_and_whitespace_rules() {
    let mut h = ed("one two three");
    feed(&mut h, "2daw");
    assert_eq!(text(&h), "three");
    let mut h = ed("one two three");
    at(&mut h, 0, 3);
    feed(&mut h, "daw");
    assert_eq!(
        text(&h),
        "one three",
        "aw on the blank takes the word after"
    );
    let mut h = ed("one two three");
    at(&mut h, 0, 0);
    feed(&mut h, "3diw");
    assert_eq!(
        text(&h),
        " three",
        "a count takes the inner blanks between words, as Vim does"
    );
    let mut h = ed("a.b c");
    at(&mut h, 0, 1);
    feed(&mut h, "diW");
    assert_eq!(text(&h), " c", "W treats a.b as one WORD");
}

#[test]
fn sentence_objects_with_counts() {
    let s = "One. Two. Three. Four.";
    let mut h = ed(s);
    feed(&mut h, "d2as");
    assert_eq!(text(&h), "Three. Four.");
    let mut h = ed(s);
    at(&mut h, 0, 12);
    feed(&mut h, "2dis");
    assert_eq!(text(&h), "One. Two. ");
}

#[test]
fn file_commands_pass_through_verbatim() {
    let mut h = ed("x\n");
    let one = [
        ("NewFile src/a.rs", "NewFile src/a.rs"),
        ("Mkdir  docs/notes ", "Mkdir  docs/notes"),
        ("Move src/b.rs", "Move src/b.rs"),
        ("Delete", "Delete"),
        ("Delete!", "Delete!"),
        ("Open ../other", "Open ../other"),
        ("cd ~/work", "cd ~/work"),
        ("Open", "Open"),
        ("Format", "Format"),
        ("1,1Format", "1,1Format"),
        ("MyOwnCommand arg", "MyOwnCommand arg"),
    ];
    for (cmd, want) in one {
        let a = scode_vim::run_ex(&mut h.vm, &mut h.doc, cmd);
        let a: Vec<VimAction> = a
            .into_iter()
            .filter(|x| !matches!(x, VimAction::ModeChanged(_)))
            .collect();
        assert_eq!(a, vec![VimAction::Ex { cmd: want.into() }], ":{cmd}");
    }
}

#[test]
fn substitute_flags_and_delimiters() {
    let mut h = ed("a a a\n");
    scode_vim::run_ex(&mut h.vm, &mut h.doc, "s,a,X,");
    assert_eq!(text(&h), "X a a\n", "any punctuation delimits");
    scode_vim::run_ex(&mut h.vm, &mut h.doc, "s/a/Y/ 2");
    assert_eq!(text(&h), "X Y a\n", "a count picks the nth match");
    let a = scode_vim::run_ex(&mut h.vm, &mut h.doc, "s/X/z/e");
    assert!(a.is_empty(), "e stays quiet when nothing matches: {a:?}");
    let mut h = ed("Foo foo\n");
    scode_vim::run_ex(&mut h.vm, &mut h.doc, "s/foo/bar/I");
    assert_eq!(text(&h), "Foo bar\n", "I matches case");
    let mut h = ed("Foo\n");
    scode_vim::run_ex(&mut h.vm, &mut h.doc, "s/foo/bar/i");
    assert_eq!(text(&h), "bar\n", "i ignores case");
    let mut h = ed("a\n");
    let a = scode_vim::run_ex(&mut h.vm, &mut h.doc, "s@a@b@c");
    assert!(
        matches!(a.as_slice(), [VimAction::Message(_)])
            && mode(&h) == VimMode::Visual(scode_vim::VisualKind::Char),
        "c asks: {a:?}"
    );
    assert!(msg(&h).is_some_and(|m| m.starts_with("replace with b")));
    let a = scode_vim::run_ex(&mut h.vm, &mut h.doc, "s/a/b");
    assert_eq!(text(&h), "b\n", "the closing delimiter is optional");
    let _ = a;
}

#[test]
fn substitute_repeat_keeps_the_last_pattern() {
    let mut h = ed("x y\nx y\n");
    scode_vim::run_ex(&mut h.vm, &mut h.doc, "s/x/z/");
    assert_eq!(text(&h), "z y\nx y\n");
    feed(&mut h, "j:s//w/<cr>");
    assert_eq!(
        text(&h),
        "z y\nw y\n",
        "an empty pattern reuses the last one"
    );
    feed(&mut h, ":s&w&\r");
    assert_eq!(text(&h), "z y\nw y\n");
}

#[test]
fn cmdline_history_recalls_by_prefix() {
    let mut h = ed("foo bar\nbaz");
    feed(&mut h, "/bar<cr>/baz<cr>");
    feed(&mut h, "/b<up>");
    assert_eq!(h.vm.cmdline().map(|c| c.text.as_str()), Some("baz"));
    feed(&mut h, "<up>");
    assert_eq!(h.vm.cmdline().map(|c| c.text.as_str()), Some("bar"));
    feed(&mut h, "<down><down>");
    assert_eq!(
        h.vm.cmdline().map(|c| c.text.as_str()),
        Some("b"),
        "past the end: what was typed"
    );
    feed(&mut h, "<c-c>");
    feed(&mut h, ":set ts=2<cr>:set hls<cr>:se<up>");
    assert_eq!(h.vm.cmdline().map(|c| c.text.as_str()), Some("set hls"));
    feed(&mut h, "<esc>");
}

#[test]
fn insert_navigation_keys() {
    let mut h = ed("ab\ncd");
    feed(&mut h, "i<up>");
    assert_eq!(cur(&h), (0, 0));
    feed(&mut h, "<right><down>");
    assert_eq!(cur(&h), (1, 1));
    feed(&mut h, "<pgdn>");
    assert_eq!(cur(&h).0, 1);
    feed(&mut h, "<end><bs>");
    assert_eq!(text(&h), "ab\nc");
    feed(&mut h, "<home><del>");
    assert_eq!(text(&h), "ab\n");
    feed(&mut h, "<esc>");
}

#[test]
fn join_edge_cases() {
    let mut h = ed("a\n");
    feed(&mut h, "J");
    assert_eq!(text(&h), "a\n", "nothing to join on the last line");
    let mut h = ed("a\n)");
    feed(&mut h, "J");
    assert_eq!(text(&h), "a)", "no space before a closing bracket");
    let mut h = ed("\nb");
    feed(&mut h, "J");
    assert_eq!(text(&h), "b", "an empty first line adds nothing");
    let mut h = ed("a\n\n\nb");
    feed(&mut h, "3J");
    assert_eq!(
        text(&h),
        "a\nb",
        "3J joins the two empty lines into the first"
    );
    let mut h = ed("a \nb");
    feed(&mut h, "J");
    assert_eq!(text(&h), "a b", "a trailing blank is kept, one is added");
}

#[test]
fn comment_tokens_by_file() {
    assert_eq!(comment_token(None), "//");
    assert_eq!(comment_token(Some("src/main.rs")), "//");
    assert_eq!(comment_token(Some("x.py")), "#");
    assert_eq!(comment_token(Some("Makefile")), "#");
    assert_eq!(comment_token(Some("a.lua")), "--");
    assert_eq!(comment_token(Some("a.el")), ";");
    assert_eq!(comment_token(Some("a.tex")), "%");
    assert_eq!(comment_token(Some(".bashrc")), "#");
    assert_eq!(comment_token(Some("dir/sub/x.cpp")), "//");
}

#[test]
fn languages_map_by_name_then_extension() {
    assert_eq!(lang_for(Some("src/main.rs")), Some(Lang::Rust));
    assert_eq!(lang_for(Some("web/App.TSX")), Some(Lang::Tsx));
    assert_eq!(lang_for(Some("/home/x/.bashrc")), Some(Lang::Bash));
    assert_eq!(lang_for(Some("Gemfile")), Some(Lang::Ruby));
    assert_eq!(lang_for(Some("README.md")), Some(Lang::Markdown));
    assert_eq!(lang_for(Some("Cargo.lock")), Some(Lang::Toml));
    assert_eq!(lang_for(Some("rules.mk")), Some(Lang::Make));
    assert_eq!(lang_for(Some("build.zig")), Some(Lang::Zig));
    assert_eq!(lang_for(Some("notes.txt")), None);
    assert_eq!(lang_for(None), None);
    assert_eq!(Lang::from_pack_id("typescript"), Some(Lang::Tsx));
    assert_eq!(Lang::from_pack_id("nope"), None);
    assert!(Lang::Rust.functions().contains(&"function_item"));
    assert!(Lang::Python.classes().contains(&"class_definition"));
    assert!(Lang::Go.lists().contains(&"parameter_list"));
    assert!(Lang::Rust.is_doc("/// Doc."));
    assert!(!Lang::C.is_doc("// plain"));
    assert_eq!(Lang::Lua.line_marker("--- Doc"), Some("---"));
    assert_eq!(Lang::Html.line_marker("<!--"), None);
}

#[test]
fn key_names_parse_and_show() {
    assert_eq!(parse_key("c-w"), Some(KeyInput::ctrl('w')));
    assert_eq!(parse_key("ctrl-r"), Some(KeyInput::ctrl_only('r')));
    assert_eq!(
        parse_key("s-left"),
        Some(scode_vim::KeyInput {
            code: KeyCode::Left,
            ctrl: false,
            alt: false,
            shift: true,
            cmd: false
        })
    );
    assert_eq!(parse_key("a-up").map(|k| k.alt), Some(true));
    assert_eq!(parse_key("f12").map(|k| k.code), Some(KeyCode::F(12)));
    assert_eq!(parse_key("space").map(|k| k.code), Some(KeyCode::Char(' ')));
    assert_eq!(parse_key("nope"), None);
    assert_eq!(parse_key("xy"), None);
    assert_eq!(KeyInput::ctrl('r').show(), "^R");
    assert_eq!(KeyInput::ch(' ').show(), "<space>");
    assert_eq!(KeyInput::plain(KeyCode::Esc).show(), "<esc>");
    assert_eq!(KeyInput::ctrl('r').typed(), None);
    let mut h = ed("abc");
    feed(&mut h, "<C-w>");
    assert_eq!(cur(&h), (0, 0), "an incomplete chord waits");
    feed(&mut h, "l<esc>");
    let _ = h;
}

#[test]
fn every_action_round_trips_through_json() {
    let all = vec![
        VimAction::Save {
            path: None,
            force: false,
        },
        VimAction::Save {
            path: Some("x.rs".into()),
            force: false,
        },
        VimAction::SaveAll,
        VimAction::Quit { force: true },
        VimAction::QuitAll { force: false },
        VimAction::Open("a".into()),
        VimAction::OpenAt("a".into(), Pos::new(1, 2)),
        VimAction::Reload,
        VimAction::Undo,
        VimAction::Redo,
        VimAction::Shell("cargo fmt".into()),
        VimAction::Filter {
            first: 0,
            last: 2,
            cmd: "sort".into(),
        },
        VimAction::ClipboardRead { register: '+' },
        VimAction::ClipboardWrite {
            register: '"',
            text: "t".into(),
        },
        VimAction::SetOption {
            name: "number".into(),
            value: "?".into(),
        },
        VimAction::Message("E20".into()),
        VimAction::ModeChanged(VimMode::Visual(scode_vim::VisualKind::Block)),
        VimAction::Search {
            pattern: "x".into(),
            backward: true,
        },
        VimAction::Ex {
            cmd: "Rename".into(),
        },
        VimAction::Symbols,
        VimAction::GotoFile(Pos::new(0, 4)),
    ];
    let json = serde_json::to_string(&all).unwrap();
    let back: Vec<VimAction> = serde_json::from_str(&json).unwrap();
    assert_eq!(back, all);
    assert!(
        json.contains("\"ModeChanged\":{\"Visual\":\"Block\"}"),
        "{json}"
    );
}

#[test]
fn registers_and_options_round_trip() {
    let mut h = ed("abc");
    feed(&mut h, "yiw\"byl");
    let regs = serde_json::to_string(h.vm.registers()).unwrap();
    let back: scode_vim::Registers = serde_json::from_str(&regs).unwrap();
    assert_eq!(&back, h.vm.registers());
    let opts = serde_json::to_string(h.vm.options()).unwrap();
    let back: scode_vim::Options = serde_json::from_str(&opts).unwrap();
    assert_eq!(&back, h.vm.options());
}

#[test]
fn scroll_by_keeps_the_cursor_on_screen() {
    let src: String = (0..100).map(|i| format!("{i}\n")).collect();
    let mut h = ed(&src);
    h.vm.scroll_by(&h.doc, 30);
    assert_eq!(h.vm.top_line(), 30);
    assert_eq!(cur(&h).0, 38, "the cursor follows with scrolloff");
    h.vm.scroll_by(&h.doc, -100);
    assert_eq!(h.vm.top_line(), 0);
}
