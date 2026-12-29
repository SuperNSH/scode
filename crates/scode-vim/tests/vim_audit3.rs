//! Audit v3 regressions (`research/notes/audit-v3-fix-vim.md`): each test was written
//! against the pre-fix code first. Vim results were taken from Vim 9.1.1230 (vim.tiny,
//! `--clean -N -n -s`) with a key script.

mod common;

use common::*;
use scode_vim::Pos;
use scode_vim::SyntaxObj;
use scode_vim::VimDoc;
use scode_vim::{VimAction, VimMode};

fn ex(h: &mut Harness, line: &str) -> Vec<VimAction> {
    let all = scode_vim::run_ex(&mut h.vm, &mut h.doc, line);
    for a in &all {
        match a {
            VimAction::Undo => h.doc.undo(),
            VimAction::Redo => h.doc.redo(),
            VimAction::ClipboardWrite { text, .. } => h.clipboard = text.clone(),
            _ => {}
        }
    }
    all
}

#[test]
fn global_move_join_and_copy_follow_the_marked_lines() {
    let mut h = ed("x1\nx2\na\nb\n");
    ex(&mut h, "g/x/m$");
    assert_eq!(text(&h), "a\nb\nx1\nx2\n", ":g/x/m$");
    let mut h = ed("x\nx\nb\n");
    ex(&mut h, "g/x/j");
    assert_eq!(text(&h), "x x\nb\n", ":g/x/j on adjacent matches");
    let mut h = ed("a\nx\nx\nb\n");
    ex(&mut h, "g/x/j");
    assert_eq!(text(&h), "a\nx x\nb\n", ":g/x/j after an unmarked line");
    let mut h = ed("x1\nx2\na\nb\n");
    ex(&mut h, "g/x/t0");
    assert_eq!(text(&h), "x2\nx1\nx1\nx2\na\nb\n", ":g/x/t0");
    let mut h = ed("x\ny\nx\nz\n");
    ex(&mut h, "g/x/.,+1d");
    assert_eq!(
        text(&h),
        "",
        ":g/x/.,+1d skips a marked line the last command took"
    );
    let mut h = ed("1\n2\n3\n");
    ex(&mut h, "g/^/m0");
    assert_eq!(text(&h), "3\n2\n1\n", ":g/^/m0 still reverses the lines");
}

#[test]
fn global_on_many_lines_stays_linear_and_reverses_like_vim() {
    let mut h = ed(&(0..2000).map(|i| format!("l{i}\n")).collect::<String>());
    let t = std::time::Instant::now();
    ex(&mut h, "g/^/m0");
    let reversed: String = (0..2000).rev().map(|i| format!("l{i}\n")).collect();
    assert_eq!(text(&h), reversed, ":g/^/m0 on 2000 lines");
    ex(&mut h, "g/^/d");
    assert_eq!(text(&h), "", ":g/^/d on 2000 lines");
    assert!(
        t.elapsed() < std::time::Duration::from_secs(20),
        "{:?} for 4000 :g commands (TestDoc)",
        t.elapsed()
    );
}

