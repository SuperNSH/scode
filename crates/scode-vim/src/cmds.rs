//! Normal-mode commands that stand alone: macros, Ctrl-a and Ctrl-x, scrolling, the jump
//! list, `gf`, `U` and `gn`.
//!
//! Ported from nsvim `crates/editor-core/src/vim/cmds.rs` (MIT).
//!
//! SPDX-License-Identifier: MIT

use crate::buf::{Buf, Ctx};
use crate::key::{KeyCode, KeyInput};
use crate::state::{Mode, Pos, Reg, VimKeymap, VisualKind};

use super::engine::{ULINE, ch, push_jump, set_cur};
use super::normal::Scroll;
use super::operator as ops;
use crate::buf::replace;

pub(crate) fn stop_record(vm: &mut VimKeymap) {
    let Some(reg) = vm.eng.recording.take() else {
        return;
    };
    let mut keys = std::mem::take(&mut vm.eng.rec_keys);
    keys.pop();
    let lower = reg.to_ascii_lowercase();
    let entry = vm.eng.macros.entry(lower).or_default();
    let text = if reg.is_ascii_uppercase() {
        entry.extend(keys);
        macro_text(entry)
    } else {
        *entry = keys;
        macro_text(entry)
    };
    vm.regs.named.insert(
        lower,
        Reg {
            text,
            linewise: false,
        },
    );
    vm.msg = None;
}

/// The chars a recorded macro types, as a register's text.
fn macro_text(keys: &[KeyInput]) -> String {
    keys.iter()
        .filter_map(|k| ch(k).or((k.code == KeyCode::Enter).then_some('\n')))
        .collect()
}

/// Whether a command failed: a new error message since `before`.
fn failed(vm: &VimKeymap, before: &Option<crate::state::Msg>) -> bool {
    vm.msg != *before && vm.msg.as_ref().is_some_and(|m| m.error)
}

pub(crate) fn play(vm: &mut VimKeymap, ctx: &mut Ctx, reg: char, n: usize) {
    let n = n.clamp(1, crate::state::MAX_REPEAT);
    if vm.eng.replaying > 20 {
        return;
    }
    if reg == ':' {
        if let Some(line) = vm.eng.last_ex.clone() {
            for _ in 0..n {
                let before = vm.msg.clone();
                super::ex::run_ex(vm, ctx, &line);
                if failed(vm, &before) {
                    break;
                }
            }
        }
        return;
    }
    let reg = if reg == '@' {
        match vm.eng.last_macro {
            Some(r) => r,
            None => return,
        }
    } else {
        reg.to_ascii_lowercase()
    };
    let keys = match vm.eng.macros.get(&reg) {
        // why: a register is its macro in Vim; a yank into it replaces the recording.
        Some(k) if vm.reg(Some(reg)).is_none_or(|r| r.text == macro_text(k)) => k.clone(),
        _ => match vm.reg(Some(reg)) {
            Some(r) => r
                .text
                .chars()
                .map(|c| {
                    if c == '\n' {
                        KeyInput::plain(KeyCode::Enter)
                    } else {
                        KeyInput::ch(c)
                    }
                })
                .collect(),
            None => return,
        },
    };
    vm.eng.last_macro = Some(reg);
    vm.eng.replaying += 1;
    'outer: for _ in 0..n {
        for k in &keys {
            let before = vm.msg.clone();
            super::engine::dispatch(vm, ctx, *k);
            ctx.flush(vm);
            if failed(vm, &before) {
                break 'outer;
            }
        }
    }
    vm.eng.replaying -= 1;
}

/// Ctrl-a and Ctrl-x: adds `delta` to the number at or after the cursor.
pub(crate) fn incr(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    edits: &mut Vec<crate::state::Edit>,
    delta: i64,
) -> Option<()> {
    let cur = vm.cursor;
    let line: Vec<char> = buf.line(cur.line).chars().collect();
    let len = line.len();
    let mut i = cur.col;
    if i >= len {
        return None;
    }
    if line[i].is_ascii_digit() {
        while i > 0 && line[i - 1].is_ascii_digit() {
            i -= 1;
        }
    } else {
        while i < len && !line[i].is_ascii_digit() {
            i += 1;
        }
        if i >= len {
            return None;
        }
    }
    let mut s = i;
    let mut e = i;
    while e < len && line[e].is_ascii_digit() {
        e += 1;
    }
    if line[s] == '0'
        && e == s + 1
        && matches!(line.get(s + 1), Some('x' | 'X'))
        && line.get(s + 2).is_some_and(|c| c.is_ascii_hexdigit())
    {
        e = s + 2;
        while e < len && line[e].is_ascii_hexdigit() {
            e += 1;
        }
    }
    if s > 0 && line[s - 1] == '-' {
        s -= 1;
    }
    let text: String = line[s..e].iter().collect();
    let new = incr_text(&text, delta)?;
    let a = buf.idx(Pos::new(cur.line, s));
    let b = buf.idx(Pos::new(cur.line, e));
    replace(edits, a, b, &new);
    set_cur(vm, buf, Pos::new(cur.line, s + new.chars().count() - 1));
    Some(())
}

