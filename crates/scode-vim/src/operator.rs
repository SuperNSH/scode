//! Operators and the line edits they share: delete, change, yank, shift, case, comment,
//! join, move and put.
//!
//! Ported from nsvim `crates/editor-core/src/vim/ops.rs` (MIT).
//!
//! SPDX-License-Identifier: MIT

use crate::buf::{Buf, replace, replace_lines};
use crate::state::{Edit, Mode, Pos, VimAction, VimKeymap};

use super::engine::{set_cur, set_mark, store};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
    Reindent,
    Lower,
    Upper,
    Toggle,
    Comment,
}

/// Text an operator works on, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Range {
    /// Bytes `[a, b)`.
    Chars(usize, usize),
    /// Lines `first..=last`.
    Lines(usize, usize),
    /// Char columns `c0..=c1` of lines `first..=last`. `c1 == usize::MAX` reaches each line's end.
    Block {
        first: usize,
        last: usize,
        c0: usize,
        c1: usize,
    },
}

impl Range {
    /// The lines the range touches.
    pub(crate) fn lines(self, buf: &mut Buf) -> (usize, usize) {
        match self {
            Range::Lines(a, b) => (a, b),
            Range::Block { first, last, .. } => (first, last),
            Range::Chars(a, b) => {
                let first = buf.pos(a).line;
                let last = if b > a { buf.pos(b - 1).line } else { first };
                (first, last)
            }
        }
    }
}

/// The byte span on line `l` of char columns `c0..=c1`, `c1` of `usize::MAX` reaching the end.
pub(crate) fn block_span(buf: &mut Buf, l: usize, c0: usize, c1: usize) -> Option<(usize, usize)> {
    let len = buf.line_len(l);
    if c0 >= len {
        return None;
    }
    let e = c1.saturating_add(1).min(len);
    Some((buf.idx(Pos::new(l, c0)), buf.idx(Pos::new(l, e))))
}

/// Runs `op` on `range`. `times` is how far `>` and `<` shift. Returns true when the operator
/// left the keymap in Insert mode (`c`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    out: &mut Vec<VimAction>,
    op: Op,
    range: Range,
    reg: Option<char>,
    times: usize,
) -> bool {
    let cur = vm.cursor;
    match op {
        Op::Delete => {
            delete(vm, buf, edits, out, range, reg);
            report_lines(vm, range, "fewer lines");
        }
        Op::Yank => {
            let (text, linewise) = range_text(buf, range);
            store(vm, out, reg, text, linewise, true);
            let to = match range {
                Range::Chars(a, _) => buf.pos(a),
                Range::Lines(a, _) => {
                    let len = buf.line_len(a);
                    Pos::new(
                        a,
                        if a == cur.line {
                            cur.col
                        } else {
                            cur.col.min(len)
                        },
                    )
                }
                Range::Block { first, c0, .. } => Pos::new(first, c0),
            };
            set_cur(vm, buf, to);
            report_lines(vm, range, "lines yanked");
        }
        Op::Change => {
            change(vm, buf, edits, out, range, reg);
            return true;
        }
        Op::Indent | Op::Outdent => {
            let (a, b) = range.lines(buf);
            shift_lines(vm, buf, edits, a, b, op == Op::Indent, times.max(1));
            let n = b - a + 1;
            if n > 2 {
                let sign = if op == Op::Indent { '>' } else { '<' };
                vm.message(format!(
                    "{n} lines {sign}ed {} time{}",
                    times.max(1),
                    if times > 1 { "s" } else { "" }
                ));
            }
            let col = buf.first_non_blank(a);
            set_cur(vm, buf, Pos::new(a, col));
        }
        Op::Reindent => {
            let (a, b) = range.lines(buf);
            reindent(vm, buf, edits, a, b);
            let col = buf.first_non_blank(a);
            set_cur(vm, buf, Pos::new(a, col));
        }
        Op::Lower | Op::Upper | Op::Toggle => {
            map_case(buf, edits, range, op);
            let to = match range {
                Range::Chars(a, _) => buf.pos(a),
                Range::Lines(a, _) => Pos::new(a, if a == cur.line { cur.col } else { 0 }),
                Range::Block { first, c0, .. } => Pos::new(first, c0),
            };
            set_cur(vm, buf, to);
        }
        Op::Comment => {
            let (a, b) = range.lines(buf);
            toggle_comment(vm, buf, edits, a, b);
            set_cur(vm, buf, Pos::new(a, cur.col));
        }
    }
    false
}

