//! Audit v3 regressions (`research/notes/audit-v3-fix-vim.md`): each test was written
//! against the pre-fix code first. Vim results were taken from Vim 9.1.1230 (vim.tiny,
//! `--clean -N -n -s`) with a key script.

mod common;

use common::*;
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
