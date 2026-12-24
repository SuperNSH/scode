//! Normal mode: reading a command from the keys typed so far, and running it.
//!
//! Ported from nsvim `crates/editor-core/src/vim/normal.rs` (MIT).
//!
//! SPDX-License-Identifier: MIT

use crate::buf::{Buf, Ctx};
use crate::key::{KeyCode, KeyInput};
use crate::state::{Mode, Pos, VimAction, VimKeymap, VisualKind};

use super::cmds;
use super::engine::{Parse, ch, ctrl_ch, push_jump, put_reg, set_cur, set_mark};
use super::insert::{self, InsKind};
use super::motion::{self, MKind, Motion, Reach, Want};
use super::operator::{self as ops, Op, Range};
use super::textobj::{self, ObjRange, TextObj};
use super::visual::VRepeat;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cmd {
    pub reg: Option<char>,
    pub count: Option<usize>,
    pub act: Act,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Motion(Motion),
    Obj(TextObj),
    Lines,
    /// `d/pat<CR>`: the motion is a search typed on the command line (`?` when true).
    Search(bool),
    /// `dgn`: the search match under or after the cursor (`gN`: before, when false).
    Gn(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ins {
    I,
    A,
    BigI,
    BigA,
    O,
    BigO,
    Gi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scroll {
    HalfDown,
    HalfUp,
    PageDown,
    PageUp,
    LineDown,
    LineUp,
    Center,
    Top,
    Bottom,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Act {
    Move(Motion),
    Op(Op, Target),
    Put {
        before: bool,
    },
    Join {
        spaces: bool,
    },
    Replace(char),
    Tilde,
    Undo,
    Redo,
    Dot,
    Insert(Ins),
    Visual(VisualKind),
    Reselect,
    Cmdline(char),
    Record(char),
    StopRecord,
    Play(char),
    Mark(char),
    Incr(i64),
    Scroll(Scroll),
    /// A key the app handles, in key notation (`gd`, `K`, `<C-w>l`).
    App(String),
    SaveQuit,
    JumpOlder,
    JumpNewer,
    SubRepeat,
    ReplaceMode,
    LineUndo,
    SelectMatch(bool),
    GotoFile,
    VisualRepeat(VRepeat),
}

/// The last change, for `.`: the command and the keys typed in the insert session it started.
#[derive(Clone, Debug)]
pub(crate) struct Dot {
    pub cmd: Cmd,
    pub keys: Vec<KeyInput>,
}

fn valid_reg(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '"' | '+' | '*' | '_' | '-' | '.' | ':' | '/')
}

/// Digits that start with 1-9, at `keys[i..]`.
pub(crate) fn parse_count(keys: &[KeyInput], mut i: usize) -> (Option<usize>, usize) {
    let mut n: Option<usize> = None;
    while let Some(c) = keys.get(i).and_then(ch) {
        match c.to_digit(10) {
            Some(d) if d > 0 || n.is_some() => {
                n = Some(n.unwrap_or(0).saturating_mul(10).saturating_add(d as usize));
                i += 1;
            }
            _ => break,
        }
    }
    (n, i)
}

pub(crate) fn mul(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(1).saturating_mul(b.unwrap_or(1))),
    }
}

/// The optional `"x` register prefix and count at the start of `keys`.
pub(crate) fn parse_prefix(keys: &[KeyInput]) -> Parse<(Option<char>, Option<usize>, usize)> {
    let mut i = 0;
    let mut reg = None;
    if keys.first().and_then(ch) == Some('"') {
        let Some(k) = keys.get(1) else {
            return Parse::More;
        };
        match ch(k) {
            Some(c) if valid_reg(c) => reg = Some(c),
            _ => return Parse::Bad,
        }
        i = 2;
    }
    let (count, i) = parse_count(keys, i);
    if i >= keys.len() {
        return Parse::More;
    }
    Parse::Done((reg, count, i))
}

/// Reads a Normal-mode command from `keys`.
pub(crate) fn parse(keys: &[KeyInput], recording: bool) -> Parse<Cmd> {
    let (reg, count, i) = match parse_prefix(keys) {
        Parse::Done(v) => v,
        Parse::More => return Parse::More,
        Parse::Bad => return Parse::Bad,
    };
    let rest = &keys[i..];
    let k = rest[0];
    let done = |act| Parse::Done(Cmd { reg, count, act });
    if ctrl_ch(&k) == Some('w') {
        return match rest.get(1) {
            None => Parse::More,
            Some(k2) => match ctrl_ch(k2).or_else(|| ch(k2)) {
                Some(c @ ('h' | 'w' | 'p' | 'l' | 'j' | 'k' | 'v' | 's' | 'c')) => {
                    let name = if k2.ctrl {
                        format!("<C-w><C-{c}>")
                    } else {
                        format!("<C-w>{c}")
                    };
                    done(Act::App(name))
                }
                _ => Parse::Bad,
            },
        };
    }
    if let Some(c) = ctrl_ch(&k) {
        let act = match c {
            'r' => Act::Redo,
            'a' => Act::Incr(1),
            'x' => Act::Incr(-1),
            'd' => Act::Scroll(Scroll::HalfDown),
            'u' => Act::Scroll(Scroll::HalfUp),
            'f' => Act::Scroll(Scroll::PageDown),
            'b' => Act::Scroll(Scroll::PageUp),
            'e' => Act::Scroll(Scroll::LineDown),
            'y' => Act::Scroll(Scroll::LineUp),
            'o' => Act::JumpOlder,
            'i' => Act::JumpNewer,
            'v' | 'q' => Act::Visual(VisualKind::Block),
            _ => return motion_cmd(rest, reg, count),
        };
        return done(act);
    }
    match k.code {
        KeyCode::Tab => return done(Act::JumpNewer),
        KeyCode::Delete => return done(Act::Op(Op::Delete, Target::Motion(Motion::Right))),
        KeyCode::PageDown => return done(Act::Scroll(Scroll::PageDown)),
        KeyCode::PageUp => return done(Act::Scroll(Scroll::PageUp)),
        KeyCode::Esc => return Parse::Bad,
        _ => {}
    }
    let Some(c) = ch(&k) else {
        return motion_cmd(rest, reg, count);
    };
    let second = || rest.get(1).copied();
    let need2 = |f: &dyn Fn(KeyInput) -> Option<Act>| -> Parse<Cmd> {
        match second() {
            None => Parse::More,
            Some(k2) => match f(k2) {
                Some(act) => Parse::Done(Cmd { reg, count, act }),
                None => Parse::Bad,
            },
        }
    };
    let op = |o| op_cmd(rest, 1, o, reg, count);
    match c {
        'd' => op(Op::Delete),
        'c' => op(Op::Change),
        'y' => op(Op::Yank),
        '>' => op(Op::Indent),
        '<' => op(Op::Outdent),
        '=' => op(Op::Reindent),
        'g' => match second().and_then(|k| ch(&k)) {
            None if rest.len() < 2 => Parse::More,
            Some('u') => op_cmd(rest, 2, Op::Lower, reg, count),
            Some('U') => op_cmd(rest, 2, Op::Upper, reg, count),
            Some('~') => op_cmd(rest, 2, Op::Toggle, reg, count),
            Some('c') => op_cmd(rest, 2, Op::Comment, reg, count),
            Some('J') => done(Act::Join { spaces: false }),
            Some('i') => done(Act::Insert(Ins::Gi)),
            Some('v') => done(Act::Reselect),
            Some(c @ ('t' | 'T' | 'd' | 'D')) => done(Act::App(format!("g{c}"))),
            Some('n') => done(Act::SelectMatch(true)),
            Some('N') => done(Act::SelectMatch(false)),
            Some('f') => done(Act::GotoFile),
            _ => motion_cmd(rest, reg, count),
        },
        'z' => need2(&|k| match k.code {
            KeyCode::Enter => Some(Act::Scroll(Scroll::Top)),
            _ => match ch(&k)? {
                'z' | '.' => Some(Act::Scroll(Scroll::Center)),
                't' => Some(Act::Scroll(Scroll::Top)),
                'b' | '-' => Some(Act::Scroll(Scroll::Bottom)),
                _ => None,
            },
        }),
        'Z' => need2(&|k| match ch(&k)? {
            'Z' => Some(Act::SaveQuit),
            'Q' => Some(Act::App("ZQ".into())),
            _ => None,
        }),
        'q' if recording => done(Act::StopRecord),
        'q' => need2(&|k| {
            ch(&k)
                .filter(|c| c.is_ascii_alphanumeric() || *c == '"')
                .map(Act::Record)
        }),
        '@' => need2(&|k| ch(&k).map(Act::Play)),
        'm' => need2(&|k| {
            ch(&k)
                .filter(|c| c.is_ascii_alphabetic() || matches!(c, '\'' | '`'))
                .map(Act::Mark)
        }),
        'r' => need2(&|k| match k.code {
            KeyCode::Enter => Some(Act::Replace('\n')),
            KeyCode::Tab => Some(Act::Replace('\t')),
            _ => ch(&k).map(Act::Replace),
        }),
        'x' => done(Act::Op(Op::Delete, Target::Motion(Motion::Right))),
        'X' => done(Act::Op(Op::Delete, Target::Motion(Motion::Left))),
        's' => done(Act::Op(Op::Change, Target::Motion(Motion::Right))),
        'S' => done(Act::Op(Op::Change, Target::Lines)),
        'D' => done(Act::Op(Op::Delete, Target::Motion(Motion::LineEnd))),
        'C' => done(Act::Op(Op::Change, Target::Motion(Motion::LineEnd))),
        'Y' => done(Act::Op(Op::Yank, Target::Motion(Motion::LineEnd))),
        'p' => done(Act::Put { before: false }),
        'P' => done(Act::Put { before: true }),
        'J' => done(Act::Join { spaces: true }),
        '~' => done(Act::Tilde),
        'u' => done(Act::Undo),
        'U' => done(Act::LineUndo),
        'R' => done(Act::ReplaceMode),
        '.' => done(Act::Dot),
        'i' => done(Act::Insert(Ins::I)),
        'a' => done(Act::Insert(Ins::A)),
        'I' => done(Act::Insert(Ins::BigI)),
        'A' => done(Act::Insert(Ins::BigA)),
        'o' => done(Act::Insert(Ins::O)),
        'O' => done(Act::Insert(Ins::BigO)),
        'v' => done(Act::Visual(VisualKind::Char)),
        'V' => done(Act::Visual(VisualKind::Line)),
        ':' | '/' | '?' => done(Act::Cmdline(c)),
        'K' => done(Act::App("K".into())),
        '&' => done(Act::SubRepeat),
        _ => motion_cmd(rest, reg, count),
    }
}

fn motion_cmd(rest: &[KeyInput], reg: Option<char>, count: Option<usize>) -> Parse<Cmd> {
    match motion::parse(rest) {
        Parse::Done((m, n)) if n == rest.len() => Parse::Done(Cmd {
            reg,
            count,
            act: Act::Move(m),
        }),
        Parse::Done(_) | Parse::Bad => Parse::Bad,
        Parse::More => Parse::More,
    }
}

/// An operator of `len` keys at the start of `rest`, then its target.
fn op_cmd(
    rest: &[KeyInput],
    len: usize,
    op: Op,
    reg: Option<char>,
    count: Option<usize>,
) -> Parse<Cmd> {
    let after = &rest[len..];
    let (c2, j) = parse_count(after, 0);
    let t = &after[j..];
    let Some(k) = t.first() else {
        return Parse::More;
    };
    let count = mul(count, c2);
    let done = |target| {
        Parse::Done(Cmd {
            reg,
            count,
            act: Act::Op(op, target),
        })
    };
    let last = ch(&rest[len - 1]);
    if ch(k).is_some() && ch(k) == last && t.len() == 1 {
        return done(Target::Lines);
    }
    if len == 2 && ch(k) == Some('g') {
        let Some(k2) = t.get(1) else {
            return Parse::More;
        };
        if ch(k2) == last && t.len() == 2 {
            return done(Target::Lines);
        }
    }
    match ch(k) {
        Some(c @ ('/' | '?')) if t.len() == 1 => return done(Target::Search(c == '?')),
        Some('g') => match t.get(1).and_then(ch) {
            None if t.len() < 2 => return Parse::More,
            Some(c @ ('n' | 'N')) if t.len() == 2 => return done(Target::Gn(c == 'n')),
            _ => {}
        },
        _ => {}
    }
    if matches!(ch(k), Some('i' | 'a')) {
        return match textobj::parse(t) {
            Parse::Done((o, n)) if n == t.len() => done(Target::Obj(o)),
            Parse::More => Parse::More,
            _ => Parse::Bad,
        };
    }
    match motion::parse(t) {
        Parse::Done((m, n)) if n == t.len() => done(Target::Motion(m)),
        Parse::More => Parse::More,
        _ => Parse::Bad,
    }
}

pub(crate) fn key(vm: &mut VimKeymap, ctx: &mut Ctx, k: KeyInput) {
    if k.code == KeyCode::Esc || matches!(ctrl_ch(&k), Some('[' | 'c')) {
        vm.eng.pending.clear();
        if vm.eng.one_shot {
            vm.eng.one_shot = false;
            vm.eng.mode = Mode::Insert;
        }
        return;
    }
    vm.eng.pending.push(k);
    let parsed = parse(&vm.eng.pending, vm.eng.recording.is_some());
    match parsed {
        Parse::More => {}
        Parse::Bad => vm.eng.pending.clear(),
        Parse::Done(cmd) => {
            vm.eng.pending.clear();
            exec(vm, ctx, cmd);
            if vm.eng.one_shot && vm.eng.mode == Mode::Normal {
                vm.eng.one_shot = false;
                vm.eng.mode = Mode::Insert;
            } else if vm.eng.mode != Mode::Normal && vm.eng.mode != Mode::Command {
                vm.eng.one_shot = false;
            }
        }
    }
}

/// Moves the cursor where a motion reached, keeping the jump list and the wanted column.
pub(crate) fn go(vm: &mut VimKeymap, buf: &mut Buf, r: Reach) {
    let cur = vm.cursor;
    if r.jump {
        push_jump(vm, buf, cur);
    }
    let p = buf.clamp(r.pos, false);
    vm.cursor = p;
    match r.want {
        Want::Keep => {}
        Want::Max => vm.want_col = usize::MAX,
        Want::Col => vm.want_col = p.col,
    }
}

/// The text an operator covers when it moves to `r` from `cur`, with Vim's rules for
/// exclusive motions that end at a line's start.
pub(crate) fn motion_range(buf: &mut Buf, cur: Pos, r: Reach) -> Range {
    let (a, b) = if r.pos < cur {
        (r.pos, cur)
    } else {
        (cur, r.pos)
    };
    match r.kind {
        MKind::Line => Range::Lines(a.line, b.line),
        MKind::Incl => {
            let bi = buf.idx(b);
            let end = if b.col < buf.line_len(b.line) {
                bi + buf.char_at(b).map_or(1, |c| c.len_utf8())
            } else {
                bi
            };
            Range::Chars(buf.idx(a), end)
        }
        MKind::Excl => {
            if b.col == 0 && b.line > a.line {
                let before: String = buf.line(a.line).chars().take(a.col).collect();
                if before.chars().all(|c| c == ' ' || c == '\t') {
                    return Range::Lines(a.line, b.line - 1);
                }
                let end = buf.line_start(b.line - 1) + buf.line_len_bytes(b.line - 1);
                return Range::Chars(buf.idx(a), end);
            }
            Range::Chars(buf.idx(a), buf.idx(b))
        }
    }
}

fn target_range(
    vm: &mut VimKeymap,
    ctx: &mut Ctx,
    op: Op,
    target: Target,
    count: Option<usize>,
) -> Option<Range> {
    let (mut buf, _, out, syntax) = ctx.parts();
    let cur = vm.cursor;
    let n = count.unwrap_or(1).max(1);
    match target {
        Target::Lines => {
            let last = (cur.line + n - 1).min(buf.last_line());
            Some(Range::Lines(cur.line, last))
        }
        Target::Obj(o) => match textobj::select(&mut buf, cur, o, n, syntax, vm.path.as_deref()) {
            Some(ObjRange::Chars(a, b)) => Some(Range::Chars(a, b)),
            Some(ObjRange::Lines(a, b)) => Some(Range::Lines(a, b)),
            None => {
                textobj::missing(vm, o);
                None
            }
        },
        Target::Gn(forward) => {
            let (a, b) = super::search::match_here(vm, &mut buf, forward, out)?;
            Some(Range::Chars(a, b))
        }
        Target::Search(_) => None,
        Target::Motion(m) => {
            if let (Op::Change, Motion::WordFwd(big)) = (op, m)
                && buf.char_at(cur).is_some_and(|c| c != ' ' && c != '\t')
            {
                let e = motion::end_word(&mut buf, cur, n, big, true, false);
                let r = Reach {
                    pos: e,
                    kind: MKind::Incl,
                    want: Want::Col,
                    jump: false,
                };
                return Some(motion_range(&mut buf, cur, r));
            }
            let r = motion::eval(vm, &mut buf, m, count, true, out, syntax)?;
            if r.jump {
                push_jump(vm, &mut buf, cur);
            }
            Some(motion_range(&mut buf, cur, r))
        }
    }
}

fn is_change(act: &Act) -> bool {
    match act {
        Act::Op(op, _) => *op != Op::Yank,
        Act::Put { .. } | Act::Join { .. } | Act::Replace(_) | Act::Tilde | Act::Incr(_) => true,
        _ => false,
    }
}

pub(crate) fn exec(vm: &mut VimKeymap, ctx: &mut Ctx, cmd: Cmd) {
    let n = cmd.count.unwrap_or(1).max(1);
    let cur = vm.cursor;
    let changes = is_change(&cmd.act);
    if changes
        || matches!(
            cmd.act,
            Act::Insert(_) | Act::ReplaceMode | Act::VisualRepeat(_)
        )
    {
        let mut buf = ctx.buf();
        cmds::note_line(vm, &mut buf);
    }
    match cmd.act.clone() {
        Act::Move(m) => {
            let (mut buf, _, out, syntax) = ctx.parts();
            if let Some(r) = motion::eval(vm, &mut buf, m, cmd.count, false, out, syntax) {
                go(vm, &mut buf, r);
            }
        }
        Act::Op(_, Target::Search(backward)) => {
            vm.eng.op_search = Some(cmd.clone());
            super::cmdline::open(vm, if backward { '?' } else { '/' }, "");
            return;
        }
        Act::Op(op, target) => {
            let Some(range) = target_range(vm, ctx, op, target, cmd.count) else {
                return;
            };
            run_op(vm, ctx, op, range, &cmd);
        }
        Act::Put { before } => put(vm, ctx, cmd.reg, before, n),
        Act::Join { spaces } => {
            if cur.line >= ctx.doc.line_count().saturating_sub(1) {
                return;
            }
            let (mut buf, edits, _, _) = ctx.parts();
            if let Some(p) = ops::join_lines(&mut buf, edits, cur.line, n.max(2), spaces) {
                set_cur(vm, &mut buf, p);
            }
        }
        Act::Replace(c) => {
            let (mut buf, edits, _, _) = ctx.parts();
            let len = buf.line_len(cur.line);
            if cur.col + n > len {
                return;
            }
            let a = buf.idx(cur);
            let b = buf.idx(Pos::new(cur.line, cur.col + n));
            let p = if c == '\n' {
                crate::buf::replace(edits, a, b, "\n");
                Pos::new(cur.line + 1, 0)
            } else {
                crate::buf::replace(edits, a, b, &c.to_string().repeat(n));
                Pos::new(cur.line, cur.col + n - 1)
            };
            set_cur(vm, &mut buf, p);
        }
        Act::Tilde => {
            let (mut buf, edits, out, _) = ctx.parts();
            let len = buf.line_len(cur.line);
            if len == 0 {
                return;
            }
            let e = (cur.col + n).min(len);
            let a = buf.idx(cur);
            let b = buf.idx(Pos::new(cur.line, e));
            ops::apply(
                vm,
                &mut buf,
                edits,
                out,
                Op::Toggle,
                Range::Chars(a, b),
                None,
                1,
            );
            set_cur(vm, &mut buf, Pos::new(cur.line, e.min(len - 1)));
        }
        Act::Undo | Act::Redo => {
            let action = if cmd.act == Act::Undo {
                VimAction::Undo
            } else {
                VimAction::Redo
            };
            for _ in 0..n.min(crate::state::MAX_REPEAT) {
                ctx.push(action.clone());
            }
        }
        Act::Dot => repeat_dot(vm, ctx, cmd.count),
        Act::Insert(kind) => start_insert(vm, ctx, kind, n, cmd.clone()),
        Act::Visual(kind) => {
            vm.eng.mode = Mode::Visual(kind);
            vm.anchor = Some(cur);
        }
        Act::Reselect => {
            if let Some((a, c, kind)) = vm.eng.last_visual {
                vm.eng.mode = Mode::Visual(kind);
                let mut buf = ctx.buf();
                let (a, c) = (buf.clamp(a, false), buf.clamp(c, false));
                vm.anchor = Some(a);
                vm.cursor = c;
            }
        }
        Act::Cmdline(c) => {
            let prefill = if c == ':' && cmd.count.is_some() && n > 1 {
                format!(".,.+{}", n - 1)
            } else {
                String::new()
            };
            super::cmdline::open(vm, c, &prefill);
        }
        Act::Record(c) => {
            vm.eng.recording = Some(c);
            vm.eng.rec_keys.clear();
            vm.message(format!("recording @{c}"));
        }
        Act::StopRecord => cmds::stop_record(vm),
        Act::Play(c) => cmds::play(vm, ctx, c, n),
        Act::Mark(c) => {
            let mut buf = ctx.buf();
            set_mark(vm, &mut buf, c, cur);
        }
        Act::Incr(d) => {
            let (mut buf, edits, _, _) = ctx.parts();
            if cmds::incr(vm, &mut buf, edits, d * n as i64).is_some() {
                let p = vm.cursor;
                set_mark(vm, &mut buf, '.', p);
            }
        }
        Act::Scroll(s) => cmds::scroll(vm, ctx, s, cmd.count),
        Act::App(keys) => ctx.push(VimAction::Ex { cmd: keys }),
        Act::SaveQuit => {
            ctx.push(VimAction::Save {
                path: None,
                force: false,
            });
            ctx.push(VimAction::Quit { force: false });
        }
        Act::JumpOlder => cmds::jump(vm, ctx, -(n as isize)),
        Act::JumpNewer => cmds::jump(vm, ctx, n as isize),
        Act::SubRepeat => super::ex::run_ex(vm, ctx, "s"),
        Act::ReplaceMode => super::replace::start(vm, n, cmd.clone()),
        Act::LineUndo => cmds::line_undo(vm, ctx),
        Act::SelectMatch(forward) => cmds::select_match(vm, ctx, forward),
        Act::GotoFile => cmds::goto_file(vm, ctx),
        Act::VisualRepeat(v) => super::visual::repeat(vm, ctx, v),
    }
    if changes && vm.eng.mode != Mode::Insert {
        vm.eng.dot = Some(Dot {
            cmd,
            keys: Vec::new(),
        });
    }
}

/// Runs operator `op` on `range` for `cmd`: one undo unit, or an insert session for `c`.
fn run_op(vm: &mut VimKeymap, ctx: &mut Ctx, op: Op, range: Range, cmd: &Cmd) {
    let (mut buf, edits, out, _) = ctx.parts();
    let entered = ops::apply(vm, &mut buf, edits, out, op, range, cmd.reg, 1);
    if entered {
        let dot = cmd.clone();
        if let Some(s) = &mut vm.eng.insert {
            s.dot = Some(dot);
        }
    }
    ops::finish_op(vm, &mut buf, op);
}

/// An operator whose `/` or `?` pattern arrived: it covers the text from the cursor to the
/// match, as an exclusive motion. `.` repeats it with the last search.
pub(crate) fn op_to_search(vm: &mut VimKeymap, ctx: &mut Ctx, cmd: Cmd) {
    let Act::Op(op, _) = cmd.act else { return };
    let n = cmd.count.unwrap_or(1).max(1);
    let (a, _) = {
        let (mut buf, _, out, _) = ctx.parts();
        let Some(found) = super::search::step_match(vm, &mut buf, false, n, out) else {
            return;
        };
        found
    };
    let cur = vm.cursor;
    let again = Cmd {
        act: Act::Op(op, Target::Motion(Motion::SearchNext { reverse: false })),
        ..cmd
    };
    let range = {
        let mut buf = ctx.buf();
        cmds::note_line(vm, &mut buf);
        let r = Reach {
            pos: buf.pos(a),
            kind: MKind::Excl,
            want: Want::Col,
            jump: true,
        };
        push_jump(vm, &mut buf, cur);
        motion_range(&mut buf, cur, r)
    };
    run_op(vm, ctx, op, range, &again);
    if op != Op::Yank && vm.eng.mode != Mode::Insert {
        vm.eng.dot = Some(Dot {
            cmd: again,
            keys: Vec::new(),
        });
    }
}

fn put(vm: &mut VimKeymap, ctx: &mut Ctx, reg: Option<char>, before: bool, n: usize) {
    let explicit_clip = matches!(reg, Some('+' | '*'));
    if explicit_clip {
        vm.eng.clip_paste = Some((before, n));
        ctx.push(VimAction::ClipboardRead {
            register: reg.unwrap(),
        });
        return;
    }
    match vm.reg(reg) {
        Some(r) => {
            let (mut buf, edits, _, _) = ctx.parts();
            put_reg(vm, &mut buf, edits, &r.text, r.linewise, before, n);
        }
        None => {
            let name = reg.unwrap_or('"');
            vm.error(format!("E353: Nothing in register {name}"));
        }
    }
}

fn start_insert(vm: &mut VimKeymap, ctx: &mut Ctx, kind: Ins, n: usize, cmd: Cmd) {
    let cur = vm.cursor;
    let session = match kind {
        Ins::O => InsKind::Below,
        Ins::BigO => InsKind::Above,
        _ => InsKind::Plain,
    };
    let (mut buf, edits, _, _) = ctx.parts();
    let to = match kind {
        Ins::I => Some(cur),
        Ins::A => {
            let len = buf.line_len(cur.line);
            Some(Pos::new(
                cur.line,
                if len == 0 { 0 } else { (cur.col + 1).min(len) },
            ))
        }
        Ins::BigI => {
            let col = buf.first_non_blank(cur.line);
            Some(Pos::new(cur.line, col))
        }
        Ins::BigA => {
            let len = buf.line_len(cur.line);
            Some(Pos::new(cur.line, len))
        }
        Ins::Gi => vm.eng.marks.get(&'^').map(|&b| buf.pos(b)).or(Some(cur)),
        Ins::O | Ins::BigO => None,
    };
    insert::start_session(vm, session, n, Some(cmd));
    match to {
        Some(p) => {
            let p = buf.clamp(p, true);
            insert::put(vm, p);
        }
        None => insert::open_line(vm, &mut buf, edits, kind == Ins::O),
    }
}

/// `.`: runs the last change again, with a new count when one is given.
fn repeat_dot(vm: &mut VimKeymap, ctx: &mut Ctx, count: Option<usize>) {
    let Some(dot) = vm.eng.dot.clone() else {
        return;
    };
    let mut cmd = dot.cmd.clone();
    if count.is_some() {
        cmd.count = count;
    }
    vm.eng.replaying += 1;
    exec(vm, ctx, cmd);
    if vm.eng.mode == Mode::Insert && vm.eng.insert.is_some() {
        ctx.flush(vm);
        let keys = dot.keys.clone();
        for k in &keys {
            let (mut buf, edits, out, _) = ctx.parts();
            insert::key(vm, &mut buf, edits, out, *k);
            drop((buf, edits, out));
            ctx.flush(vm);
        }
        insert::finish(vm, ctx);
    }
    vm.eng.replaying -= 1;
}