/// Runs `body` in this process when started by [`in_child`], else in a child copy of the
/// test binary that must finish within 20 s.
fn in_child(test: &'static str, body: fn()) {
    const CHILD: &str = "SCODE_VIM_AUDIT3_CHILD";
    if std::env::var_os(CHILD).is_some() {
        body();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let mut child = std::process::Command::new(exe)
        .env(CHILD, "1")
        .args(["--exact", test, "--nocapture"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        match child.try_wait().unwrap() {
            Some(status) => {
                assert!(status.success(), "child {status}");
                break;
            }
            None if std::time::Instant::now() > deadline => {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("the child did not finish in 20 s");
            }
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
}

fn limits() -> String {
    "E363: Pattern took more steps than the search allows".to_owned()
}

fn matches(p: &str, t: &str) -> Result<bool, String> {
    let chars: Vec<char> = t.chars().collect();
    let re = scode_vim::regex::Regex::with_case(p, None, true)?;
    Ok(re.find_at(&chars, 0)?.is_some())
}

fn runaway_bodies() {
    let long = "a".repeat(40);
    assert_eq!(matches("\\(a*\\)*b", &long), Err(limits()));
    assert_eq!(matches("\\( *\\)*x", &" ".repeat(40)), Err(limits()));
    assert_eq!(
        matches(".*x", &format!("{}y", "a".repeat(200_000))),
        Err(limits())
    );
    assert_eq!(matches("\\(a\\)*b", &"a".repeat(100_000)), Err(limits()));
    assert_eq!(matches("a*b", &format!("{long}b")), Ok(true));
    assert_eq!(matches("a*b", &long), Ok(false));
    assert_eq!(matches("\\(a*\\)*b", &format!("{long}b")), Ok(true));
}

#[test]
fn runaway_patterns_stop_with_an_error() {
    in_child("runaway_patterns_stop_with_an_error", runaway_bodies);
}

#[test]
fn a_runaway_search_reports_e363_not_found_nothing() {
    let mut h = ed(&format!("{}\n", "a".repeat(40)));
    feed(&mut h, "/\\(a*\\)*b<cr>");
    assert_eq!(
        msg(&h).as_deref(),
        Some("E363: Pattern took more steps than the search allows")
    );
    let mut h = ed(&format!("{}\nb\n", "a".repeat(40)));
    feed(&mut h, "/\\(a*\\)*b<cr>");
    assert_eq!(cur(&h), (1, 0));
    assert_eq!(msg(&h).as_deref(), Some("/\\(a*\\)*b"));
}

#[test]
fn a_runaway_substitute_and_global_report_e363() {
    let mut h = ed(&format!("{}\n", "a".repeat(40)));
    ex(&mut h, "s/\\(a*\\)*b/x/");
    assert_eq!(text(&h), format!("{}\n", "a".repeat(40)));
    assert_eq!(
        h.vm.last_message(),
        Some("E363: Pattern took more steps than the search allows")
    );
    ex(&mut h, "g/\\(a*\\)*b/d");
    assert_eq!(
        h.vm.last_message(),
        Some("E363: Pattern took more steps than the search allows")
    );
}

/// [`in_child`] under a 2 GiB address-space limit, so an unbounded allocation fails in the
/// child instead of taking the machine down.
fn in_limited_child(test: &'static str, body: fn()) {
    const CHILD: &str = "SCODE_VIM_AUDIT3_LIMITED_CHILD";
    if std::env::var_os(CHILD).is_some() {
        body();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let script = format!(
        "ulimit -v 2097152; exec {} --exact {test} --nocapture",
        exe.display()
    );
    let mut child = std::process::Command::new("sh")
        .args(["-c", &script])
        .env(CHILD, "1")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match child.try_wait().unwrap() {
            Some(status) => {
                assert!(status.success(), "child {status}");
                break;
            }
            None if std::time::Instant::now() > deadline => {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("the child did not finish in 30 s");
            }
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
}

fn huge_count_bodies() {
    const HUGE: &str = "9999999999";
    const MIB: usize = 1024 * 1024;
    let mut doc = scode_doc::ShadowDoc::new(scode_proto::DocId::new(1), "ab\n");
    let mut vm = scode_vim::VimKeymap::new();
    let t = std::time::Instant::now();
    vm.handle_str(&mut doc, &format!("yl{HUGE}p")).unwrap();
    let out = doc.text();
    assert!(out.len() <= 16 * MIB + 8, "{} bytes", out.len());
    assert!(
        out.starts_with("aaa") && out.ends_with("ab\n"),
        "{:?}",
        &out[..8]
    );
    eprintln!("{HUGE}p: {:?} -> {} bytes", t.elapsed(), out.len());
    drop(doc);

    let mut h = ed("a\nb\nc\n");
    feed(&mut h, &format!("{HUGE}}}"));
    assert_eq!(cur(&h), (2, 0), "}} stops at the end");
    feed(&mut h, &format!("{HUGE}{{"));
    assert_eq!(cur(&h), (0, 0), "{{ stops at the start");
    feed(&mut h, &format!("{HUGE})"));
    assert_eq!(cur(&h).0, 2, ") stops at the end");
    feed(&mut h, &format!("{HUGE}("));
    assert_eq!(cur(&h).0, 0, "( stops at the start");
    feed(&mut h, "/a<cr>");
    let t = std::time::Instant::now();
    feed(&mut h, &format!("{HUGE}n"));
    eprintln!("{HUGE}n: {:?}", t.elapsed());
    assert_eq!(h.doc.text.lines().nth(cur(&h).0), Some("a"));
    assert!(
        msg(&h).as_deref().is_some_and(|m| !m.starts_with('E')),
        "{:?}",
        msg(&h)
    );
    feed(&mut h, &format!("{HUGE}u"));
    assert_eq!(text(&h), "a\nb\nc\n");
    feed(&mut h, &format!("{HUGE}G"));
    assert_eq!(cur(&h), (2, 0), "a huge line count still reaches the end");
    drop(h);

    let mut h = ed("a\nb\nc\n");
    feed(&mut h, "qqxq");
    feed(&mut h, &format!("{HUGE}@q"));
    assert_eq!(text(&h), "\nb\nc\n", "@q runs a bounded number of times");
    drop(h);

    let mut doc = scode_doc::ShadowDoc::new(scode_proto::DocId::new(1), "a\n");
    let mut vm = scode_vim::VimKeymap::new();
    let t = std::time::Instant::now();
    vm.handle_str(&mut doc, &format!("{HUGE}ox<esc>")).unwrap();
    let lines = doc.text().lines().count();
    assert!(lines <= 10_001, "{lines} lines");
    eprintln!("{HUGE}o: {lines} lines in {:?}", t.elapsed());
    drop(doc);

    let mut h = ed("a\nb\n");
    feed(&mut h, &format!("V{HUGE}>"));
    let first = text(&h);
    assert!(first.lines().next().unwrap().len() <= 401, "{first:?}");
    feed(&mut h, &format!("V{HUGE}<"));
    assert!(text(&h).lines().next().unwrap().len() <= 401);
    drop(h);

    let mut doc = scode_doc::ShadowDoc::new(scode_proto::DocId::new(1), "ab\n");
    let mut vm = scode_vim::VimKeymap::new();
    vm.handle_str(&mut doc, &format!("ylv{HUGE}p")).unwrap();
    assert!(doc.text().len() <= 16 * MIB + 8);
}

#[test]
fn huge_counts_never_hang_or_exhaust_memory() {
    in_limited_child(
        "huge_counts_never_hang_or_exhaust_memory",
        huge_count_bodies,
    );
}

fn recursing_normal_bodies() {
    let mut h = ed("a\nb\nc\n");
    feed(&mut h, ":d<cr>");
    feed(&mut h, ":normal @:<cr>");
    assert_eq!(
        text(&h),
        "b\nc\n",
        ":normal @: runs the last Ex command, then stops"
    );
    assert_eq!(mode(&h), VimMode::Normal);
    feed(&mut h, ":g/^/normal :normal @:\\r<cr>");
    assert!(
        h.vm.last_message().is_none_or(|m| !m.starts_with('E')),
        "{:?}",
        h.vm.last_message()
    );
}
#[test]
fn normal_last_ex_command_does_not_recurse_until_the_process_aborts() {
    in_child(
        "normal_last_ex_command_does_not_recurse_until_the_process_aborts",
        recursing_normal_bodies,
    );
}

#[test]
fn a_counted_macro_stops_when_a_command_fails() {
    let mut h = ed("a\nb\na\nb\n");
    feed(&mut h, "jqa:s/b/X/<cr>jq2@a");
    assert_eq!(
        text(&h),
        "a\nX\na\nb\n",
        "the second run fails its :s and aborts (Vim: a, X, a, b)"
    );
    assert_eq!(cur(&h), (2, 0));
}

#[test]
fn a_macro_register_is_the_register() {
    let mut h = ed("ab\n");
    feed(&mut h, "qaxq");
    assert_eq!(text(&h), "b\n");
    assert_eq!(reg(&h, Some('a')).as_deref(), Some("x"));
    feed(&mut h, "\"ayl");
    assert_eq!(reg(&h, Some('a')).as_deref(), Some("b"));
    feed(&mut h, "@a");
    assert_eq!(
        text(&h),
        "b\n",
        "@a plays the yanked register, not the old recording (Vim: b)"
    );
    feed(&mut h, "\"bx");
    feed(&mut h, "@b");
    assert_eq!(text(&h), "\n");
}

#[test]
fn u_after_dd_leaves_the_next_line_alone() {
    let mut h = ed("a\nb\nc\nd\n");
    feed(&mut h, "jddU");
    assert_eq!(text(&h), "a\nc\nd\n", "Vim: dd then U changes nothing");
    let mut h = ed("a\nb\nc\nd\n");
    feed(&mut h, "jddkddU");
    assert_eq!(text(&h), "c\nd\n", "Vim: c, d");
}

#[test]
fn ignorecase_search_finds_capitals_of_a_non_ascii_first_letter() {
    let re = scode_vim::regex::Regex::with_case("é", None, true).unwrap();
    assert!(
        re.try_is_match_line("École").unwrap(),
        "smartcase ignores case for é"
    );
    let re = scode_vim::regex::Regex::with_case("é", Some(true), true).unwrap();
    assert!(re.try_is_match_line("ÉCOLE").unwrap());
    assert!(!re.try_is_match_line("x").unwrap());
    let mut h = ed("x\nÉcole\n");
    feed(&mut h, "/é<cr>");
    assert_eq!(cur(&h), (1, 0), "{:?}", msg(&h));
}

#[test]
fn reindent_indents_every_line_after_a_bracket() {
    let mut h = ed("if (a) {\nb;\nc;\n}\nd;\n");
    feed(&mut h, "gg=G");
    assert_eq!(text(&h), "if (a) {\n    b;\n    c;\n}\nd;\n");
    let mut h = ed("fn f() {\nif (x) {\ny;\n}\n}\n");
    feed(&mut h, "gg=G");
    assert_eq!(text(&h), "fn f() {\n    if (x) {\n        y;\n    }\n}\n");
}

#[test]
fn write_forms_do_not_become_a_path() {
    let mut h = ed("x");
    let acts = ex(&mut h, "w !cat");
    assert!(
        !acts.iter().any(|a| matches!(a, VimAction::Save { .. })),
        "{acts:?}"
    );
    assert_eq!(
        h.vm.last_message(),
        Some("E: :w !cat cannot pipe the buffer yet")
    );
    let acts = ex(&mut h, "w|q");
    assert!(
        acts.iter().any(|a| matches!(a, VimAction::Quit { .. })),
        "{acts:?}"
    );
    let acts = ex(&mut h, "1w");
    assert!(
        !acts.iter().any(|a| matches!(a, VimAction::Save { .. })),
        "{acts:?}"
    );
    assert_eq!(
        h.vm.last_message(),
        Some("E140: Use ! to write partial buffer")
    );
    let acts = ex(&mut h, "w!");
    assert_eq!(
        acts,
        vec![VimAction::Save {
            path: None,
            force: true
        }]
    );
    let acts = ex(&mut h, "w");
    assert_eq!(
        acts,
        vec![VimAction::Save {
            path: None,
            force: false
        }]
    );
    let acts = ex(&mut h, "w file.txt");
    assert_eq!(
        acts,
        vec![VimAction::Save {
            path: Some("file.txt".into()),
            force: false
        }]
    );
}

#[test]
fn tag_objects_are_exact_far_into_a_non_ascii_file() {
    let mut text = "é\n".repeat(100_000);
    let start = text.len();
    text.push_str("<a><b>x</b></a>\n");
    let mut h = ed(&text);
    at(&mut h, 100_000, 6);
    feed(&mut h, "dit");
    assert_eq!(h.doc.text[start..].to_owned(), "<a><b></b></a>\n");
    feed(&mut h, "u");
    feed(&mut h, "dat");
    assert_eq!(h.doc.text[start..].to_owned(), "<a></a>\n");
    feed(&mut h, "u");
    feed(&mut h, "2dat");
    assert_eq!(h.doc.text[start..].to_owned(), "\n");
}

#[test]
fn block_append_pads_a_short_top_line_to_the_block_edge() {
    let mut h = ed("ab\nabcdef\n");
    feed(&mut h, "<c-v>jllAxy<esc>");
    assert_eq!(text(&h), "ab xy\nabcxydef\n", "Vim: ab xy / abcxydef");
    let mut h = ed("abcdef\nab\nabcdef\n");
    feed(&mut h, "<c-v>jjllAxy<esc>");
    assert_eq!(text(&h), "abcxydef\nab xy\nabcxydef\n");
}

#[test]
fn word_motions_over_a_very_long_line_stay_fast() {
    let line = "word ".repeat(40_000);
    let mut h = ed(&line);
    let t = std::time::Instant::now();
    for _ in 0..100 {
        feed(&mut h, "w");
    }
    feed(&mut h, "0");
    for _ in 0..100 {
        feed(&mut h, "e");
    }
    let dt = t.elapsed();
    eprintln!("200 word motions on a 200,000-char line: {dt:?}");
    assert!(dt < std::time::Duration::from_secs(3), "{dt:?}");
    let h = ed(&line);
    let t = std::time::Instant::now();
    let m = h.vm.search_matches(&h.doc, "word", 0, 0);
    let dt = t.elapsed();
    eprintln!("highlighting 40,000 matches on one line: {dt:?}");
    assert_eq!(m.len(), 40_000);
    assert!(dt < std::time::Duration::from_secs(3), "{dt:?}");
}

#[test]
fn parameter_objects_over_a_long_file_stay_fast() {
    let call = format!("fn f({}) {{}}\n", vec!["x"; 4_000].join(", "));
    let text = format!("{}{call}", "fn g() {}\n".repeat(2_000));
    let (_registry, syntax) = syntax("rust", &text);
    let doc = scode_doc::ShadowDoc::new(scode_proto::DocId::new(1), &text);
    let line = 2_000;
    let t = std::time::Instant::now();
    let r = scode_vim::object_range(
        &syntax,
        &doc,
        Some("a.rs"),
        Pos::new(line, 5),
        SyntaxObj::Parameter,
        true,
        1,
    );
    let dt = t.elapsed();
    eprintln!("object_range(Parameter) over 4,000 parameters in a 2,001-line file: {dt:?}");
    assert_eq!(
        r.map(|(a, b, _)| doc.slice_bytes(a, b)),
        Some("x".to_owned())
    );
    assert!(dt < std::time::Duration::from_secs(3), "{dt:?}");
}

fn syntax(id: &str, text: &str) -> (scode_syntax::Registry, scode_syntax::Document) {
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
    let (pack, _) = scode_syntax::Pack::compile(spec).unwrap();
    let mut registry = scode_syntax::Registry::new();
    registry.register(pack).unwrap();
    let lang = registry.by_name(&format!("{id}-test")).unwrap();
    let doc = scode_syntax::Document::open(&registry, lang, text).unwrap();
    (registry, doc)
}

fn line_matches_all(p: &str, t: &str) -> Vec<(usize, usize)> {
    let chars: Vec<char> = t.chars().collect();
    let re = scode_vim::regex::Regex::with_case(p, None, true).unwrap();
    re.find_all(&chars)
        .unwrap()
        .into_iter()
        .map(|m| (m.start, m.end))
        .collect()
}

#[test]
fn a_star_group_plus_matches_empty_text() {
    assert_eq!(matches("\\(a*\\)\\+", ""), Ok(true));
    assert_eq!(matches("\\(a*\\)\\+", "b"), Ok(true));
    assert_eq!(line_matches_all("\\(a*\\)\\+", "aab"), vec![(0, 2), (3, 3)]);
    assert_eq!(line_matches_all("\\(x\\)\\{3\\}", "x"), vec![]);
}

#[test]
fn unsupported_atoms_do_not_match_as_letters() {
    assert_eq!(
        matches("\\1", "a1b"),
        Err("E65: Illegal back reference".into())
    );
    assert_eq!(
        matches("a\\vb", "ab"),
        Err("E: \\v (very magic) patterns are not supported".into())
    );
    assert_eq!(
        matches("a\\zb", "ab"),
        Err("E71: Invalid character after \\z".into())
    );
    let mut h = ed("a1b\n");
    feed(&mut h, "/\\1<cr>");
    assert_eq!(cur(&h), (0, 0));
    assert_eq!(msg(&h).as_deref(), Some("E65: Illegal back reference"));
}

#[test]
fn zs_and_ze_set_the_match_edges() {
    let mut h = ed("abc\n");
    ex(&mut h, "s/b\\zs/X/");
    assert_eq!(text(&h), "abXc\n");
    ex(&mut h, "u");
    ex(&mut h, "s/\\zsb/X/");
    assert_eq!(text(&h), "aXc\n");
    ex(&mut h, "u");
    ex(&mut h, "s/a\\zeb/X/");
    assert_eq!(text(&h), "Xbc\n");
    ex(&mut h, "u");
    assert_eq!(
        line_matches_all("a\\zsb\\|c", "abc c"),
        vec![(1, 2), (2, 3), (4, 5)]
    );
    assert_eq!(
        line_matches_all("\\(x\\|a\\zsb\\)\\+", "xabc"),
        vec![(2, 3)]
    );
}

#[test]
fn put_after_line_zero_goes_above_the_first_line() {
    let mut h = ed("a\nb\nc\n");
    feed(&mut h, "yy");
    ex(&mut h, "0put");
    assert_eq!(text(&h), "a\na\nb\nc\n", "Vim: a, a, b, c");
    ex(&mut h, "u");
    ex(&mut h, "0pu");
    assert_eq!(text(&h), "a\na\nb\nc\n");
    ex(&mut h, "u");
    ex(&mut h, "put");
    assert_eq!(
        text(&h),
        "a\na\nb\nc\n",
        "without an address, below the cursor line"
    );
}

#[test]
fn insert_ctrl_d_moves_the_cursor_with_the_indent() {
    let mut h = ed("    ab\n");
    feed(&mut h, "A  x<c-d>");
    assert_eq!(text(&h), "ab  x\n");
    assert_eq!(cur(&h), (0, 5), "Insert mode sits past x");
    let mut h = ed("        ab\n");
    feed(&mut h, "i");
    feed(&mut h, "<c-d>");
    assert_eq!(text(&h), "    ab\n");
    assert_eq!(cur(&h), (0, 4), "the cursor sits at the new indent");
}

#[test]
fn ctrl_a_reads_octal_and_hex_like_vim() {
    let cases = [
        ("007\n", "010\n"),
        ("0089\n", "90\n"),
        ("09\n", "10\n"),
        ("-007\n", "-010\n"),
        ("0x0f\n", "0x10\n"),
    ];
    for (before, after) in cases {
        let mut h = ed(before);
        feed(&mut h, "<c-a>");
        assert_eq!(text(&h), after, "Vim: {before:?} + 1 = {after:?}");
    }
}
