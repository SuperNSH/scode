//! Insert mode: typing with auto-indent and auto-close, and the end of an insert session.
//!
//! Ported from nsvim `crates/editor-core/src/vim/insert.rs` (MIT).
//!
//! SPDX-License-Identifier: MIT

use crate::buf::{Buf, Ctx, replace};
use crate::key::{KeyCode, KeyInput};
use crate::normal::Cmd;
use crate::state::{Edit, Mode, Pos, VimAction, VimKeymap};

use super::engine::{ch, ctrl_ch, set_mark};
use super::normal::Dot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InsKind {
    Plain,
    Below,
    Above,
    Block,
    Replace,
}

#[derive(Clone, Debug)]
pub(crate) struct InsertSession {
    pub kind: InsKind,
    pub count: usize,
    pub keys: Vec<KeyInput>,
    pub dot: Option<Cmd>,
}
use super::operator::shift_lines;

/// Starts recording an insert session: its keys repeat for a count and for `.`.
pub(crate) fn start_session(vm: &mut VimKeymap, kind: InsKind, count: usize, dot: Option<Cmd>) {
    vm.eng.insert = Some(InsertSession {
        kind,
        count: count.clamp(1, crate::state::MAX_REPEAT),
        keys: Vec::new(),
        dot,
    });
    vm.eng.mode = Mode::Insert;
}

/// The position after `text` is inserted at `cur`: one line down per `\n` in it.
pub(crate) fn pos_after(cur: Pos, text: &str) -> Pos {
    match text.rfind('\n') {
        Some(nl) => Pos::new(
            cur.line + text.matches('\n').count(),
            text[nl + 1..].chars().count(),
        ),
        None => Pos::new(cur.line, cur.col + text.chars().count()),
    }
}

pub(crate) fn is_esc(k: &KeyInput) -> bool {
    k.code == KeyCode::Esc || matches!(ctrl_ch(k), Some('[' | 'c'))
}

pub(crate) fn key(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    out: &mut Vec<VimAction>,
    k: KeyInput,
) {
    if is_esc(&k) {
        return;
    }
    if ctrl_ch(&k) == Some('o') && vm.eng.pending.is_empty() {
        vm.eng.one_shot = true;
        vm.eng.mode = Mode::Normal;
        return;
    }
    if vm
        .eng
        .pending
        .first()
        .is_some_and(|p| ctrl_ch(p) == Some('r'))
        && matches!(ch(&k), Some('+' | '*'))
    {
        vm.eng.pending.clear();
        out.push(VimAction::ClipboardRead {
            register: ch(&k).unwrap(),
        });
        return;
    }
    if let Some(s) = &mut vm.eng.insert {
        s.keys.push(k);
    }
    act(vm, buf, edits, k);
}

/// The text a run of Insert-mode keys typed, for the `.` register.
fn typed(keys: &[KeyInput]) -> String {
    let mut out = String::new();
    for k in keys {
        match k.code {
            KeyCode::Char(c) if !k.ctrl && !k.cmd => out.push(c),
            KeyCode::Space if !k.ctrl && !k.cmd => out.push(' '),
            KeyCode::Enter => out.push('\n'),
            KeyCode::Tab => out.push('\t'),
            KeyCode::Backspace => {
                out.pop();
            }
            _ => {}
        }
    }
    out
}