/// `text` (a signed integer) plus `delta`, in Vim's formats: `0x` hex, a leading `0` of
/// octal digits octal, else decimal (leading zeros dropped). `None` when it overflows.
fn incr_text(text: &str, delta: i64) -> Option<String> {
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    if digits.len() > 2
        && (digits.starts_with("0x") || digits.starts_with("0X"))
        && digits[2..].chars().all(|c| c.is_ascii_hexdigit())
    {
        let n = i64::from_str_radix(&digits[2..], 16).ok()?;
        return Some(format!(
            "{sign}{}{:x}",
            &digits[..2],
            n.saturating_add(delta).unsigned_abs()
        ));
    }
    if digits.len() > 1
        && digits.starts_with('0')
        && digits.chars().all(|c| ('0'..='7').contains(&c))
    {
        let n = i64::from_str_radix(digits, 8).ok()?;
        let body = format!("{:o}", n.saturating_add(delta).unsigned_abs());
        return Some(format!(
            "{sign}{body:0>width$}",
            width = digits.len().max(body.len())
        ));
    }
    let n = text.parse::<i64>().ok()?;
    Some(n.saturating_add(delta).to_string())
}

pub(crate) fn scroll(vm: &mut VimKeymap, ctx: &mut Ctx, s: Scroll, count: Option<usize>) {
    let mut buf = ctx.buf();
    let rows = vm.rows.max(1);
    let so = vm.opts.scrolloff.min(rows.saturating_sub(1) / 2);
    let cur = vm.cursor;
    let last = buf.last_line();
    let n = count.unwrap_or(1).max(1);
    let move_cursor = |vm: &mut VimKeymap, buf: &mut Buf, line: usize| {
        let want = vm.want_col;
        let len = buf.line_len(line);
        let col = if want == usize::MAX {
            len.saturating_sub(1)
        } else {
            want.min(len.saturating_sub(1))
        };
        vm.cursor = Pos::new(line, col);
    };
    match s {
        Scroll::HalfDown | Scroll::HalfUp => {
            let amt = count.unwrap_or((rows / 2).max(1));
            let down = s == Scroll::HalfDown;
            if (down && cur.line >= last) || (!down && cur.line == 0) {
                return;
            }
            let top = vm.top;
            vm.top = if down {
                (top + amt).min(last.saturating_sub(rows.saturating_sub(1)).max(top))
            } else {
                top.saturating_sub(amt)
            };
            let line = if down {
                (cur.line + amt).min(last)
            } else {
                cur.line.saturating_sub(amt)
            };
            move_cursor(vm, &mut buf, line);
        }
        Scroll::PageDown | Scroll::PageUp => {
            let amt = (rows.saturating_sub(2).max(1) * n) as isize;
            super::engine::scroll_by(vm, &mut buf, if s == Scroll::PageDown { amt } else { -amt });
        }
        Scroll::LineDown => super::engine::scroll_by(vm, &mut buf, n as isize),
        Scroll::LineUp => super::engine::scroll_by(vm, &mut buf, -(n as isize)),
        Scroll::Center | Scroll::Top | Scroll::Bottom => {
            let line = count
                .map(|c| c.saturating_sub(1).min(last))
                .unwrap_or(cur.line);
            if count.is_some() {
                let col = buf.first_non_blank(line);
                set_cur(vm, &mut buf, Pos::new(line, col));
            }
            vm.top = match s {
                Scroll::Center => line.saturating_sub(rows / 2),
                Scroll::Top => line.saturating_sub(so),
                _ => (line + so + 1).saturating_sub(rows),
            };
        }
    }
}