fn report_lines(vm: &mut VimKeymap, range: Range, what: &str) {
    if let Range::Lines(a, b) = range {
        let n = b - a + 1;
        if n > 2 {
            vm.message(format!("{n} {what}"));
        }
    }
}

/// The text of a range, and whether it is whole lines.
pub(crate) fn range_text(buf: &mut Buf, range: Range) -> (String, bool) {
    match range {
        Range::Chars(a, b) => (buf.slice(a, b), false),
        Range::Lines(a, b) => (lines_text(buf, a, b), true),
        Range::Block {
            first,
            last,
            c0,
            c1,
        } => {
            let parts: Vec<String> = (first..=last)
                .map(|l| {
                    let line = buf.line_to_string(l);
                    let chars: Vec<char> = line.chars().collect();
                    let s = c0.min(chars.len());
                    let e = c1.saturating_add(1).min(chars.len());
                    chars[s..e.max(s)].iter().collect()
                })
                .collect();
            (parts.join("\n"), false)
        }
    }
}

/// Lines `a..=b` as register text: each line and its `\n`.
pub(crate) fn lines_text(buf: &mut Buf, a: usize, b: usize) -> String {
    let mut s = String::new();
    for l in a..=b.min(buf.last_line()) {
        s.push_str(buf.line(l));
        s.push('\n');
    }
    s
}

/// The bytes to remove to delete lines `a..=b` whole. The last line without a `\n` takes the
/// `\n` before it instead.
pub(crate) fn line_span(buf: &mut Buf, a: usize, b: usize) -> (usize, usize) {
    let start = buf.idx(Pos::new(a, 0));
    if b + 1 < buf.rope_lines() {
        (start, buf.line_start(b + 1))
    } else {
        let end = buf.len_bytes();
        (if start > 0 { start - 1 } else { start }, end)
    }
}

/// Deletes lines `a..=b` and returns their text.
pub(crate) fn delete_lines(buf: &mut Buf, edits: &mut Vec<Edit>, a: usize, b: usize) -> String {
    let text = lines_text(buf, a, b);
    let (s, e) = line_span(buf, a, b);
    replace(edits, s, e, "");
    text
}

/// Replaces the text of lines `a..=b` (not their line ends) with `lines`, one or more.
pub(crate) fn replace_line_text(
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    a: usize,
    b: usize,
    lines: &[String],
) {
    replace_lines(buf, edits, a, b, lines);
}

fn delete(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    out: &mut Vec<VimAction>,
    range: Range,
    reg: Option<char>,
) {
    let (text, linewise) = range_text(buf, range);
    if matches!(range, Range::Chars(a, b) if a == b) {
        return;
    }
    store(vm, out, reg, text, linewise, false);
    let to = match range {
        Range::Chars(a, b) => {
            replace(edits, a, b, "");
            buf.pos(a)
        }
        Range::Lines(a, b) => {
            let count = buf.line_count();
            delete_lines(buf, edits, a, b);
            // why: a deleted line is gone for `U` too, as in Vim; `U` must not rewrite the
            // line that took its place.
            vm.eng.uline = None;
            let l = a.min(count.saturating_sub(b - a + 1).saturating_sub(1));
            let orig = if l >= a { b + 1 + (l - a) } else { l };
            let col = buf.first_non_blank(orig.min(buf.last_line()));
            Pos::new(l, col)
        }
        Range::Block {
            first,
            last,
            c0,
            c1,
        } => {
            delete_block(buf, edits, first, last, c0, c1);
            Pos::new(first, c0)
        }
    };
    set_cur(vm, buf, to);
}

