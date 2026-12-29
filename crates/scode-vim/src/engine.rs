//! The engine's entry point: one key in, the actions out; and the helpers every mode shares
//! (cursor, registers, marks, the jump list, put).
//!
//! Ported from nsvim `crates/editor-core/src/vim/mod.rs` (MIT).
//!
//! SPDX-License-Identifier: MIT

use crate::buf::{Buf, Ctx, replace};
use crate::doc::VimDoc;
use crate::key::{KeyCode, KeyInput};
use crate::state::{Edit, Mode, Msg, Pos, Reg, VimAction, VimKeymap};
use scode_syntax::Document;

/// The result of reading a command from the keys typed so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Parse<T> {
    /// More keys are needed.
    More,
    /// Not a command.
    Bad,
    /// A command.
    Done(T),
}

/// The char a plain key types: no Ctrl or Cmd. Space included.
pub(crate) fn ch(k: &KeyInput) -> Option<char> {
    match k.code {
        KeyCode::Char(c) if !k.ctrl && !k.cmd => Some(c),
        _ => None,
    }
}

/// The letter of a Ctrl chord, lowercased.
pub(crate) fn ctrl_ch(k: &KeyInput) -> Option<char> {
    match k.code {
        KeyCode::Char(c) if k.ctrl => Some(c.to_ascii_lowercase()),
        _ => None,
    }
}

impl VimKeymap {
    /// Handles one key, in any mode, and returns what the app must do. Pure and synchronous:
    /// text changes reach `doc` before it returns, as whole undo units.
    pub fn handle_key(&mut self, doc: &mut dyn VimDoc, key: KeyInput) -> Vec<VimAction> {
        self.handle_key_with(doc, None, key)
    }

    /// [`VimKeymap::handle_key`] with the document's tree-sitter tree, for `af` `if` `]f`
    /// and the other syntax objects and motions. The tree is the host's incremental one; the
    /// keymap never parses.
    pub fn handle_key_with(
        &mut self,
        doc: &mut dyn VimDoc,
        syntax: Option<&Document>,
        key: KeyInput,
    ) -> Vec<VimAction> {
        let key = key.normalized();
        let before = self.mode();
        if self.eng.recording.is_some() && self.eng.replaying == 0 {
            self.eng.rec_keys.push(key);
        }
        let msg_before = self.msg.clone();
        let mut ctx = Ctx::new(doc, syntax);
        dispatch(self, &mut ctx, key);
        self.eng.pending_text = crate::state::pending_str(&self.eng.pending);
        ctx.settle(self);
        let after = self.mode();
        if after != before {
            ctx.out.push(VimAction::ModeChanged(after));
        }
        if self.msg != msg_before
            && let Some(text) = self.msg.as_ref().map(|m| m.text.clone())
        {
            ctx.out.push(VimAction::Message(text));
        }
        std::mem::take(&mut ctx.out)
    }

    /// Types `keys` in Vim notation (`"<C-w>x<esc>"`, `"\u{1b}"`): for tests and REPLs.
    /// Returns `None` when the notation does not parse; nothing is typed then.
    pub fn handle_str(&mut self, doc: &mut dyn VimDoc, keys: &str) -> Option<Vec<VimAction>> {
        let parsed = crate::key::parse_keys(keys)?;
        let mut out = Vec::new();
        for k in parsed {
            out.extend(self.handle_key(doc, k));
        }
        Some(out)
    }

    /// Types `text` at the cursor in Insert mode, as the app does once the clipboard it read
    /// with `ClipboardRead` for `Ctrl-r +` has arrived.
    pub fn insert_text(&mut self, doc: &mut dyn VimDoc, text: &str) {
        if self.eng.mode != Mode::Insert {
            return;
        }
        let mut ctx = Ctx::new(doc, None);
        let (mut buf, edits, out, _) = ctx.parts();
        crate::insert::insert_text(self, &mut buf, edits, text);
        drop((buf, edits, out));
        ctx.settle(self);
    }

    /// Hands the app the text of the system clipboard after a `ClipboardRead`: typed in
    /// Insert mode (`Ctrl-r +`), or put where a `"+p` asked for it.
    pub fn clipboard_arrived(&mut self, doc: &mut dyn VimDoc, text: &str) {
        if self.eng.mode == Mode::Insert {
            self.insert_text(doc, text);
            return;
        }
        let (before, count) = self.eng.clip_paste.take().unwrap_or((true, 1));
        self.paste_text(doc, text, false, before, count);
    }