/// Ctrl-o and Ctrl-i: older and newer places on the jump list.
pub(crate) fn jump(vm: &mut VimKeymap, ctx: &mut Ctx, by: isize) {
    let mut buf = ctx.buf();
    let cur = vm.cursor;
    if by < 0 && vm.eng.jump_idx >= vm.eng.jumps.len() {
        push_jump(vm, &mut buf, cur);
        vm.eng.jump_idx = vm.eng.jumps.len().saturating_sub(1);
    }
    let len = vm.eng.jumps.len() as isize;
    let to = (vm.eng.jump_idx as isize + by).clamp(0, (len - 1).max(0));
    if len == 0 || to as usize == vm.eng.jump_idx {
        return;
    }
    vm.eng.jump_idx = to as usize;
    let p = vm.eng.jumps[to as usize];
    set_cur(vm, &mut buf, p);
}

/// Chars Vim's `isfname` allows in a file name.
fn fname_char(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(
            c,
            '/' | '.' | '-' | '_' | '+' | ',' | '#' | '$' | '%' | '~' | '=' | '@' | ':' | '\\'
        )
}

/// `gf`: the file named under the cursor, for the app to resolve.
pub(crate) fn goto_file(vm: &mut VimKeymap, ctx: &mut Ctx) {
    let mut buf = ctx.buf();
    let cur = vm.cursor;
    let line: Vec<char> = buf.line(cur.line).chars().collect();
    let mut s = cur.col.min(line.len());
    while s < line.len() && !fname_char(line[s]) {
        s += 1;
    }
    if s >= line.len() {
        vm.error("E446: No file name under cursor");
        return;
    }
    while s > 0 && fname_char(line[s - 1]) {
        s -= 1;
    }
    let mut e = s;
    while e < line.len() && fname_char(line[e]) {
        e += 1;
    }
    while e > s && matches!(line[e - 1], '.' | ',' | ':') {
        e -= 1;
    }
    let name: String = line[s..e].iter().collect();
    if name.is_empty() {
        vm.error("E446: No file name under cursor");
        return;
    }
    let pos = Pos::new(cur.line, s);
    drop(buf);
    ctx.push(crate::state::VimAction::GotoFile(pos));
    let _ = name;
}

/// Before a change: remembers the cursor's line as it is, for `U`, unless the last change was
/// on this line too.
pub(crate) fn note_line(vm: &mut VimKeymap, buf: &mut Buf) {
    let cur = vm.cursor;
    let same = vm.eng.uline.is_some()
        && vm
            .eng
            .marks
            .get(&ULINE)
            .is_some_and(|&b| buf.pos(b).line == cur.line);
    if !same {
        let text = buf.line_to_string(cur.line);
        vm.eng.marks.insert(ULINE, buf.idx(Pos::new(cur.line, 0)));
        vm.eng.uline = Some(text);
    }
}

/// `U`: puts the last changed line back as it was before its changes. It is a change itself,
/// so `u` undoes it and `U` again brings the changes back.
pub(crate) fn line_undo(vm: &mut VimKeymap, ctx: &mut Ctx) {
    let Some(orig) = vm.eng.uline.clone() else {
        return;
    };
    let Some(&b) = vm.eng.marks.get(&ULINE) else {
        return;
    };
    let (mut buf, edits, _, _) = ctx.parts();
    let p = buf.pos(b);
    let now = buf.line_to_string(p.line);
    if now == orig {
        return;
    }
    ops::replace_line_text(&mut buf, edits, p.line, p.line, &[orig]);
    set_cur(vm, &mut buf, Pos::new(p.line, 0));
    vm.eng.uline = Some(now);
}

/// `gn` and `gN`: selects the search match under or after (before) the cursor.
pub(crate) fn select_match(vm: &mut VimKeymap, ctx: &mut Ctx, forward: bool) {
    let (mut buf, _, out, _) = ctx.parts();
    let Some((a, b)) = super::search::match_here(vm, &mut buf, forward, out) else {
        return;
    };
    let pa = buf.pos(a);
    let pb = buf.pos(b.max(a + 1) - 1);
    let (anchor, cursor) = if forward { (pa, pb) } else { (pb, pa) };
    vm.eng.mode = Mode::Visual(VisualKind::Char);
    vm.anchor = Some(anchor);
    vm.cursor = cursor;
    vm.want_col = cursor.col;
}