/// One Insert-mode key, without recording it.
pub(crate) fn act(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>, k: KeyInput) {
    if vm
        .eng
        .pending
        .first()
        .is_some_and(|p| ctrl_ch(p) == Some('r'))
    {
        vm.eng.pending.clear();
        if let Some(r) = ch(&k).and_then(|c| vm.reg(Some(c))) {
            insert_text(vm, buf, edits, &r.text);
        }
        return;
    }
    if vm.eng.replace.is_some() && super::replace::act(vm, buf, edits, k) {
        return;
    }
    if super::system::edit(vm, buf, edits, k) {
        return;
    }
    let cur = vm.cursor;
    if let Some(c) = ctrl_ch(&k) {
        match c {
            'w' => delete_word_back(vm, buf, edits),
            'u' => delete_to_line_start(vm, buf, edits),
            'h' => backspace(vm, buf, edits),
            'j' | 'm' => newline(vm, buf, edits),
            'r' => vm.eng.pending.push(k),
            't' | 'd' => {
                let before = buf.line_len(cur.line);
                let n = edits.len();
                shift_lines(vm, buf, edits, cur.line, cur.line, c == 't', 1);
                let col = match edits.get(n) {
                    None => cur.col,
                    Some(e) if c == 'd' => {
                        let ind = e
                            .text
                            .chars()
                            .take_while(|ch| *ch == ' ' || *ch == '\t')
                            .count();
                        cur.col
                            .saturating_sub(before - e.text.chars().count())
                            .max(ind)
                    }
                    Some(e) => cur.col + e.text.chars().count() - before,
                };
                put(vm, Pos::new(cur.line, col));
            }
            _ => {}
        }
        return;
    }
    match k.code {
        KeyCode::Enter => newline(vm, buf, edits),
        KeyCode::Backspace => backspace(vm, buf, edits),
        KeyCode::Delete => delete_fwd(vm, buf, edits),
        KeyCode::Tab if !k.shift => {
            let unit = if vm.opts.spaces {
                let tw = vm.opts.tab_width.max(1);
                " ".repeat(tw - cur.col % tw)
            } else {
                "\t".into()
            };
            insert_text(vm, buf, edits, &unit);
        }
        KeyCode::Left => {
            if cur.col > 0 {
                put(vm, Pos::new(cur.line, cur.col - 1));
            }
        }
        KeyCode::Right => {
            if cur.col < buf.line_len(cur.line) {
                put(vm, Pos::new(cur.line, cur.col + 1));
            }
        }
        KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
            let rows = vm.rows.max(2) - 1;
            let n = if matches!(k.code, KeyCode::PageUp | KeyCode::PageDown) {
                rows
            } else {
                1
            };
            let line = if matches!(k.code, KeyCode::Up | KeyCode::PageUp) {
                cur.line.saturating_sub(n)
            } else {
                (cur.line + n).min(buf.last_line())
            };
            vertical(vm, buf, line);
        }
        KeyCode::Home => put(vm, Pos::new(cur.line, 0)),
        KeyCode::End => {
            let len = buf.line_len(cur.line);
            put(vm, Pos::new(cur.line, len));
            vm.want_col = usize::MAX;
        }
        KeyCode::Char(c) if !k.ctrl && !k.cmd => type_char(vm, buf, edits, c),
        KeyCode::Space if !k.ctrl && !k.cmd => type_char(vm, buf, edits, ' '),
        _ => {}
    }
}

/// Ends the insert session: repeats it for a count, records it for `.`, and returns to Normal.
pub(crate) fn finish(vm: &mut VimKeymap, ctx: &mut Ctx) {
    vm.eng.pending.clear();
    vm.eng.one_shot = false;
    let sess = vm.eng.insert.take();
    if let Some(s) = &sess {
        if s.kind == InsKind::Block {
            let (mut buf, edits, _, _) = ctx.parts();
            super::visual::finish_block_insert(vm, &mut buf, edits);
        } else if s.count > 1 {
            for _ in 1..s.count {
                if matches!(s.kind, InsKind::Below | InsKind::Above) {
                    let (mut buf, edits, _, _) = ctx.parts();
                    open_line(vm, &mut buf, edits, true);
                    drop((buf, edits));
                    ctx.flush(vm);
                }
                for k in &s.keys {
                    let (mut buf, edits, _, _) = ctx.parts();
                    act(vm, &mut buf, edits, *k);
                    drop((buf, edits));
                    ctx.flush(vm);
                }
            }
        }
    }
    ctx.flush(vm);
    let (mut buf, edits, _, _) = ctx.parts();
    let cur = vm.cursor;
    let line = buf.line_to_string(cur.line);
    let mut col = cur.col;
    let mut removed_at_end = false;
    if !line.is_empty() && line.trim().is_empty() && col == line.chars().count() {
        let a = buf.idx(Pos::new(cur.line, 0));
        replace(edits, a, a + line.len(), "");
        removed_at_end = a + line.len() >= buf.len_bytes() && a > 0;
        col = 0;
    }
    let p = Pos::new(cur.line, col);
    if removed_at_end {
        let count = buf.line_count().saturating_sub(1);
        let last = count.saturating_sub(1);
        if last < p.line {
            replace(edits, buf.len_bytes(), buf.len_bytes(), "\n");
        }
    } else {
        ensure_line(&mut buf, edits, p.line);
    }
    drop((buf, edits));
    ctx.flush(vm);
    let mut buf = ctx.buf();
    set_mark(vm, &mut buf, '^', p);
    let end = buf.clamp(Pos::new(p.line, p.col.saturating_sub(1)), false);
    drop(buf);
    if let Some(s) = &sess {
        if let Some(cmd) = &s.dot {
            vm.eng.dot = Some(Dot {
                cmd: cmd.clone(),
                keys: s.keys.clone(),
            });
        }
        let text = typed(&s.keys);
        if !text.is_empty() {
            vm.regs.inserted = crate::state::Reg {
                text,
                linewise: false,
            };
        }
    }
    vm.eng.replace = None;
    vm.eng.mode = Mode::Normal;
    let p = end;
    vm.cursor = p;
    vm.want_col = p.col;
}