    /// Pastes `text` as `p` (after) or `P` (`before`) would, `count` times: what the app
    /// calls once the clipboard it read with `ClipboardRead` has arrived.
    pub fn paste_text(
        &mut self,
        doc: &mut dyn VimDoc,
        text: &str,
        linewise: bool,
        before: bool,
        count: usize,
    ) {
        if text.is_empty() && self.eng.put_target.is_none() {
            return;
        }
        let mut ctx = Ctx::new(doc, None);
        let (mut buf, edits, _, _) = ctx.parts();
        put_reg(self, &mut buf, edits, text, linewise, before, count);
        ctx.settle(self);
    }

    /// Tells the keymap that the document changed underneath it: after applying the
    /// `Undo`/`Redo` actions, and for every `EditBatch` that did not come from this keymap
    /// (ADR-0013 `subscribe`). Clamps the cursor and the Visual anchor to the text and keeps
    /// the view on the cursor. Pending keys, registers and marks are left as they are.
    pub fn document_changed(&mut self, doc: &dyn VimDoc) {
        settle(self, doc);
    }

    /// Puts the cursor's place on the jump list, as a jump does. The app calls it before it
    /// moves the cursor far (Go to Line, a symbol, a definition), so `Ctrl-o` comes back.
    pub fn remember_jump(&mut self, doc: &dyn VimDoc) {
        let mut buf = Buf::new(doc);
        push_jump(self, &mut buf, self.cursor);
    }

    /// Back (`by` below zero) or forward on the jump list, as `Ctrl-o` and `Ctrl-i` do. The
    /// app's Back and Forward commands use it.
    pub fn jump_list(&mut self, doc: &mut dyn VimDoc, by: isize) -> Vec<VimAction> {
        let mut ctx = Ctx::new(doc, None);
        crate::cmds::jump(self, &mut ctx, by);
        ctx.settle(self);
        std::mem::take(&mut ctx.out)
    }

    /// Moves lines `first..=last` (0-based, inclusive) one line down or up, with the cursor.
    pub fn move_lines(&mut self, doc: &mut dyn VimDoc, first: usize, last: usize, down: bool) {
        let mut ctx = Ctx::new(doc, None);
        let (mut buf, edits, out, _) = ctx.parts();
        crate::operator::move_lines(self, &mut buf, edits, out, first, last, down);
        drop((buf, edits, out));
        ctx.settle(self);
    }

    /// The char range of the word under `p` (`[a, b)` in bytes), for a double-click.
    pub fn word_range_at(&self, doc: &dyn VimDoc, p: Pos) -> (usize, usize) {
        let mut buf = Buf::new(doc);
        word_range_at(&mut buf, p)
    }

    /// Scrolls the view by `lines` (negative up) and keeps the cursor on screen, as the
    /// mouse wheel does.
    pub fn scroll_by(&mut self, doc: &dyn VimDoc, lines: isize) {
        let mut buf = Buf::new(doc);
        scroll_by(self, &mut buf, lines);
    }

    /// The byte ranges of `pattern`'s matches on lines `first_line..=last_line`, for
    /// highlighting. Empty matches are left out; a pattern that doesn't compile matches
    /// nothing.
    pub fn search_matches(
        &self,
        doc: &dyn VimDoc,
        pattern: &str,
        first_line: usize,
        last_line: usize,
    ) -> Vec<(usize, usize)> {
        if pattern.is_empty() {
            return Vec::new();
        }
        let Ok(re) = crate::regex::Regex::with_case(pattern, self.case(), self.opts.magic) else {
            return Vec::new();
        };
        let mut buf = Buf::new(doc);
        crate::search::search_matches(&mut buf, &re, first_line, last_line)
    }

    /// The functions, methods and classes of a parsed document, in document order: Go to
    /// Symbol in File when no language server answers. Empty without a tree or a grammar.
    pub fn symbols(
        &self,
        syntax: Option<&Document>,
        doc: &dyn VimDoc,
    ) -> Vec<crate::state::VimSymbol> {
        let Some(syntax) = syntax else {
            return Vec::new();
        };
        let mut buf = Buf::new(doc);
        crate::objects::symbols(syntax, self.path.as_deref(), &mut buf)
    }

    /// How a search treats case: `Some(true)` ignores it, `Some(false)` matches it, `None`
    /// lets smartcase decide from the pattern.
    pub(crate) fn case(&self) -> Option<bool> {
        if !self.opts.ignorecase {
            Some(false)
        } else if !self.opts.smartcase {
            Some(true)
        } else {
            None
        }
    }

    /// The indent one level adds: a tab, or `tab_width` spaces.
    pub(crate) fn indent_unit(&self) -> String {
        if self.opts.spaces {
            " ".repeat(self.opts.tab_width)
        } else {
            "\t".into()
        }
    }

    pub(crate) fn message(&mut self, text: impl Into<String>) {
        self.msg = Some(Msg {
            text: text.into(),
            error: false,
        });
    }