pub(crate) fn delete_block(
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    first: usize,
    last: usize,
    c0: usize,
    c1: usize,
) -> usize {
    let mut gone_from_first = 0;
    for l in first..=last {
        if let Some((s, e)) = block_span(buf, l, c0, c1) {
            if l == first {
                gone_from_first = buf.slice(s, e).chars().count();
            }
            replace(edits, s, e, "");
        }
    }
    gone_from_first
}

fn change(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    out: &mut Vec<VimAction>,
    range: Range,
    reg: Option<char>,
) {
    match range {
        Range::Chars(a, b) => {
            if a < b {
                let text = buf.slice(a, b);
                store(vm, out, reg, text, false, false);
                replace(edits, a, b, "");
            }
            let p = buf.pos(a);
            enter(vm, p);
        }
        Range::Lines(a, b) => {
            let text = lines_text(buf, a, b);
            let indent = buf.indent_of(a);
            store(vm, out, reg, text, true, false);
            replace_lines(buf, edits, a, b, std::slice::from_ref(&indent));
            let col = indent.chars().count();
            enter(vm, Pos::new(a, col));
        }
        Range::Block {
            first,
            last,
            c0,
            c1,
        } => {
            let (text, _) = range_text(buf, range);
            store(vm, out, reg, text, false, false);
            let gone = delete_block(buf, edits, first, last, c0, c1);
            let after = buf.line_len(first) - gone;
            super::visual::start_block_insert(vm, buf, edits, first, last, c0, false, false, after);
        }
    }
}

fn enter(vm: &mut VimKeymap, p: Pos) {
    vm.eng.mode = Mode::Insert;
    vm.cursor = p;
    vm.want_col = p.col;
    if vm.eng.insert.is_none() {
        super::insert::start_session(vm, super::insert::InsKind::Plain, 1, None);
    }
}

/// Adds or removes one indent level, `times` times, on lines `a..=b`. Empty lines stay empty.
pub(crate) fn shift_lines(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    a: usize,
    b: usize,
    right: bool,
    times: usize,
) {
    let unit = vm.indent_unit();
    let tw = vm.opts.tab_width.max(1);
    let times = times.clamp(1, crate::state::MAX_SHIFT);
    for l in a..=b.min(buf.last_line()) {
        let line = buf.line_to_string(l);
        if line.is_empty() {
            continue;
        }
        let new = if right {
            format!("{}{line}", unit.repeat(times))
        } else {
            let mut s = line.as_str();
            for _ in 0..times {
                if let Some(r) = s.strip_prefix('\t') {
                    s = r;
                } else {
                    let n = s.chars().take(tw).take_while(|c| *c == ' ').count();
                    s = &s[n..];
                }
            }
            s.to_string()
        };
        if new != line {
            replace_lines(buf, edits, l, l, &[new]);
        }
    }
}

/// `=`: each line gets the indent the line above it ended with, one level more after an
/// opening bracket and one less before a closing one. The indents are followed down the
/// range as they are computed, so a whole block nests.
fn reindent(vm: &mut VimKeymap, buf: &mut Buf, edits: &mut Vec<Edit>, a: usize, b: usize) {
    let unit = vm.indent_unit();
    let opens = |s: &str| s.trim_end().ends_with(['{', '(', '[']);
    let mut indent = String::new();
    let mut prev_opens = false;
    for p in (0..a).rev() {
        let t = buf.line_to_string(p);
        if !t.trim().is_empty() {
            indent = t.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
            prev_opens = opens(&t);
            break;
        }
    }
    for l in a..=b.min(buf.last_line()) {
        let line = buf.line_to_string(l);
        let body = line.trim_start();
        if body.is_empty() {
            continue;
        }
        indent = indent
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        if prev_opens {
            indent.push_str(&unit);
        }
        if body.starts_with(['}', ')', ']']) {
            for _ in 0..unit.chars().count() {
                if indent.ends_with([' ', '\t']) {
                    indent.pop();
                }
            }
        }
        let new = format!("{indent}{body}");
        if new != line {
            replace_lines(buf, edits, l, l, &[new]);
        }
        prev_opens = opens(body);
    }
}

