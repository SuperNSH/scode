//! Visual mode: char, line and block selections, and the commands that act on them.
//!
//! Ported from nsvim `crates/editor-core/src/vim/visual.rs` (MIT).
//!
//! SPDX-License-Identifier: MIT

use crate::buf::{Buf, Ctx, replace};
use crate::key::{KeyCode, KeyInput};
use crate::state::{Edit, Mode, Pos, VimAction, VimKeymap, VisualKind};

use super::engine::{Parse, ch, ctrl_ch, set_cur, set_mark};
use super::insert;
use super::insert::InsKind;
use super::motion::{self, Motion};
use super::normal::Dot;
use super::normal::{self, parse_prefix};
use super::operator as ops;
use super::operator::{Op, Range};
use super::textobj::{self, ObjRange, TextObj};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VAct {
    Move(Motion),
    Obj(TextObj),
    Op(Op),
    LineOp(Op),
    Join(bool),
    Replace(char),
    Put,
    Insert(bool),
    Swap,
    Cmdline(char),
    Kind(VisualKind),
}

struct VCmd {
    reg: Option<char>,
    count: Option<usize>,
    act: VAct,
}

/// A Visual command kept for `.`: what it did and how big its selection was. `.` runs it
/// again on a region of the same size at the cursor, as Vim does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VRepeat {
    act: VAct,
    kind: VisualKind,
    reg: Option<char>,
    count: Option<usize>,
    /// Lines the selection covered.
    lines: usize,
    /// Chars on its last line (a one-line char selection: its width), or a block's width.
    cols: usize,
    /// A block that reached each line's end (`$`).
    to_eol: bool,
}

/// Where a Visual `p` puts the clipboard text once it arrives.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PutTarget {
    pub at: usize,
    pub line: bool,
}

/// A Visual-block `I`, `A` or `c`: the text typed on the first line goes to the others.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BlockInsert {
    pub first: usize,
    pub last: usize,
    pub col: usize,
    pub append: bool,
    pub to_eol: bool,
    pub line_len: usize,
}

/// Whether `.` repeats this Visual command: the ones that change text.
fn repeatable(act: VAct) -> bool {
    match act {
        VAct::Op(op) | VAct::LineOp(op) => op != Op::Yank,
        VAct::Join(_) | VAct::Replace(_) => true,
        _ => false,
    }
}

/// The size of the selection now, for `.`.
fn measure(vm: &VimKeymap, c: &VCmd) -> VRepeat {
    let cur = vm.cursor;
    let a = vm.anchor.unwrap_or(cur);
    let (s, e) = if a <= cur { (a, cur) } else { (cur, a) };
    let k = kind(vm);
    let lines = e.line - s.line + 1;
    let cols = match k {
        VisualKind::Block => a.col.abs_diff(cur.col) + 1,
        VisualKind::Char if lines == 1 => e.col - s.col + 1,
        _ => e.col + 1,
    };
    VRepeat {
        act: c.act,
        kind: k,
        reg: c.reg,
        count: c.count,
        lines,
        cols,
        to_eol: k == VisualKind::Block && vm.want_col == usize::MAX,
    }
}

/// `.` after a Visual command: selects a region of the same size at the cursor and runs it.
pub(crate) fn repeat(vm: &mut VimKeymap, ctx: &mut Ctx, r: VRepeat) {
    let mut buf = ctx.buf();
    let cur = vm.cursor;
    let last = buf.last_line();
    let end_line = (cur.line + r.lines - 1).min(last);
    let end = match r.kind {
        VisualKind::Line => Pos::new(end_line, 0),
        VisualKind::Char if r.lines == 1 => Pos::new(cur.line, cur.col + r.cols - 1),
        VisualKind::Char => Pos::new(end_line, r.cols - 1),
        VisualKind::Block => Pos::new(end_line, cur.col + r.cols - 1),
    };
    let end = buf.clamp(end, false);
    drop(buf);
    vm.eng.mode = Mode::Visual(r.kind);
    vm.anchor = Some(cur);
    vm.cursor = end;
    vm.want_col = if r.to_eol { usize::MAX } else { end.col };
    exec(
        vm,
        ctx,
        VCmd {
            reg: r.reg,
            count: r.count,
            act: r.act,
        },
    );
}