    pub(crate) fn error(&mut self, text: impl Into<String>) {
        self.msg = Some(Msg {
            text: text.into(),
            error: true,
        });
    }

    /// Register `name`'s contents, or `None` when it is empty. `/` is the last search and `:`
    /// the last Ex command.
    pub(crate) fn reg(&self, name: Option<char>) -> Option<Reg> {
        let text = |t: &str| {
            (!t.is_empty()).then(|| Reg {
                text: t.to_string(),
                linewise: false,
            })
        };
        match name {
            Some('/') => text(&self.search.pattern),
            Some(':') => text(self.eng.last_ex.as_deref().unwrap_or("")),
            _ => self.regs.get(name).filter(|r| !r.text.is_empty()).cloned(),
        }
    }
}

/// One key to the mode it belongs to.
pub(crate) fn dispatch(vm: &mut VimKeymap, ctx: &mut Ctx, key: KeyInput) {
    if vm.eng.confirm.is_some() {
        crate::confirm::key(vm, ctx, key);
        return;
    }
    match vm.eng.mode {
        Mode::Command => crate::cmdline::key(vm, ctx, key),
        Mode::Insert => {
            if crate::insert::is_esc(&key) {
                crate::insert::finish(vm, ctx);
                return;
            }
            let (mut buf, edits, out, _) = ctx.parts();
            crate::insert::key(vm, &mut buf, edits, out, key);
        }
        Mode::Visual(_) => crate::visual::key(vm, ctx, key),
        Mode::Normal => crate::normal::key(vm, ctx, key),
    }
}

/// Keeps the cursor on the text for the mode, and the view on the cursor.
pub(crate) fn settle(vm: &mut VimKeymap, doc: &dyn VimDoc) {
    let past_end = vm.eng.mode == Mode::Insert || vm.eng.one_shot || vm.eng.mode == Mode::Command;
    let mut buf = Buf::new(doc);
    vm.cursor = buf.clamp(vm.cursor, past_end);
    if let Some(a) = vm.anchor {
        vm.anchor = Some(buf.clamp(a, true));
    }
    if vm.eng.keep_view {
        vm.eng.keep_view = false;
    } else {
        scroll_to_cursor(vm, &mut buf);
    }
}

pub(crate) fn scroll_to_cursor(vm: &mut VimKeymap, buf: &mut Buf) {
    let last = buf.last_line();
    let rows = vm.rows.max(1);
    let off = vm.opts.scrolloff.min(rows.saturating_sub(1) / 2);
    let line = vm.cursor.line;
    if line < vm.top + off {
        vm.top = line.saturating_sub(off);
    } else if line + off >= vm.top + rows {
        vm.top = (line + off + 1).saturating_sub(rows);
    }
    vm.top = vm.top.min(last);
}

/// Scrolls the view by `lines` (negative up) and keeps the cursor on screen.
pub(crate) fn scroll_by(vm: &mut VimKeymap, buf: &mut Buf, lines: isize) {
    let rows = vm.rows.max(1);
    let off = vm.opts.scrolloff.min(rows.saturating_sub(1) / 2);
    let past_end = vm.eng.mode == Mode::Insert;
    let last = buf.last_line();
    let top = (vm.top as isize + lines).clamp(0, last as isize) as usize;
    vm.top = top;
    let lo = if top == 0 { 0 } else { top + off };
    let hi = (top + rows).saturating_sub(off + 1).max(lo);
    let line = vm.cursor.line.clamp(lo.min(last), hi.min(last));
    if line != vm.cursor.line {
        let want = vm.want_col;
        vm.cursor = buf.clamp(Pos::new(line, want), past_end);
    }
}

/// Moves the cursor to `p` and makes its column the wanted one. The position may describe
/// the text an edit of this command produces; `settle` clamps it once the edit has landed.
pub(crate) fn set_cur(vm: &mut VimKeymap, _buf: &mut Buf, p: Pos) {
    vm.cursor = p;
    vm.want_col = p.col;
}

/// Stores a yank or delete. The unnamed register, and `+` and `*`, also go to the app as a
/// clipboard write.
pub(crate) fn store(
    vm: &mut VimKeymap,
    out: &mut Vec<VimAction>,
    reg: Option<char>,
    text: String,
    linewise: bool,
    yank: bool,
) {
    if reg == Some('_') {
        return;
    }
    let clip = match reg {
        Some('"' | '+' | '*') => reg,
        _ => None,
    };
    let name = match reg {
        Some('"' | '+' | '*') => None,
        other => other,
    };
    vm.regs.set(
        name,
        Reg {
            text: text.clone(),
            linewise,
        },
        yank,
    );
    if name.is_none() {
        out.push(VimAction::ClipboardWrite {
            register: clip.unwrap_or('"'),
            text,
        });
    }
}

