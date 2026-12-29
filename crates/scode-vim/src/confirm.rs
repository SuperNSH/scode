//! `:s///c`: asks about each match in turn. `y` replaces it, `n` skips it, `a` replaces it and
//! every one after, `l` replaces it and stops, `q` or Esc stops. Ctrl-e and Ctrl-y scroll.
//! The match being asked about is selected. Each replacement is its own undo unit.
//!
//! Ported from nsvim `crates/editor-core/src/vim/confirm.rs` (MIT).
//!
//! SPDX-License-Identifier: MIT

use crate::buf::{Buf, Ctx, replace};
use crate::key::{KeyCode, KeyInput};
use crate::regex::Regex;
use crate::state::{Mode, Pos, VimKeymap, VisualKind};

use super::engine::{ch, ctrl_ch, set_cur};

#[derive(Clone, Debug)]
pub(crate) struct Confirm {
    re: Regex,
    rep: String,
    global: bool,
    /// The line of the match being asked about, and its char columns.
    line: usize,
    m: (usize, usize),
    /// The range's last line. Replacements that add lines move it down.
    last: usize,
    subs: usize,
    lines: usize,
    last_sub_line: Option<usize>,
}

/// Starts asking at the first match on lines `first..=last`. False when there is none.
pub(crate) fn start(
    vm: &mut VimKeymap,
    ctx: &mut Ctx,
    re: Regex,
    rep: String,
    global: bool,
    first: usize,
    last: usize,
) -> bool {
    let mut buf = ctx.buf();
    let Some((line, m)) = find(&mut buf, &re, first, 0, last) else {
        return false;
    };
    drop(buf);
    vm.eng.confirm = Some(Confirm {
        re,
        rep,
        global,
        line,
        m,
        last,
        subs: 0,
        lines: 0,
        last_sub_line: None,
    });
    show(vm);
    true
}

/// The first match at or after column `col` of `line`, on lines up to `last`.
fn find(
    buf: &mut Buf,
    re: &Regex,
    line: usize,
    col: usize,
    last: usize,
) -> Option<(usize, (usize, usize))> {
    for l in line..=last.min(buf.last_line()) {
        let text = buf.line_to_string(l);
        if !re.may_start(&text) {
            continue;
        }
        let chars: Vec<char> = text.chars().collect();
        let from = if l == line { col } else { 0 };
        if from > chars.len() {
            continue;
        }
        if let Ok(Some(m)) = re.find_at(&chars, from) {
            return Some((l, (m.start, m.end)));
        }
    }
    None
}

/// Selects the match and puts the question on the command line.
fn show(vm: &mut VimKeymap) {
    let Some(st) = &vm.eng.confirm else { return };
    let (line, (s, e), rep) = (st.line, st.m, st.rep.clone());
    vm.eng.mode = Mode::Visual(VisualKind::Char);
    vm.anchor = Some(Pos::new(line, s));
    vm.cursor = Pos::new(line, e.max(s + 1) - 1);
    vm.want_col = vm.cursor.col;
    vm.message(format!("replace with {rep} (y/n/a/q/l)"));
}

pub(crate) fn key(vm: &mut VimKeymap, ctx: &mut Ctx, k: KeyInput) {
    if k.code == KeyCode::Esc || matches!(ctrl_ch(&k), Some('[' | 'c')) {
        finish(vm, ctx);
        return;
    }
    match ctrl_ch(&k) {
        Some('e') => {
            let mut buf = ctx.buf();
            super::engine::scroll_by(vm, &mut buf, 1);
            drop(buf);
            vm.eng.keep_view = true;
            return;
        }
        Some('y') => {
            let mut buf = ctx.buf();
            super::engine::scroll_by(vm, &mut buf, -1);
            drop(buf);
            vm.eng.keep_view = true;
            return;
        }
        _ => {}
    }
    match ch(&k) {
        Some('y') => {
            let (l, c) = replace_one(vm, ctx);
            advance(vm, ctx, l, c);
        }
        Some('l') => {
            replace_one(vm, ctx);
            finish(vm, ctx);
        }
        Some('n') => {
            let Some(st) = &vm.eng.confirm else { return };
            let (l, (s, e)) = (st.line, st.m);
            advance(vm, ctx, l, if e > s { e } else { e + 1 });
        }
        Some('a') => loop {
            let (l, c) = replace_one(vm, ctx);
            if !advance(vm, ctx, l, c) {
                break;
            }
        },
        Some('q') => finish(vm, ctx),
        _ => {}
    }
}