/// Sets the cursor without clamping it to a char, as Insert mode may sit past the end. A line
/// after the last one is made first.
pub(crate) fn put(vm: &mut VimKeymap, p: Pos) {
    vm.cursor = p;
    vm.want_col = p.col;
}

/// Appends line ends until `line` exists once the edit already pushed to `edits` lands:
/// the text's final `\n` ends a line rather than starting one, so an empty last line needs
/// a `\n` of its own. `at` and `text` are that edit.
pub(crate) fn ensure_line_after(
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    at: usize,
    text: &str,
    line: usize,
) {
    let nl = text.matches('\n').count();
    let ends_nl = if at < buf.len_bytes() || text.is_empty() {
        buf.ends_with_nl()
    } else {
        text.ends_with('\n')
    };
    let rope = buf.rope_lines() + nl;
    let count =
        crate::doc::vim_line_count(rope, usize::MAX, if ends_nl { Some('\n') } else { None });
    let last = count - 1;
    if last >= line {
        return;
    }
    let mut newlines = line - last;
    if !ends_nl {
        newlines += 1;
    }
    let len = buf.len_bytes();
    replace(edits, len, len, &"\n".repeat(newlines));
}

/// Appends line ends until `line` exists in the text as it is.
pub(crate) fn ensure_line(buf: &mut Buf, edits: &mut Vec<Edit>, line: usize) {
    ensure_line_after(buf, edits, buf.len_bytes(), "", line);
}

fn vertical(vm: &mut VimKeymap, buf: &mut Buf, line: usize) {
    let want = vm.want_col;
    let len = buf.line_len(line);
    let col = if want == usize::MAX {
        len
    } else {
        want.min(len)
    };
    vm.cursor = Pos::new(line, col);
}

/// Inserts `text` at the cursor and moves the cursor past it.
pub(crate) fn insert_text(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>, text: &str) {
    if text.is_empty() {
        return;
    }
    let cur = vm.cursor;
    let at = buf.idx(cur);
    replace(edits, at, at, text);
    put(vm, pos_after(cur, text));
}

fn closer(c: char) -> Option<char> {
    Some(match c {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '"' => '"',
        '\'' => '\'',
        '`' => '`',
        _ => return None,
    })
}

/// Types `c`, closing brackets and quotes when `autoclose` is on.
pub(crate) fn type_char(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>, c: char) {
    let cur = vm.cursor;
    let next = buf.char_at(cur);
    let prev = if cur.col > 0 {
        buf.char_at(Pos::new(cur.line, cur.col - 1))
    } else {
        None
    };
    if vm.opts.autoclose {
        let quote = matches!(c, '"' | '\'' | '`');
        if (matches!(c, ')' | ']' | '}') || quote) && next == Some(c) {
            put(vm, Pos::new(cur.line, cur.col + 1));
            return;
        }
        let next_ok = next.is_none_or(|n| n.is_whitespace() || ")]},;:".contains(n));
        if let Some(close) = closer(c).filter(|_| next_ok) {
            let prev_ok = !quote
                || prev.is_none_or(|p| {
                    !(p.is_alphanumeric()
                        || p == '_'
                        || p == c
                        || (c == '\'' && (p == '&' || p == '<')))
                });
            if prev_ok {
                let at = buf.idx(cur);
                replace(edits, at, at, &format!("{c}{close}"));
                put(vm, Pos::new(cur.line, cur.col + 1));
                return;
            }
        }
    }
    insert_text(vm, buf, edits, &c.to_string());
}

/// Enter: splits the line and keeps its indent, one level more after an opening bracket.
pub(crate) fn newline(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>) {
    let cur = vm.cursor;
    let line = buf.line_to_string(cur.line);
    let chars: Vec<char> = line.chars().collect();
    let col = cur.col.min(chars.len());
    let before: String = chars[..col].iter().collect();
    let indent: String = before
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    let trimmed = before.trim_end();
    let py = vm
        .path
        .as_ref()
        .and_then(|p| p.rsplit_once('.'))
        .is_some_and(|(_, e)| e == "py");
    let opener = trimmed
        .chars()
        .last()
        .filter(|c| matches!(c, '{' | '(' | '[') || (py && *c == ':'));
    let unit = vm.indent_unit();
    let line_start = buf.line_start(cur.line);
    let mut at = buf.idx(Pos::new(cur.line, col));
    if !before.is_empty() && before.trim().is_empty() {
        replace(edits, line_start, at, "");
        at = line_start;
    }
    let extra = if opener.is_some() { unit.as_str() } else { "" };
    let closes = opener
        .and_then(closer)
        .is_some_and(|close| chars.get(col) == Some(&close));
    let text = if closes {
        format!("\n{indent}{extra}\n{indent}")
    } else {
        format!("\n{indent}{extra}")
    };
    replace(edits, at, at, &text);
    put(
        vm,
        Pos::new(cur.line + 1, indent.chars().count() + extra.chars().count()),
    );
    ensure_line_after(buf, edits, at, &text, cur.line + 1);
}

