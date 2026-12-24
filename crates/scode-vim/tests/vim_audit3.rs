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