/// Replaces the match asked about. Returns where the search goes on: the line and column
/// after the new text.
fn replace_one(vm: &mut VimKeymap, ctx: &mut Ctx) -> (usize, usize) {
    let Some(st) = vm.eng.confirm.clone() else {
        return (0, 0);
    };
    let (mut buf, edits, _, _) = ctx.parts();
    let text = buf.line_to_string(st.line);
    let chars: Vec<char> = text.chars().collect();
    let Some(m) = st
        .re
        .find_at(&chars, st.m.0)
        .ok()
        .flatten()
        .filter(|m| m.start == st.m.0)
    else {
        drop((buf, edits));
        return (st.line, st.m.1 + 1);
    };
    let new = super::ex::expand(&st.rep, &chars, &m);
    vm.anchor = None;
    let a = buf.idx(Pos::new(st.line, m.start));
    let b = buf.idx(Pos::new(st.line, m.end));
    replace(edits, a, b, &new);
    drop((buf, edits));
    ctx.flush(vm);
    let added = new.matches('\n').count();
    let (line, col) = match new.rsplit_once('\n') {
        Some((_, tail)) => (st.line + added, tail.chars().count()),
        None => (st.line, m.start + new.chars().count()),
    };
    let empty = m.start == m.end;
    if let Some(c) = &mut vm.eng.confirm {
        c.subs += 1;
        if c.last_sub_line != Some(st.line) {
            c.lines += 1;
        }
        c.last_sub_line = Some(line);
        c.last += added;
    }
    (line, if empty { col + 1 } else { col })
}

/// Moves to the next match after `line`:`col` (the next line without the `g` flag). False when
/// there is none, and the session ends.
fn advance(vm: &mut VimKeymap, ctx: &mut Ctx, line: usize, col: usize) -> bool {
    let Some(st) = vm.eng.confirm.clone() else {
        return false;
    };
    let next = {
        let mut buf = ctx.buf();
        if st.global {
            find(&mut buf, &st.re, line, col, st.last)
        } else {
            find(&mut buf, &st.re, line + 1, 0, st.last)
        }
    };
    match next {
        Some((l, m)) => {
            if let Some(c) = &mut vm.eng.confirm {
                c.line = l;
                c.m = m;
            }
            show(vm);
            true
        }
        None => {
            finish(vm, ctx);
            false
        }
    }
}

/// Ends the session, with Vim's count on the command line.
fn finish(vm: &mut VimKeymap, ctx: &mut Ctx) {
    let Some(st) = vm.eng.confirm.take() else {
        return;
    };
    vm.eng.mode = Mode::Normal;
    vm.anchor = None;
    let mut buf = ctx.buf();
    let _ = &mut buf;
    drop(buf);
    ctx.flush(vm);
    let mut buf = ctx.buf();
    if let Some(l) = st.last_sub_line {
        let l = l.min(buf.last_line());
        let col = buf.first_non_blank(l);
        set_cur(vm, &mut buf, Pos::new(l, col));
    }
    if st.subs == 0 {
        vm.msg = None;
    } else {
        let s = |n: usize| if n == 1 { "" } else { "s" };
        vm.message(format!(
            "{} substitution{} on {} line{}",
            st.subs,
            s(st.subs),
            st.lines,
            s(st.lines)
        ));
    }
}