fn parse(keys: &[KeyInput]) -> Parse<VCmd> {
    let (reg, count, i) = match parse_prefix(keys) {
        Parse::Done(v) => v,
        Parse::More => return Parse::More,
        Parse::Bad => return Parse::Bad,
    };
    let rest = &keys[i..];
    let k = rest[0];
    let done = |act| Parse::Done(VCmd { reg, count, act });
    if ctrl_ch(&k) == Some('v') || ctrl_ch(&k) == Some('q') {
        return done(VAct::Kind(VisualKind::Block));
    }
    let motion = |rest: &[KeyInput]| match motion::parse(rest) {
        Parse::Done((m, n)) if n == rest.len() => Parse::Done(VCmd {
            reg,
            count,
            act: VAct::Move(m),
        }),
        Parse::More => Parse::More,
        _ => Parse::Bad,
    };
    let Some(c) = ch(&k) else { return motion(rest) };
    match c {
        'd' | 'x' => done(VAct::Op(Op::Delete)),
        'y' => done(VAct::Op(Op::Yank)),
        'c' | 's' => done(VAct::Op(Op::Change)),
        '>' => done(VAct::Op(Op::Indent)),
        '<' => done(VAct::Op(Op::Outdent)),
        '=' => done(VAct::Op(Op::Reindent)),
        '~' => done(VAct::Op(Op::Toggle)),
        'u' => done(VAct::Op(Op::Lower)),
        'U' => done(VAct::Op(Op::Upper)),
        'D' | 'X' => done(VAct::LineOp(Op::Delete)),
        'Y' => done(VAct::LineOp(Op::Yank)),
        'C' | 'S' | 'R' => done(VAct::LineOp(Op::Change)),
        'J' => done(VAct::Join(true)),
        'p' | 'P' => done(VAct::Put),
        'I' => done(VAct::Insert(false)),
        'A' => done(VAct::Insert(true)),
        'o' | 'O' => done(VAct::Swap),
        ':' | '/' | '?' => done(VAct::Cmdline(c)),
        'v' => done(VAct::Kind(VisualKind::Char)),
        'V' => done(VAct::Kind(VisualKind::Line)),
        'r' => match rest.get(1) {
            None => Parse::More,
            Some(k2) if k2.code == KeyCode::Enter => done(VAct::Replace('\n')),
            Some(k2) => match ch(k2) {
                Some(r) => done(VAct::Replace(r)),
                None => Parse::Bad,
            },
        },
        'g' => match rest.get(1).and_then(ch) {
            None if rest.len() < 2 => Parse::More,
            Some('u') => done(VAct::Op(Op::Lower)),
            Some('U') => done(VAct::Op(Op::Upper)),
            Some('~') => done(VAct::Op(Op::Toggle)),
            Some('c') => done(VAct::Op(Op::Comment)),
            Some('J') => done(VAct::Join(false)),
            _ => motion(rest),
        },
        'i' | 'a' => match textobj::parse(rest) {
            Parse::Done((o, 2)) if rest.len() == 2 => done(VAct::Obj(o)),
            Parse::More => Parse::More,
            _ => Parse::Bad,
        },
        _ => motion(rest),
    }
}

pub(crate) fn key(vm: &mut VimKeymap, ctx: &mut Ctx, k: KeyInput) {
    if k.code == KeyCode::Esc || matches!(ctrl_ch(&k), Some('[' | 'c')) {
        vm.eng.pending.clear();
        exit(vm, ctx);
        return;
    }
    vm.eng.pending.push(k);
    match parse(&vm.eng.pending) {
        Parse::More => {}
        Parse::Bad => vm.eng.pending.clear(),
        Parse::Done(c) => {
            vm.eng.pending.clear();
            let rep = (repeatable(c.act) && vm.eng.replaying == 0).then(|| measure(vm, &c));
            if rep.is_some() {
                let mut buf = ctx.buf();
                super::cmds::note_line(vm, &mut buf);
            }
            exec(vm, ctx, c);
            if let Some(r) = rep {
                let cmd = normal::Cmd {
                    reg: r.reg,
                    count: None,
                    act: normal::Act::VisualRepeat(r),
                };
                match &mut vm.eng.insert {
                    Some(s) if vm.eng.mode == Mode::Insert => s.dot = Some(cmd),
                    _ => {
                        vm.eng.dot = Some(Dot {
                            cmd,
                            keys: Vec::new(),
                        })
                    }
                }
            }
        }
    }
}

fn kind(vm: &VimKeymap) -> VisualKind {
    match vm.eng.mode {
        Mode::Visual(k) => k,
        _ => VisualKind::Char,
    }
}