fn case_map(s: &str, op: Op) -> String {
    match op {
        Op::Lower => s.to_lowercase(),
        Op::Upper => s.to_uppercase(),
        _ => s
            .chars()
            .flat_map(|c| -> Vec<char> {
                if c.is_lowercase() {
                    c.to_uppercase().collect()
                } else {
                    c.to_lowercase().collect()
                }
            })
            .collect(),
    }
}

fn map_case(buf: &mut Buf, edits: &mut Vec<Edit>, range: Range, op: Op) {
    match range {
        Range::Chars(a, b) => {
            let s = buf.slice(a, b);
            let new = case_map(&s, op);
            if new != s {
                replace(edits, a, b, &new);
            }
        }
        Range::Lines(a, b) => {
            for l in a..=b {
                let s = buf.line_to_string(l);
                let new = case_map(&s, op);
                if new != s {
                    replace_lines(buf, edits, l, l, &[new]);
                }
            }
        }
        Range::Block {
            first,
            last,
            c0,
            c1,
        } => {
            for l in first..=last {
                if let Some((s, e)) = block_span(buf, l, c0, c1) {
                    let t = buf.slice(s, e);
                    let new = case_map(&t, op);
                    if new != t {
                        replace(edits, s, e, &new);
                    }
                }
            }
        }
    }
}

/// The line comment token for a file, by its extension or name.
#[must_use]
pub fn comment_token(path: Option<&str>) -> &'static str {
    let Some(path) = path else { return "//" };
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_lowercase();
    match name.as_str() {
        "makefile" | "gnumakefile" | "dockerfile" | "containerfile" | ".gitignore" | ".bashrc"
        | ".zshrc" | ".profile" | ".bash_profile" | ".env" | ".editorconfig" | "cmakelists.txt"
        | "justfile" | "pkgbuild" => return "#",
        _ => {}
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or_default();
    match ext {
        "py" | "pyi" | "sh" | "bash" | "zsh" | "fish" | "toml" | "yaml" | "yml" | "rb" | "conf"
        | "cfg" | "pl" | "pm" | "r" | "cmake" | "mk" | "nix" | "ex" | "exs" | "jl" | "tf"
        | "tfvars" | "ps1" | "psm1" | "env" | "desktop" | "gitignore" | "dockerfile" | "awk"
        | "tcl" | "coffee" | "cr" | "nim" | "gd" => "#",
        "lua" | "sql" | "hs" | "elm" | "ada" | "adb" | "ads" | "purs" => "--",
        "lisp" | "clj" | "cljs" | "cljc" | "edn" | "el" | "scm" | "rkt" | "ini" | "asm" | "s" => {
            ";"
        }
        "tex" | "sty" | "erl" | "hrl" | "m" => "%",
        "vim" => "\"",
        _ => "//",
    }
}

/// Comments lines `first..=last` out, or back in when every non-blank one is commented.
pub(crate) fn toggle_comment(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    first: usize,
    last: usize,
) {
    let token = comment_token(vm.path.as_deref());
    let cur = vm.cursor;
    let last = last.min(buf.last_line());
    let (first, last) = (first.min(last), last.max(first));
    let lines: Vec<String> = (first..=last).map(|l| buf.line_to_string(l)).collect();
    let code: Vec<&String> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
    if code.is_empty() {
        return;
    }
    let commented = code.iter().all(|l| l.trim_start().starts_with(token));
    let min_indent = code
        .iter()
        .map(|l| l.chars().take_while(|c| *c == ' ' || *c == '\t').count())
        .min()
        .unwrap_or(0);
    for (i, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let new = if commented {
            let lead = line.len() - line.trim_start().len();
            let rest = &line[lead + token.len()..];
            let rest = rest.strip_prefix(' ').unwrap_or(rest);
            format!("{}{rest}", &line[..lead])
        } else {
            let head: String = line.chars().take(min_indent).collect();
            let tail: String = line.chars().skip(min_indent).collect();
            format!("{head}{token} {tail}")
        };
        replace_lines(buf, edits, first + i, first + i, &[new]);
    }
    let p = buf.clamp(cur, vm.eng.mode == Mode::Insert);
    vm.cursor = p;
}

