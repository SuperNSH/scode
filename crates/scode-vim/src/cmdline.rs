//! The command line: typing `:`, `/` and `?` lines, their history, and running them.
//!
//! Ported from nsvim `crates/editor-core/src/vim/cmdline.rs` (MIT).
//!
//! SPDX-License-Identifier: MIT

use crate::buf::Ctx;
use crate::key::{KeyCode, KeyInput};
use crate::state::{Mode, Search, VimKeymap};

use super::engine::{ctrl_ch, push_jump};
use super::search;

/// Opens the command line with `kind` (`:`, `/` or `?`) and `prefill` typed after the caret.
pub(crate) fn open(vm: &mut VimKeymap, kind: char, prefill: &str) {
    vm.eng.cmd_from = Some(vm.eng.mode);
    vm.eng.pending.clear();
    vm.eng.hist_idx = None;
    vm.cmd = Some(crate::state::CmdLine {
        kind,
        text: prefill.to_string(),
        caret: prefill.chars().count(),
    });
    vm.eng.mode = Mode::Command;
    vm.msg = None;
}

/// Handles a key while the command line is open.
pub(crate) fn key(vm: &mut VimKeymap, ctx: &mut Ctx, key: KeyInput) {
    let Some(mut line) = vm.cmd.clone() else {
        restore(vm, ':');
        return;
    };
    let mut chars: Vec<char> = line.text.chars().collect();
    let caret = line.caret.min(chars.len());
    let ctrl = ctrl_ch(&key);
    if key.code == KeyCode::Esc || matches!(ctrl, Some('[' | 'c')) {
        vm.cmd = None;
        vm.eng.op_search = None;
        restore(vm, line.kind);
        return;
    }
    if key.code == KeyCode::Enter || matches!(ctrl, Some('m' | 'j')) {
        vm.cmd = None;
        run(vm, ctx, &line);
        return;
    }
    match (key.code, ctrl) {
        (KeyCode::Backspace, _) | (_, Some('h')) => {
            if chars.is_empty() {
                vm.cmd = None;
                vm.eng.op_search = None;
                restore(vm, line.kind);
                return;
            }
            if caret > 0 {
                chars.remove(caret - 1);
                line.caret = caret - 1;
            }
        }
        (KeyCode::Delete, _) => {
            if caret < chars.len() {
                chars.remove(caret);
            }
        }
        (_, Some('w')) => {
            let mut i = caret;
            while i > 0 && chars[i - 1] == ' ' {
                i -= 1;
            }
            let word = |c: char| c.is_alphanumeric() || c == '_';
            if i > 0 && word(chars[i - 1]) {
                while i > 0 && word(chars[i - 1]) {
                    i -= 1;
                }
            } else {
                i = i.saturating_sub(1);
            }
            chars.drain(i..caret);
            line.caret = i;
        }
        (_, Some('u')) => {
            chars.drain(..caret);
            line.caret = 0;
        }
        (KeyCode::Left, _) => line.caret = caret.saturating_sub(1),
        (KeyCode::Right, _) => line.caret = (caret + 1).min(chars.len()),
        (KeyCode::Home, _) | (_, Some('b')) => line.caret = 0,
        (KeyCode::End, _) | (_, Some('e')) => line.caret = chars.len(),
        (KeyCode::Up, _) | (KeyCode::Down, _) | (_, Some('p' | 'n')) => {
            let up = matches!(key.code, KeyCode::Up) || ctrl == Some('p');
            let text: String = chars.iter().collect();
            if let Some(t) = history(vm, line.kind, &text, up) {
                chars = t.chars().collect();
                line.caret = chars.len();
            }
        }
        (KeyCode::Tab, _) => {
            chars.insert(caret, '\t');
            line.caret = caret + 1;
        }
        (KeyCode::Char(c), None) if !key.cmd => {
            chars.insert(caret, c);
            line.caret = caret + 1;
        }
        (KeyCode::Space, None) if !key.cmd => {
            chars.insert(caret, ' ');
            line.caret = caret + 1;
        }
        _ => {}
    }
    line.text = chars.into_iter().collect();
    vm.cmd = Some(line);
}

/// Steps through the history of this kind of line, keeping to entries that start with what was
/// typed before the first step.
fn history(vm: &mut VimKeymap, kind: char, text: &str, up: bool) -> Option<String> {
    let list = if kind == ':' {
        &vm.eng.ex_history
    } else {
        &vm.eng.search_history
    };
    let len = list.len();
    if vm.eng.hist_idx.is_none() {
        vm.eng.hist_prefix = text.to_string();
    }
    let prefix = vm.eng.hist_prefix.clone();
    let mut i = vm.eng.hist_idx.unwrap_or(len);
    loop {
        if up {
            if i == 0 {
                return None;
            }
            i -= 1;
        } else {
            i += 1;
            if i >= len {
                vm.eng.hist_idx = None;
                return Some(prefix);
            }
        }
        if list[i].starts_with(&prefix) {
            vm.eng.hist_idx = Some(i);
            return Some(list[i].clone());
        }
    }
}

fn remember(list: &mut Vec<String>, text: &str) {
    if text.is_empty() {
        return;
    }
    list.retain(|t| t != text);
    list.push(text.to_string());
    if list.len() > 200 {
        list.remove(0);
    }
}

/// Puts the mode back after the command line closes. A `/` from Visual mode keeps the
/// selection. A `:` ends it.
fn restore(vm: &mut VimKeymap, kind: char) {
    let from = vm.eng.cmd_from.take().unwrap_or(Mode::Normal);
    vm.eng.mode = match from {
        Mode::Visual(k) if kind != ':' => Mode::Visual(k),
        Mode::Visual(_) | Mode::Command => {
            vm.anchor = None;
            Mode::Normal
        }
        m => m,
    };
    if vm.eng.one_shot {
        vm.eng.one_shot = false;
        vm.eng.mode = Mode::Insert;
    }
}

fn run(vm: &mut VimKeymap, ctx: &mut Ctx, line: &crate::state::CmdLine) {
    match line.kind {
        ':' => {
            remember(&mut vm.eng.ex_history, &line.text);
            restore(vm, ':');
            if !line.text.trim().is_empty() {
                vm.eng.last_ex = Some(line.text.clone());
            }
            super::ex::run_ex(vm, ctx, &line.text);
        }
        _ => {
            remember(&mut vm.eng.search_history, &line.text);
            restore(vm, line.kind);
            let pattern = if line.text.is_empty() {
                vm.search.pattern.clone()
            } else {
                line.text.clone()
            };
            vm.search = Search {
                pattern,
                backward: line.kind == '?',
            };
            if let Some(cmd) = vm.eng.op_search.take() {
                super::normal::op_to_search(vm, ctx, cmd);
                return;
            }
            let cur = vm.cursor;
            let found = {
                let (mut buf, _, out, _) = ctx.parts();
                search::step_match(vm, &mut buf, false, 1, out)
            };
            if let Some((a, _)) = found {
                let mut buf = ctx.buf();
                push_jump(vm, &mut buf, cur);
                let pa = buf.pos(a);
                vm.cursor = pa;
                vm.want_col = pa.col;
            }
        }
    }
}