/// The selected text, as an operator range.
pub(crate) fn range(vm: &VimKeymap, buf: &mut Buf) -> Range {
    let c = vm.cursor;
    let a = vm.anchor.unwrap_or(c);
    let (s, e) = if a <= c { (a, c) } else { (c, a) };
    match kind(vm) {
        VisualKind::Line => Range::Lines(s.line, e.line),
        VisualKind::Block => {
            let c1 = if vm.want_col == usize::MAX {
                usize::MAX
            } else {
                a.col.max(c.col)
            };
            Range::Block {
                first: s.line,
                last: e.line,
                c0: a.col.min(c.col),
                c1,
            }
        }
        VisualKind::Char => {
            let end = buf.idx(e);
            let end = end + buf.char_at(e).map_or(1, |ch| ch.len_utf8());
            Range::Chars(buf.idx(s), end.min(buf.len_bytes()))
        }
    }
}

/// Leaves Visual mode, keeping the selection for `gv` and the `'<` and `'>` marks.
pub(crate) fn exit(vm: &mut VimKeymap, ctx: &mut Ctx) {
    if vm.anchor.is_none() {
        vm.eng.mode = Mode::Normal;
        return;
    }
    let k = kind(vm);
    let c = vm.cursor;
    let mut buf = ctx.buf();
    if let Some(a) = vm.anchor {
        let (s, e) = if a <= c { (a, c) } else { (c, a) };
        set_mark(vm, &mut buf, '<', s);
        set_mark(vm, &mut buf, '>', e);
        vm.eng.last_visual = Some((a, c, k));
    }
    drop(buf);
    vm.eng.mode = Mode::Normal;
    vm.anchor = None;
}

fn exec(vm: &mut VimKeymap, ctx: &mut Ctx, c: VCmd) {
    let n = c.count.unwrap_or(1).max(1);
    match c.act {
        VAct::Move(m) => {
            let (mut buf, _, out, syntax) = ctx.parts();
            if let Some(r) = motion::eval(vm, &mut buf, m, c.count, false, out, syntax) {
                normal::go(vm, &mut buf, r);
            }
        }
        VAct::Obj(o) => select_obj(vm, ctx, o, n),
        VAct::Kind(k) => {
            if vm.eng.mode == Mode::Visual(k) {
                exit(vm, ctx);
            } else {
                vm.eng.mode = Mode::Visual(k);
            }
        }
        VAct::Swap => {
            if let Some(a) = vm.anchor {
                vm.anchor = Some(vm.cursor);
                vm.cursor = a;
                vm.want_col = a.col;
            }
        }
        VAct::Op(op) => {
            let r = {
                let mut buf = ctx.buf();
                range(vm, &mut buf)
            };
            exit(vm, ctx);
            let (mut buf, edits, out, _) = ctx.parts();
            ops::apply(vm, &mut buf, edits, out, op, r, c.reg, n);
            ops::finish_op(vm, &mut buf, op);
        }
        VAct::LineOp(op) => {
            let (r, block) = {
                let mut buf = ctx.buf();
                (range(vm, &mut buf), kind(vm) == VisualKind::Block)
            };
            exit(vm, ctx);
            let (mut buf, edits, out, _) = ctx.parts();
            let r = match (r, op) {
                (
                    Range::Block {
                        first, last, c0, ..
                    },
                    Op::Delete | Op::Change,
                ) if block => Range::Block {
                    first,
                    last,
                    c0,
                    c1: usize::MAX,
                },
                (r, _) => {
                    let (a, b) = r.lines(&mut buf);
                    Range::Lines(a, b)
                }
            };
            ops::apply(vm, &mut buf, edits, out, op, r, c.reg, 1);
            ops::finish_op(vm, &mut buf, op);
        }
        VAct::Join(spaces) => {
            let (a, b) = {
                let mut buf = ctx.buf();
                range(vm, &mut buf).lines(&mut buf)
            };
            exit(vm, ctx);
            let (mut buf, edits, _, _) = ctx.parts();
            if let Some(p) = ops::join_lines(&mut buf, edits, a, (b - a + 1).max(2), spaces) {
                set_cur(vm, &mut buf, p);
            }
        }
        VAct::Replace(ch) => {
            let r = {
                let mut buf = ctx.buf();
                range(vm, &mut buf)
            };
            exit(vm, ctx);
            replace_chars(vm, ctx, r, ch);
        }
        VAct::Put => put(vm, ctx, c.reg, n),
        VAct::Insert(append) => visual_insert(vm, ctx, append),
        VAct::Cmdline(':') => {
            exit(vm, ctx);
            super::cmdline::open(vm, ':', "'<,'>");
        }
        VAct::Cmdline(k) => super::cmdline::open(vm, k, ""),
    }
}

