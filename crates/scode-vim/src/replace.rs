//! Replace mode (`R`): typed chars overwrite the text, and Backspace brings back what they
//! covered.
//!
//! Ported from nsvim `crates/editor-core/src/vim/replace.rs` (MIT).
//!
//! SPDX-License-Identifier: MIT

use crate::buf::{Buf, replace};
use crate::key::{KeyCode, KeyInput};
use crate::state::{Edit, Pos, VimKeymap};

use super::insert::{self, InsKind};
use super::normal::Cmd;

/// What one typed key did, so Backspace can put it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Covered {
    /// It overwrote this char.
    Char(char),
    /// It was typed past the line's end.
    Appended,
    /// It split the line.
    Newline,
}

/// Starts Replace mode at the cursor, `count` times over.
pub(crate) fn start(vm: &mut VimKeymap, count: usize, cmd: Cmd) {
    insert::start_session(vm, InsKind::Replace, count, Some(cmd));
    vm.eng.replace = Some(Vec::new());
}

/// One key in Replace mode. False leaves it to Insert mode (moves and Ctrl keys), which also
/// forgets what Backspace could bring back, as in Vim.
pub(crate) fn act(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>, k: KeyInput) -> bool {
    if k.ctrl || k.cmd {
        return false;
    }
    match k.code {
        KeyCode::Char(c) => overtype(vm, buf, edits, c),
        KeyCode::Space => overtype(vm, buf, edits, ' '),
        KeyCode::Tab => {
            let unit = if vm.opts.spaces {
                " ".repeat(vm.opts.tab_width.max(1))
            } else {
                "\t".into()
            };
            for c in unit.chars() {
                overtype(vm, buf, edits, c);
            }
        }
        KeyCode::Enter => split(vm, buf, edits),
        KeyCode::Backspace => back(vm, buf, edits),
        _ => {
            if let Some(r) = &mut vm.eng.replace {
                r.clear();
            }
            return false;
        }
    }
    true
}

fn push(vm: &mut VimKeymap, c: Covered) {
    if let Some(r) = &mut vm.eng.replace {
        r.push(c);
    }
}

fn overtype(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>, c: char) {
    let cur = vm.cursor;
    let len = buf.line_len(cur.line);
    let at = buf.idx(cur);
    if cur.col < len {
        let old = buf.char_at(cur).unwrap_or(' ');
        let end = at + old.len_utf8();
        replace(edits, at, end, &c.to_string());
        push(vm, Covered::Char(old));
    } else {
        replace(edits, at, at, &c.to_string());
        push(vm, Covered::Appended);
    }
    insert::put(vm, Pos::new(cur.line, cur.col + 1));
}

fn split(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>) {
    let cur = vm.cursor;
    let at = buf.idx(cur);
    replace(edits, at, at, "\n");
    push(vm, Covered::Newline);
    insert::put(vm, Pos::new(cur.line + 1, 0));
}

/// Backspace: undoes the last overwrite. Before the first one it only moves left.
fn back(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>) {
    let cur = vm.cursor;
    let top = vm.eng.replace.as_mut().and_then(|r| r.pop());
    let Some(top) = top else {
        if cur.col > 0 {
            insert::put(vm, Pos::new(cur.line, cur.col - 1));
        }
        return;
    };
    let at = buf.idx(cur);
    match top {
        Covered::Char(old) if cur.col > 0 => {
            let from = buf.idx(Pos::new(cur.line, cur.col - 1));
            replace(edits, from, at, &old.to_string());
            insert::put(vm, Pos::new(cur.line, cur.col - 1));
        }
        Covered::Appended if cur.col > 0 => {
            let from = buf.idx(Pos::new(cur.line, cur.col - 1));
            replace(edits, from, at, "");
            insert::put(vm, Pos::new(cur.line, cur.col - 1));
        }
        Covered::Newline if cur.line > 0 && cur.col == 0 => {
            let prev = buf.line_len(cur.line - 1);
            replace(edits, at - 1, at, "");
            insert::put(vm, Pos::new(cur.line - 1, prev));
        }
        _ => {}
    }
}