/// A private mark that follows the line `U` restores.
pub(crate) const ULINE: char = '\u{F8FF}';

/// Sets mark `c` at `p`.
pub(crate) fn set_mark(vm: &mut VimKeymap, buf: &mut Buf, c: char, p: Pos) {
    let c = if c == '`' { '\'' } else { c };
    let i = buf.idx(p);
    vm.eng.marks.insert(c, i);
}

/// Where mark `c` is. An unset mark gives `None` and the error E20.
pub(crate) fn get_mark(vm: &mut VimKeymap, buf: &mut Buf, c: char) -> Option<Pos> {
    let c = if c == '`' { '\'' } else { c };
    let p = vm.eng.marks.get(&c).map(|&i| buf.pos(i));
    if p.is_none() {
        vm.error("E20: Mark not set");
    }
    p
}

/// Puts the cursor's place on the jump list before a jump, and sets the `''` mark.
pub(crate) fn push_jump(vm: &mut VimKeymap, buf: &mut Buf, p: Pos) {
    vm.eng.jumps.truncate(vm.eng.jump_idx);
    vm.eng.jumps.retain(|q| q.line != p.line);
    vm.eng.jumps.push(p);
    if vm.eng.jumps.len() > 100 {
        vm.eng.jumps.remove(0);
    }
    vm.eng.jump_idx = vm.eng.jumps.len();
    set_mark(vm, buf, '\'', p);
}

/// Puts known text: `p`, `P`, a named register, or the clipboard's answer.
pub(crate) fn put_reg(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    text: &str,
    linewise: bool,
    before: bool,
    count: usize,
) {
    let count = count.max(1);
    if let Some(t) = vm.eng.put_target.take() {
        crate::visual::put_at_target(vm, buf, edits, t, text, linewise, count);
    } else if linewise {
        let mut t = text.to_string();
        if !t.ends_with('\n') {
            t.push('\n');
        }
        let rep = crate::state::repeat_capped(&t, count);
        let cur = vm.cursor;
        let (first, col) = put_lines(buf, edits, cur.line, &rep, before);
        set_cur(vm, buf, Pos::new(first, col));
    } else {
        let rep = crate::state::repeat_capped(text, count);
        let cur = vm.cursor;
        let len = buf.line_len(cur.line);
        let col = if before || len == 0 {
            cur.col.min(len)
        } else {
            (cur.col + 1).min(len)
        };
        let at = buf.idx(Pos::new(cur.line, col));
        replace(edits, at, at, &rep);
        let p = if rep.contains('\n') {
            Pos::new(cur.line, col)
        } else {
            Pos::new(cur.line, col + rep.chars().count().saturating_sub(1))
        };
        set_cur(vm, buf, p);
    }
    let p = vm.cursor;
    set_mark(vm, buf, '.', p);
}

/// Inserts `text` (whole lines, ending in `\n`) below or above `line`. Returns the first new
/// line and its first non-blank column.
pub(crate) fn put_lines(
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    line: usize,
    text: &str,
    above: bool,
) -> (usize, usize) {
    let mut text = text.to_string();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let col = text.chars().take_while(|c| *c == ' ' || *c == '\t').count();
    if above {
        let at = buf.idx(Pos::new(line, 0));
        replace(edits, at, at, &text);
        return (line, col);
    }
    let next = line + 1;
    let rope_lines = buf.rope_lines();
    let len = buf.len_bytes();
    let ends_nl = buf.ends_with_nl();
    if next < buf.line_count() || ends_nl {
        let at = if next < rope_lines {
            buf.line_start(next)
        } else {
            len
        };
        replace(edits, at, at, &text);
    } else {
        replace(edits, len, len, &format!("\n{text}"));
    }
    (next, col)
}

/// The char range of the word under `p` (`[a, b)` in bytes), for a double-click.
pub(crate) fn word_range_at(buf: &mut Buf, p: Pos) -> (usize, usize) {
    let start = buf.line_start(p.line);
    let line: Vec<char> = buf.line(p.line).chars().collect();
    if line.is_empty() {
        return (start, start);
    }
    let col = p.col.min(line.len() - 1);
    let k = crate::motion::char_cls(line[col], false);
    let mut s = col;
    while s > 0 && crate::motion::char_cls(line[s - 1], false) == k {
        s -= 1;
    }
    let mut e = col;
    while e < line.len() && crate::motion::char_cls(line[e], false) == k {
        e += 1;
    }
    let a = crate::buf::byte_at_col(buf.line(p.line), s);
    let b = crate::buf::byte_at_col(buf.line(p.line), e);
    (start + a, start + b)
}