fn select_obj(vm: &mut VimKeymap, ctx: &mut Ctx, o: TextObj, n: usize) {
    let (mut buf, _, _, syntax) = ctx.parts();
    let cur = vm.cursor;
    let anchor = vm.anchor.unwrap_or(cur);
    let found = textobj::select(&mut buf, cur, o, n, syntax, vm.path.as_deref());
    if found.is_none() {
        textobj::missing(vm, o);
    }
    match found {
        Some(ObjRange::Chars(a, b)) if b > a => {
            let (s, e) = (buf.pos(a), buf.pos(b - 1));
            let (na, nc) = if anchor == cur {
                (s, e)
            } else if cur >= anchor {
                (anchor.min(s), cur.max(e))
            } else {
                (anchor.max(e), cur.min(s))
            };
            vm.eng.mode = Mode::Visual(VisualKind::Char);
            vm.anchor = Some(na);
            vm.cursor = nc;
            vm.want_col = nc.col;
        }
        Some(ObjRange::Lines(a, b)) => {
            vm.eng.mode = Mode::Visual(VisualKind::Line);
            let first = if anchor == cur { a } else { anchor.line.min(a) };
            vm.anchor = Some(Pos::new(first, 0));
            vm.cursor = Pos::new(b, 0);
        }
        _ => {}
    }
}

fn replace_chars(vm: &mut VimKeymap, ctx: &mut Ctx, r: Range, c: char) {
    let (mut buf, edits, _, _) = ctx.parts();
    let spans: Vec<(usize, usize)> = match r {
        Range::Chars(a, b) => vec![(a, b)],
        Range::Lines(a, b) => (a..=b)
            .map(|l| {
                let ll = buf.line_len(l);
                let e = buf.idx(Pos::new(l, ll));
                (buf.idx(Pos::new(l, 0)), e)
            })
            .collect(),
        Range::Block {
            first,
            last,
            c0,
            c1,
        } => (first..=last)
            .filter_map(|l| ops::block_span(&mut buf, l, c0, c1))
            .collect(),
    };
    for (a, b) in spans {
        let old = buf.slice(a, b);
        let new: String = old.chars().map(|x| if x == '\n' { x } else { c }).collect();
        if new != old {
            replace(edits, a, b, &new);
        }
    }
    let start = match r {
        Range::Chars(a, _) => buf.pos(a),
        Range::Lines(a, _) => Pos::new(a, 0),
        Range::Block { first, c0, .. } => Pos::new(first, c0),
    };
    set_cur(vm, &mut buf, start);
}

/// Visual `p`: replaces the selection with a register. The clipboard's text arrives later, so
/// the selection goes now and the text lands where it was.
fn put(vm: &mut VimKeymap, ctx: &mut Ctx, reg: Option<char>, n: usize) {
    let clip = matches!(reg, Some('+' | '*'));
    let known = if clip { None } else { vm.reg(reg) };
    if !clip && known.is_none() {
        exit(vm, ctx);
        return;
    }
    let r = {
        let mut buf = ctx.buf();
        range(vm, &mut buf)
    };
    exit(vm, ctx);
    let (mut buf, edits, _, _) = ctx.parts();
    let count = buf.line_count();
    let target = match r {
        Range::Chars(a, b) => {
            replace(edits, a, b, "");
            PutTarget { at: a, line: false }
        }
        Range::Lines(a, b) => {
            ops::delete_lines(&mut buf, edits, a, b);
            let new_count = count - (b - a + 1);
            let at = if a < new_count {
                buf.line_start(b + 1)
            } else {
                line_span_end(&mut buf, a, b)
            };
            PutTarget { at, line: true }
        }
        Range::Block {
            first,
            last,
            c0,
            c1,
        } => {
            ops::delete_block(&mut buf, edits, first, last, c0, c1);
            PutTarget {
                at: buf.idx(Pos::new(first, c0)),
                line: false,
            }
        }
    };
    match known {
        Some(reg) => {
            put_at_target(vm, &mut buf, edits, target, &reg.text, reg.linewise, n);
        }
        None => {
            vm.eng.put_target = Some(target);
            vm.eng.clip_paste = Some((true, n));
            ctx.push(VimAction::ClipboardRead {
                register: reg.unwrap(),
            });
        }
    }
}

/// The byte where deleted lines `a..=b` ended: the end of the text when they were its last
/// lines, else the start of the line after them.
fn line_span_end(buf: &mut Buf, a: usize, b: usize) -> usize {
    ops::line_span(buf, a, b).1
}

