//! The Insert mode editing keys of the system's text fields, off macOS: Control acts on a
//! word (`Ctrl Backspace`, `Ctrl Delete`, `Ctrl ←`, `Ctrl →`) and on the file (`Ctrl Home`,
//! `Ctrl End`). On macOS those are Option and Command keys the app binds itself.
//!
//! Ported from nsvim `crates/editor-core/src/vim/system.rs` (MIT), macOS chords cut.
//!
//! SPDX-License-Identifier: MIT

use crate::buf::{Buf, replace};
use crate::insert;
use crate::key::{KeyCode, KeyInput};
use crate::state::{Edit, Pos, VimKeymap};

fn word_left(chars: &[char], col: usize) -> usize {
    let mut i = col.min(chars.len());
    let cls = |c: char| crate::motion::char_cls(c, false);
    while i > 0 && cls(chars[i - 1]) == 0 {
        i -= 1;
    }
    if i > 0 {
        let k = cls(chars[i - 1]);
        while i > 0 && cls(chars[i - 1]) == k {
            i -= 1;
        }
    }
    i
}

fn word_right(chars: &[char], col: usize) -> usize {
    let mut i = col.min(chars.len());
    let cls = |c: char| crate::motion::char_cls(c, false);
    if i < chars.len() && cls(chars[i]) != 0 {
        let k = cls(chars[i]);
        while i < chars.len() && cls(chars[i]) == k {
            i += 1;
        }
    } else {
        i += 1;
    }
    let mut j = i;
    while j < chars.len() && cls(chars[j]) == 0 {
        j += 1;
    }
    if j < chars.len() {
        i = j;
    }
    i
}

/// An Insert mode editing key of the system's text fields. Returns false for any other key.
pub(crate) fn edit(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>, k: KeyInput) -> bool {
    let word = k.ctrl && !k.alt && !matches!(k.code, KeyCode::Char(_));
    let cur = vm.cursor;
    let len = buf.line_len(cur.line);
    match k.code {
        KeyCode::Backspace if word => {
            let chars: Vec<char> = buf.line(cur.line).chars().collect();
            let to = word_left(&chars, cur.col);
            remove(vm, buf, edits, Pos::new(cur.line, to), cur);
        }
        KeyCode::Delete if word => {
            let chars: Vec<char> = buf.line(cur.line).chars().collect();
            let to = word_right(&chars, cur.col);
            remove(vm, buf, edits, cur, Pos::new(cur.line, to));
        }
        KeyCode::Left if word => {
            let chars: Vec<char> = buf.line(cur.line).chars().collect();
            let to = word_left(&chars, cur.col);
            insert::put(vm, Pos::new(cur.line, to));
        }
        KeyCode::Right if word => {
            let chars: Vec<char> = buf.line(cur.line).chars().collect();
            let to = word_right(&chars, cur.col);
            insert::put(vm, Pos::new(cur.line, to.min(len)));
        }
        KeyCode::Home if k.ctrl => insert::put(vm, Pos::new(0, 0)),
        KeyCode::End if k.ctrl => {
            let last = buf.last_line();
            let len = buf.line_len(last);
            insert::put(vm, Pos::new(last, len));
        }
        _ => return false,
    }
    true
}

/// Deletes `[a, b)` and puts the cursor at `a`.
fn remove(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>, a: Pos, b: Pos) {
    if a == b {
        return;
    }
    let (i, j) = (buf.idx(a), buf.idx(b));
    replace(edits, i, j, "");
    insert::put(vm, a);
}