/// `Ctrl-u`: deletes to the first non-blank, then to the line start.
pub(crate) fn delete_to_line_start(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>) {
    let cur = vm.cursor;
    let fnb = buf.first_non_blank(cur.line);
    let to = if cur.col > fnb { fnb } else { 0 };
    remove_back(vm, buf, edits, cur.col - to);
}

pub(crate) fn remove_back(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>, n: usize) {
    if n == 0 {
        return;
    }
    let cur = vm.cursor;
    let at = buf.idx(cur);
    let from = buf.idx(Pos::new(cur.line, cur.col - n));
    replace(edits, from, at, "");
    put(vm, Pos::new(cur.line, cur.col - n));
}

/// Backspace: joins lines at column 0, deletes a bracket pair, and steps back one indent level
/// over leading spaces.
pub(crate) fn backspace(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>) {
    let cur = vm.cursor;
    if cur.col == 0 {
        if cur.line == 0 {
            return;
        }
        let prev = buf.line_len(cur.line - 1);
        let at = buf.idx(cur);
        replace(edits, at - 1, at, "");
        put(vm, Pos::new(cur.line - 1, prev));
        return;
    }
    let chars: Vec<char> = buf.line(cur.line).chars().collect();
    let col = cur.col.min(chars.len());
    if col == 0 {
        put(vm, Pos::new(cur.line, 0));
        return;
    }
    if vm.opts.autoclose && col < chars.len() && closer(chars[col - 1]) == Some(chars[col]) {
        let from = buf.idx(Pos::new(cur.line, col - 1));
        let to = buf.idx(Pos::new(cur.line, col + 1));
        replace(edits, from, to, "");
        put(vm, Pos::new(cur.line, col - 1));
        return;
    }
    if vm.opts.spaces && chars[..col].iter().all(|c| *c == ' ') {
        let tw = vm.opts.tab_width.max(1);
        let n = (col - 1) % tw + 1;
        remove_back(vm, buf, edits, n);
        return;
    }
    remove_back(vm, buf, edits, 1);
}

/// Delete: removes the char under the cursor, or joins the next line at the end.
pub(crate) fn delete_fwd(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>) {
    let cur = vm.cursor;
    let at = buf.idx(cur);
    if at < buf.len_bytes() {
        let n = buf.char_idx(at).map_or(1, |c| c.len_utf8());
        replace(edits, at, at + n, "");
        put(vm, cur);
    }
}

/// Ctrl-w: deletes the word before the cursor, or the line break at column 0.
pub(crate) fn delete_word_back(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>) {
    let cur = vm.cursor;
    if cur.col == 0 {
        backspace(vm, buf, edits);
        return;
    }
    let chars: Vec<char> = buf.line(cur.line).chars().collect();
    let mut i = cur.col.min(chars.len());
    while i > 0 && (chars[i - 1] == ' ' || chars[i - 1] == '\t') {
        i -= 1;
    }
    if i > 0 {
        let k = super::motion::char_cls(chars[i - 1], false);
        while i > 0 && super::motion::char_cls(chars[i - 1], false) == k {
            i -= 1;
        }
    }
    remove_back(vm, buf, edits, cur.col.min(chars.len()) - i);
}

/// Opens a line below or above the cursor's line with its indent, and puts the cursor there.
pub(crate) fn open_line(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>, below: bool) {
    let cur = vm.cursor;
    let line = buf.line_to_string(cur.line);
    let mut indent = buf.indent_of(cur.line);
    if below && line.trim_end().ends_with(['{', '(', '[']) {
        indent.push_str(&vm.indent_unit());
    }
    let n = indent.chars().count();
    if below {
        let eol = buf.line_len(cur.line);
        let at = buf.idx(Pos::new(cur.line, eol));
        let text = format!("\n{indent}");
        replace(edits, at, at, &text);
        put(vm, Pos::new(cur.line + 1, n));
        ensure_line_after(buf, edits, at, &text, cur.line + 1);
    } else {
        let at = buf.idx(Pos::new(cur.line, 0));
        replace(edits, at, at, &format!("{indent}\n"));
        put(vm, Pos::new(cur.line, n));
    }
}