/// Puts `text` at a Visual `p`'s target.
pub(crate) fn put_at_target(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    t: PutTarget,
    text: &str,
    linewise: bool,
    count: usize,
) {
    let rep = crate::state::repeat_capped(text, count);
    let len = buf.len_bytes();
    let at = t.at.min(len);
    let p = if t.line {
        let mut s = rep;
        if !s.ends_with('\n') {
            s.push('\n');
        }
        if at >= len && len > 0 && !buf.ends_with_nl() {
            replace(edits, len, len, &format!("\n{s}"));
            Pos::new(buf.line_count(), leading_blanks(&s))
        } else {
            replace(edits, at, at, &s);
            Pos::new(buf.byte_to_line(at), leading_blanks(&s))
        }
    } else if linewise {
        let mut s = rep;
        if !s.ends_with('\n') {
            s.push('\n');
        }
        let line = buf.byte_to_line(at);
        replace(edits, at, at, &format!("\n{s}"));
        Pos::new(line + 1, leading_blanks(&s))
    } else {
        replace(edits, at, at, &rep);
        let cur = buf.pos(at);
        insert::pos_after(cur, &rep)
    };
    set_cur(vm, buf, p);
}

fn leading_blanks(s: &str) -> usize {
    s.chars().take_while(|c| *c == ' ' || *c == '\t').count()
}

fn visual_insert(vm: &mut VimKeymap, ctx: &mut Ctx, append: bool) {
    let (r, k) = {
        let mut buf = ctx.buf();
        (range(vm, &mut buf), kind(vm))
    };
    let eol = vm.want_col == usize::MAX;
    exit(vm, ctx);
    let (mut buf, edits, _, _) = ctx.parts();
    match (r, k) {
        (
            Range::Block {
                first,
                last,
                c0,
                c1,
            },
            VisualKind::Block,
        ) => {
            let col = if append { c1.saturating_add(1) } else { c0 };
            let len = buf.line_len(first);
            start_block_insert(
                vm,
                &mut buf,
                edits,
                first,
                last,
                col,
                append,
                append && eol,
                len,
            );
        }
        (Range::Chars(a, b), _) => {
            let p = buf.pos(if append { b } else { a });
            insert::start_session(vm, InsKind::Plain, 1, None);
            insert::put(vm, p);
        }
        (r, _) => {
            let (a, b) = r.lines(&mut buf);
            let p = if append {
                Pos::new(b, buf.line_len(b))
            } else {
                Pos::new(a, buf.first_non_blank(a))
            };
            insert::start_session(vm, InsKind::Plain, 1, None);
            insert::put(vm, p);
        }
    }
}

/// Starts typing on line `first` at `col`. On Esc the text goes to lines `first+1..=last` too.
/// `len` is the length of line `first` once the edits of the command have landed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn start_block_insert(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    first: usize,
    last: usize,
    col: usize,
    append: bool,
    to_eol: bool,
    len: usize,
) {
    let col = if to_eol { len } else { col };
    let block = BlockInsert {
        first,
        last,
        col,
        append,
        to_eol,
        line_len: len,
    };
    insert::start_session(vm, InsKind::Block, 1, None);
    if append && len < col {
        let at = buf.idx(Pos::new(first, len));
        replace(edits, at, at, &" ".repeat(col - len));
    }
    vm.eng.block = Some(block);
    insert::put(vm, Pos::new(first, col));
}

/// Copies the text typed on a block's first line to its other lines.
pub(crate) fn finish_block_insert(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>) {
    let Some(b) = vm.eng.block.take() else {
        return;
    };
    let cur = vm.cursor;
    let len = buf.line_len(b.first);
    // why: the first line was padded to the block's column before typing, so that is where
    // the typed text starts and only the chars up to the cursor are the typed ones.
    let base = b.line_len.max(b.col);
    if cur.line != b.first || len <= base || buf.rope_lines().saturating_sub(1) < b.last {
        return;
    }
    let n = len - base;
    let start = b.col.min(base);
    let line = buf.line_to_string(b.first);
    let text: String = line.chars().skip(start).take(n).collect();
    for l in b.first + 1..=b.last {
        let ll = buf.line_len(l);
        let col = if b.to_eol { ll } else { b.col };
        if !b.append && ll < col {
            continue;
        }
        if b.append && ll < col {
            let at = buf.idx(Pos::new(l, ll));
            replace(edits, at, at, &" ".repeat(col - ll));
        }
        let at = buf.idx(Pos::new(l, col));
        replace(edits, at, at, &text);
    }
}
