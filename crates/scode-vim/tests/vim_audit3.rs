//! Audit v3 regressions (`research/notes/audit-v3-fix-vim.md`): each test was written
//! against the pre-fix code first. Vim results were taken from Vim 9.1.1230 (vim.tiny,
//! `--clean -N -n -s`) with a key script.

mod common;

use common::*;
use scode_vim::VimAction;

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