/// Moves lines `first..=last` one line down or up, with the cursor and selection.
pub(crate) fn move_lines(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    _out: &mut Vec<VimAction>,
    first: usize,
    last: usize,
    down: bool,
) {
    let lastline = buf.last_line();
    let (first, last) = (first.min(last), last.max(first).min(lastline));
    if (down && last >= lastline) || (!down && first == 0) {
        return;
    }
    let dest = if down { last + 2 } else { first - 1 };
    move_range(buf, edits, first, last, dest);
    let shift = |p: Pos| Pos::new(if down { p.line + 1 } else { p.line - 1 }, p.col);
    vm.cursor = shift(vm.cursor);
    if let Some(a) = vm.anchor {
        vm.anchor = Some(shift(a));
    }
}

/// `:m`: moves lines `a..=b` to below line `dest` (1-based, 0 for the top), as a deletion
/// and an insertion, so the lines between keep their identity. Returns false when `dest` is
/// inside the range.
pub(crate) fn move_range(
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    a: usize,
    b: usize,
    dest: usize,
) -> bool {
    if dest == a || dest == b + 1 {
        return true;
    }
    if dest > a && dest <= b {
        return false;
    }
    let moved = lines_text(buf, a, b);
    let (s, e) = line_span(buf, a, b);
    replace(edits, s, e, "");
    let below = dest.checked_sub(1);
    let at = match below {
        None => Some(0),
        Some(l) if l + 1 < buf.line_count() || buf.ends_with_nl() => Some(buf.line_start(l + 1)),
        Some(_) => None,
    };
    match at {
        Some(at) => replace(edits, at, at, &moved),
        None => replace(
            edits,
            buf.len_bytes(),
            buf.len_bytes(),
            &format!("\n{}", moved.trim_end_matches('\n')),
        ),
    }
    true
}

/// `J` and `gJ`: joins `n` lines (at least two) from `first`, as one edit. Returns the join
/// point of the last join.
pub(crate) fn join_lines(
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    first: usize,
    n: usize,
    spaces: bool,
) -> Option<Pos> {
    let joins = (n.max(2) - 1).min(buf.last_line().saturating_sub(first));
    if joins == 0 {
        return None;
    }
    let mut cur = buf.line_to_string(first);
    let mut at = None;
    for k in 0..joins {
        let next = buf.line_to_string(first + 1 + k);
        let len = cur.chars().count();
        if spaces {
            let lead = next.chars().take_while(|c| *c == ' ' || *c == '\t').count();
            let rest: String = next.chars().skip(lead).collect();
            let sep = if rest.is_empty()
                || rest.starts_with(')')
                || cur.is_empty()
                || cur.ends_with([' ', '\t'])
            {
                ""
            } else {
                " "
            };
            let col = if sep.is_empty() && rest.is_empty() {
                len.saturating_sub(1)
            } else {
                len
            };
            at = Some(Pos::new(first, col));
            cur.push_str(sep);
            cur.push_str(&rest);
        } else {
            at = Some(Pos::new(
                first,
                len.saturating_sub(if next.is_empty() { 1 } else { 0 }),
            ));
            cur.push_str(&next);
        }
    }
    let last_line = first + joins;
    let start = buf.line_start(first);
    let end = buf.line_start(last_line) + buf.line_len_bytes(last_line);
    replace(edits, start, end, &cur);
    at
}

/// Runs `op` on `range` and keeps the change for `.`: the cursor goes to where the operator
/// left it, and the `.` mark follows.
pub(crate) fn finish_op(vm: &mut VimKeymap, buf: &mut Buf, op: Op) {
    if op != Op::Yank {
        let p = vm.cursor;
        set_mark(vm, buf, '.', p);
    }
}
