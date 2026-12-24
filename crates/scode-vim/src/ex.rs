//! Ex commands: what runs after `:`, with ranges such as `%`, `'<,'>` and `.,+3`.
//!
//! Ported from nsvim `crates/editor-core/src/vim/ex.rs` (MIT). Paths are passed to the app
//! verbatim (`~` and project-relative), nothing touches the file system.
//!
//! SPDX-License-Identifier: MIT

use crate::buf::{Buf, Ctx, replace};
use crate::key::{KeyCode, KeyInput};
use crate::operator as ops;
use crate::regex::Regex;
use crate::state::{Mode, Pos, VimAction, VimKeymap};

use super::engine::{dispatch, get_mark, push_jump, set_cur};
use super::options;

type Res = Result<(), String>;

/// The Ex commands that are the app's, passed through as [`VimAction::Ex`] verbatim.
const APP_COMMANDS: &[&str] = &[
    "bn",
    "bnext",
    "bp",
    "bprevious",
    "bprev",
    "bN",
    "bNext",
    "bd",
    "bdelete",
    "bw",
    "bwipeout",
    "b",
    "buffer",
    "ls",
    "buffers",
    "files",
    "ene",
    "enew",
    "vs",
    "vsp",
    "vsplit",
    "sp",
    "split",
    "Find",
    "find",
    "Files",
    "Projects",
    "Project",
    "Open",
    "cd",
    "chdir",
    "NewFile",
    "Create",
    "Touch",
    "Mkdir",
    "NewFolder",
    "Move",
    "Delete",
    "Remove",
    "Grep",
    "grep",
    "rg",
    "Explore",
    "Ex",
    "Tree",
    "Rename",
    "rename",
    "CodeAction",
    "codeaction",
    "ca",
    "Format",
    "format",
    "Settings",
    "settings",
    "Setup",
    "Update",
    "Keys",
    "keys",
    "h",
    "help",
    "Commands",
];

/// Runs an Ex command line (without its `:`) and returns what the app must do.
pub fn run_ex(vm: &mut VimKeymap, ctx: &mut Ctx, line: &str) {
    if let Err(e) = run(vm, ctx, line) {
        vm.error(e);
    }
}

/// Splits `name[!] args`. Names are letters, or a run of one of `&<>=!#`.
fn split_cmd(s: &str) -> (&str, bool, &str) {
    let n = s.chars().take_while(|c| c.is_ascii_alphabetic()).count();
    let n = if n > 0 {
        n
    } else {
        match s.chars().next() {
            Some(c @ ('<' | '>')) => s.chars().take_while(|x| *x == c).count(),
            Some('&') => s.chars().take_while(|x| *x == '&').count(),
            Some('=' | '#' | '!') => 1,
            _ => 0,
        }
    };
    let (name, rest) = s.split_at(n);
    let (bang, rest) = match rest.strip_prefix('!') {
        Some(r) if !name.is_empty() => (true, r),
        _ => (false, rest),
    };
    let rest = if matches!(name, "s" | "substitute" | "g" | "global" | "v" | "vglobal") {
        rest
    } else {
        rest.trim_start()
    };
    (name, bang, rest)
}

fn run(vm: &mut VimKeymap, ctx: &mut Ctx, line: &str) -> Res {
    let s = line.trim_start_matches([' ', ':', '\t']);
    if s.is_empty() {
        return Ok(());
    }
    let (range, rest) = parse_range(vm, ctx, s)?;
    let (name, bang, args) = split_cmd(rest.trim_start());
    let (args, after) = split_bar(name, args);
    let cur_line = vm.cursor.line;
    let r = range.unwrap_or((cur_line, cur_line));
    let last = ctx.doc.line_count().saturating_sub(1);
    let whole = (0, last);
    match name {
        "!" => {
            let cmd = args.trim();
            if cmd.is_empty() {
                return Err("E471: Argument required".into());
            }
            match range {
                Some((a, b)) => ctx.push(VimAction::Filter {
                    first: a.min(b),
                    last: a.max(b),
                    cmd: cmd.to_string(),
                }),
                None => ctx.push(VimAction::Shell(cmd.to_string())),
            }
        }
        "" => {
            if let Some((_, b)) = range {
                let mut buf = ctx.buf();
                let cur = vm.cursor;
                push_jump(vm, &mut buf, cur);
                let col = buf.first_non_blank(b);
                set_cur(vm, &mut buf, Pos::new(b, col));
            }
        }
        "w" | "write" | "sav" | "saveas" => {
            let args = args.trim_start();
            if let Some(cmd) = args.strip_prefix('!') {
                return Err(format!("E: :w !{} cannot pipe the buffer yet", cmd.trim()));
            }
            if range.is_some() {
                return Err(if bang {
                    "E: partial writes are not supported".into()
                } else {
                    "E140: Use ! to write partial buffer".into()
                });
            }
            ctx.push(VimAction::Save {
                path: path(args),
                force: bang,
            });
        }
        "wa" | "wall" => ctx.push(VimAction::SaveAll),
        "wq" | "x" | "xit" | "exi" | "exit" => {
            ctx.push(VimAction::Save {
                path: path(args),
                force: bang,
            });
            ctx.push(VimAction::Quit { force: bang });
        }
        "q" | "quit" | "clo" | "close" => ctx.push(VimAction::Quit { force: bang }),
        "qa" | "qall" | "quita" | "quitall" => ctx.push(VimAction::QuitAll { force: bang }),
        "wqa" | "wqall" | "xa" | "xall" => {
            ctx.push(VimAction::SaveAll);
            ctx.push(VimAction::QuitAll { force: false });
        }
        "e" | "edit" => match path(args) {
            Some(p) => ctx.push(VimAction::Open(p)),
            None => ctx.push(VimAction::Reload),
        },
        "marks" => {
            let mut buf = ctx.buf();
            vm.message(list_marks(vm, &mut buf));
        }
        "delm" | "delmarks" => del_marks(vm, args, bang)?,
        "noh" | "nohlsearch" => vm.opts.hlsearch = false,
        "se" | "set" | "setl" | "setlocal" => options::set(vm, ctx, args)?,
        "u" | "undo" | "red" | "redo" => ctx.push(if name.starts_with('u') {
            VimAction::Undo
        } else {
            VimAction::Redo
        }),
        "k" | "mark" | "ma" => {
            let mut buf = ctx.buf();
            let c = args
                .trim()
                .chars()
                .next()
                .ok_or("E471: Argument required")?;
            let line = r.1.min(buf.last_line());
            let col = buf.first_non_blank(line);
            super::engine::set_mark(vm, &mut buf, c, Pos::new(line, col));
        }
        "s" | "substitute" | "&" | "&&" => {
            let args = match name {
                "&&" => "&",
                "&" => "",
                _ => args,
            };
            substitute(vm, ctx, r, args)?;
        }
        "g" | "global" | "v" | "vglobal" => {
            let r = range.unwrap_or(whole);
            global(vm, ctx, r, args, bang || name.starts_with('v'))?;
        }
        "d" | "de" | "del" | "delete" => {
            let (reg, count) = reg_count(args);
            let (a, b) = with_count(ctx, r, count);
            line_op(vm, ctx, ops::Op::Delete, a, b, reg, 1);
        }
        "y" | "ya" | "yank" => {
            let (reg, count) = reg_count(args);
            let (a, b) = with_count(ctx, r, count);
            let (mut buf, _, out, _) = ctx.parts();
            let text = ops::lines_text(&mut buf, a, b);
            super::engine::store(vm, out, reg, text, true, true);
            drop((buf, out));
            if b - a + 1 > 2 {
                vm.message(format!("{} lines yanked", b - a + 1));
            }
        }
        "pu" | "put" => {
            let reg = args.chars().next();
            let Some(text) = vm.reg(reg).map(|r| r.text) else {
                return Err("E353: Nothing in register".into());
            };
            let (mut buf, edits, out, _) = ctx.parts();
            let above = bang || (s.starts_with('0') && !s.starts_with("0,"));
            let (first, col) = put_lines_at(&mut buf, edits, r.1, &text, above);
            drop((buf, edits, out));
            let mut buf = ctx.buf();
            set_cur(vm, &mut buf, Pos::new(first, col));
        }
        "m" | "mo" | "move" => {
            let dest = dest(vm, ctx, args)?;
            let (a, b) = r;
            let (mut buf, edits, _, _) = ctx.parts();
            let moved = ops::lines_text(&mut buf, a, b);
            if !ops::move_range(&mut buf, edits, a, b, dest) {
                return Err("E134: Cannot move a range of lines into itself".into());
            }
            drop((buf, edits));
            let mut buf = ctx.buf();
            let line = if dest > b { dest - 1 } else { dest + (b - a) };
            let col = leading_col(&moved, b - a);
            set_cur(vm, &mut buf, Pos::new(line, col));
        }
        "t" | "co" | "copy" => {
            let dest = dest(vm, ctx, args)?;
            let (a, b) = r;
            let (mut buf, edits, _, _) = ctx.parts();
            let text = ops::lines_text(&mut buf, a, b);
            let first = if dest == 0 {
                put_lines_at(&mut buf, edits, 0, &text, true).0
            } else {
                put_lines_at(&mut buf, edits, dest - 1, &text, false).0
            };
            let line = first + (b - a);
            let col = leading_col(&text, line - first);
            set_cur(vm, &mut buf, Pos::new(line, col));
        }
        "j" | "join" => {
            let (a, b) = if r.0 == r.1 { (r.0, r.0 + 1) } else { r };
            let (mut buf, edits, _, _) = ctx.parts();
            if let Some(p) = ops::join_lines(&mut buf, edits, a, b - a + 1, !bang) {
                set_cur(vm, &mut buf, p);
            }
        }
        n if n.starts_with('>') || n.starts_with('<') => {
            let (a, b) = r;
            let (mut buf, edits, _, _) = ctx.parts();
            ops::shift_lines(vm, &mut buf, edits, a, b, n.starts_with('>'), n.len());
            let col = buf.first_non_blank(b);
            set_cur(vm, &mut buf, Pos::new(b, col));
        }
        "sor" | "sort" => {
            let (a, b) = range.unwrap_or(whole);
            sort(vm, ctx, a, b, bang, args);
        }
        "norm" | "normal" => {
            let lines: Vec<usize> = match range {
                Some((a, b)) => (a..=b).collect(),
                None => vec![cur_line],
            };
            for l in lines.into_iter().rev() {
                if l > ctx.doc.line_count().saturating_sub(1) {
                    continue;
                }
                vm.cursor = Pos::new(l, 0);
                vm.want_col = 0;
                normal(vm, ctx, args);
            }
        }
        _ => {
            if (name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                || APP_COMMANDS.contains(&name))
                && !name.is_empty()
            {
                ctx.push(VimAction::Ex {
                    cmd: s.trim().to_string(),
                });
            } else {
                return Err(format!("E492: Not an editor command: {}", s.trim()));
            }
        }
    }
    if let Some(after) = after {
        return run(vm, ctx, after);
    }
    Ok(())
}

/// The commands whose argument is a file name, so an unescaped `|` in it starts the next
/// command (`:w|q`). Elsewhere the bar belongs to the command.
const FILE_ARGS: &[&str] = &[
    "w", "write", "sav", "saveas", "wq", "x", "xit", "exi", "exit", "e", "edit",
];

/// Splits `args` at its first unescaped `|` when `name` takes a file name; `\|` is a bar.
fn split_bar<'a>(name: &str, args: &'a str) -> (&'a str, Option<&'a str>) {
    if !FILE_ARGS.contains(&name) {
        return (args, None);
    }
    let mut esc = false;
    for (i, c) in args.char_indices() {
        match c {
            '\\' => esc = true,
            '|' if !esc => return (&args[..i], Some(&args[i + 1..])),
            _ => esc = false,
        }
    }
    (args, None)
}

/// The first non-blank column of line `k` of `text` (whole lines ending in `\n`).
fn leading_col(text: &str, k: usize) -> usize {
    text.split('\n')
        .nth(k)
        .unwrap_or("")
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .count()
}

/// A file argument, verbatim (`~` and relative paths are the app's to resolve).
fn path(args: &str) -> Option<String> {
    match args.trim() {
        "" => None,
        a => Some(a.to_string()),
    }
}

/// An optional register name and count after `:d` or `:y`.
fn reg_count(args: &str) -> (Option<char>, Option<usize>) {
    let a = args.trim();
    let mut chars = a.chars();
    let reg = match chars.clone().next() {
        Some(c) if !c.is_ascii_digit() => {
            chars.next();
            Some(c)
        }
        _ => None,
    };
    let count = chars.as_str().trim().parse().ok();
    (reg, count)
}

fn with_count(ctx: &Ctx, r: (usize, usize), count: Option<usize>) -> (usize, usize) {
    let last = ctx.doc.line_count().saturating_sub(1);
    match count {
        Some(n) if n > 0 => (r.1, (r.1 + n - 1).min(last)),
        _ => (r.0, r.1.min(last)),
    }
}

/// Runs an operator on whole lines, as `:d` does.
fn line_op(
    vm: &mut VimKeymap,
    ctx: &mut Ctx,
    op: ops::Op,
    a: usize,
    b: usize,
    reg: Option<char>,
    times: usize,
) {
    let (mut buf, edits, out, _) = ctx.parts();
    ops::apply(
        vm,
        &mut buf,
        edits,
        out,
        op,
        ops::Range::Lines(a, b),
        reg,
        times,
    );
    ops::finish_op(vm, &mut buf, op);
}

/// The destination of `:m` and `:t`: the line to go below, 1-based, 0 for the top.
fn dest(vm: &mut VimKeymap, ctx: &mut Ctx, args: &str) -> Result<usize, String> {
    let (addr, _) = parse_addr(vm, ctx, args.trim())?;
    let a = addr.ok_or("E14: Invalid address")?;
    Ok((a + 1).max(0) as usize)
}

/// A line range at the start of a command, 0-based, and the rest of the text.
type RangeParse<'a> = Result<(Option<(usize, usize)>, &'a str), String>;

fn parse_range<'a>(vm: &mut VimKeymap, ctx: &mut Ctx, s: &'a str) -> RangeParse<'a> {
    let last = ctx.doc.line_count().saturating_sub(1);
    if let Some(r) = s.strip_prefix('%') {
        return Ok((Some((0, last)), r));
    }
    let (a, rest) = parse_addr(vm, ctx, s)?;
    let Some(a) = a else { return Ok((None, rest)) };
    let clamp = |x: isize| x.clamp(0, last as isize) as usize;
    if let Some(sep) = rest.chars().next().filter(|c| matches!(c, ',' | ';')) {
        if sep == ';' {
            let mut buf = ctx.buf();
            set_cur(vm, &mut buf, Pos::new(clamp(a), 0));
        }
        let (b, r2) = parse_addr(vm, ctx, &rest[1..])?;
        let b = b.unwrap_or(vm.cursor.line as isize);
        let (x, y) = (clamp(a.min(b)), clamp(a.max(b)));
        return Ok((Some((x, y)), r2));
    }
    Ok((Some((clamp(a), clamp(a))), rest))
}

/// One address: `.`, `$`, a number, `'x`, `/pat/`, `?pat?`, with `+N` and `-N` offsets.
/// Line `0` is -1.
fn parse_addr<'a>(
    vm: &mut VimKeymap,
    ctx: &mut Ctx,
    s: &'a str,
) -> Result<(Option<isize>, &'a str), String> {
    let cur = vm.cursor.line as isize;
    let last = ctx.doc.line_count().saturating_sub(1) as isize;
    let mut rest = s;
    let mut base: Option<isize> = None;
    let first = rest.chars().next();
    match first {
        Some('.') => {
            base = Some(cur);
            rest = &rest[1..];
        }
        Some('$') => {
            base = Some(last);
            rest = &rest[1..];
        }
        Some(c) if c.is_ascii_digit() => {
            let n = rest.chars().take_while(|c| c.is_ascii_digit()).count();
            let v: isize = rest[..n].parse().map_err(|_| "E16: Invalid range")?;
            base = Some(v - 1);
            rest = &rest[n..];
        }
        Some('\'') => {
            let m = rest[1..].chars().next().ok_or("E20: Mark not set")?;
            let p = {
                let mut buf = ctx.buf();
                get_mark(vm, &mut buf, m).ok_or("E20: Mark not set")?
            };
            base = Some(p.line as isize);
            rest = &rest[1 + m.len_utf8()..];
        }
        Some(d @ ('/' | '?')) => {
            let body = &rest[1..];
            let end = body.find(d).unwrap_or(body.len());
            let pat = &body[..end];
            rest = if end < body.len() {
                &body[end + 1..]
            } else {
                ""
            };
            let re = Regex::with_case(pat, vm.case(), vm.opts.magic)?;
            let n = last + 1;
            let mut buf = ctx.buf();
            let mut hit = None;
            for k in 1..=n {
                let l = if d == '/' {
                    (cur + k).rem_euclid(n)
                } else {
                    (cur - k).rem_euclid(n)
                } as usize;
                if re.try_is_match_line(buf.line(l))? {
                    hit = Some(l);
                    break;
                }
            }
            base = Some(hit.ok_or_else(|| format!("E486: Pattern not found: {pat}"))? as isize);
        }
        _ => {}
    }
    loop {
        let sign = match rest.chars().next() {
            Some('+') => 1,
            Some('-') => -1,
            _ => break,
        };
        rest = &rest[1..];
        let n = rest.chars().take_while(|c| c.is_ascii_digit()).count();
        let v: isize = if n == 0 {
            1
        } else {
            rest[..n].parse().unwrap_or(1)
        };
        rest = &rest[n..];
        base = Some(base.unwrap_or(cur) + sign * v);
    }
    match base {
        Some(b) if b > last => return Ok((Some(last), rest)),
        Some(b) if b < -1 => return Err("E16: Invalid range".into()),
        _ => {}
    }
    Ok((base, rest))
}

/// Splits at the next `delim` not escaped by `\`. `\delim` becomes `delim`. Other escapes stay.
fn split_at_delim(s: &str, delim: char) -> (String, Option<&str>) {
    let mut out = String::new();
    let mut it = s.char_indices();
    while let Some((i, c)) = it.next() {
        if c == '\\' {
            match it.next() {
                Some((_, n)) if n == delim => out.push(n),
                Some((_, n)) => {
                    out.push('\\');
                    out.push(n);
                }
                None => out.push('\\'),
            }
        } else if c == delim {
            return (out, Some(&s[i + c.len_utf8()..]));
        } else {
            out.push(c);
        }
    }
    (out, None)
}

/// Inserts `text` (whole lines) below or above `line`. Returns the first new line and its
/// first non-blank column.
fn put_lines_at(
    buf: &mut Buf,
    edits: &mut Vec<crate::state::Edit>,
    line: usize,
    text: &str,
    above: bool,
) -> (usize, usize) {
    super::engine::put_lines(buf, edits, line, text, above)
}

fn substitute(vm: &mut VimKeymap, ctx: &mut Ctx, r: (usize, usize), args: &str) -> Res {
    let (pat, rep, flags) = if args.trim().is_empty() || args.starts_with([' ', '&']) {
        let (p, rp, f) = vm
            .eng
            .last_sub
            .clone()
            .ok_or("E35: No previous regular expression")?;
        let keep = args.trim().starts_with('&');
        (
            p,
            rp,
            if keep {
                f
            } else {
                args.trim().trim_start_matches('&').to_string()
            },
        )
    } else {
        let delim = args.chars().next().unwrap_or('/');
        if delim.is_alphanumeric() || delim == '\\' || delim == '"' || delim == '|' {
            return Err("E146: Regular expressions can't be delimited by letters".into());
        }
        let (pat, rest) = split_at_delim(&args[delim.len_utf8()..], delim);
        let (rep, rest) = match rest {
            Some(r) => {
                let (rep, rest) = split_at_delim(r, delim);
                (rep, rest.unwrap_or(""))
            }
            None => (String::new(), ""),
        };
        let pat = if pat.is_empty() {
            vm.search.pattern.clone()
        } else {
            pat
        };
        (pat, rep, rest.to_string())
    };
    if pat.is_empty() {
        return Err("E35: No previous regular expression".into());
    }
    let fl: String = flags
        .chars()
        .take_while(|c| !c.is_ascii_digit() && *c != ' ')
        .collect();
    let count: Option<usize> = flags[fl.len()..].trim().parse().ok();
    let global = fl.contains('g') ^ vm.opts.gdefault;
    let count_only = fl.contains('n');
    let confirm = fl.contains('c') && !count_only;
    let quiet = fl.contains('e');
    let icase = if fl.contains('i') {
        Some(true)
    } else if fl.contains('I') {
        Some(false)
    } else {
        vm.case()
    };
    let re = Regex::with_case(&pat, icase, vm.opts.magic)?;
    let last = ctx.doc.line_count().saturating_sub(1);
    let (mut a, mut b) = r;
    if let Some(n) = count {
        a = b;
        b = (b + n.max(1) - 1).min(last);
    }
    vm.eng.last_sub = Some((pat.clone(), rep.clone(), fl.clone()));
    vm.search.pattern = pat.clone();
    vm.opts.hlsearch = true;
    if confirm {
        if super::confirm::start(vm, ctx, re, rep, global, a, b) {
            return Ok(());
        }
        return if quiet {
            Ok(())
        } else {
            Err(format!("E486: Pattern not found: {pat}"))
        };
    }
    let mut subs = 0;
    let mut lines = 0;
    let mut last_line = None;
    let mut added_total = 0usize;
    let (mut buf, edits, _, _) = ctx.parts();
    let mut text = Vec::new();
    for l in a..=b {
        if l > buf.last_line() {
            break;
        }
        buf.line_chars(l, &mut text);
        let line = buf.line_to_string(l);
        if !re.may_start(&line) {
            continue;
        }
        let ms: Vec<crate::regex::Match> = if global {
            re.find_all(&text)?
        } else {
            re.find_at(&text, 0)?.into_iter().collect()
        };
        if ms.is_empty() {
            continue;
        }
        subs += ms.len();
        lines += 1;
        if count_only {
            continue;
        }
        let start = buf.line_start(l);
        let mut added = 0usize;
        for m in &ms {
            let rep = expand(&rep, &text, m);
            added += rep.matches('\n').count();
            let a = start + crate::buf::byte_at_col(&line, m.start);
            let b = start + crate::buf::byte_at_col(&line, m.end);
            replace(edits, a, b, &rep);
        }
        added_total += added;
        last_line = Some(l + added_total);
    }
    drop((buf, edits));
    if subs == 0 {
        return if quiet {
            Ok(())
        } else {
            Err(format!("E486: Pattern not found: {pat}"))
        };
    }
    if count_only {
        vm.message(format!(
            "{subs} match{} on {lines} line{}",
            if subs == 1 { "" } else { "es" },
            if lines == 1 { "" } else { "s" }
        ));
        return Ok(());
    }
    if let Some(l) = last_line {
        let mut buf = ctx.buf();
        let col = buf.first_non_blank(l.min(buf.last_line()));
        let l = l.min(buf.last_line());
        set_cur(vm, &mut buf, Pos::new(l, col));
    }
    if subs > 1 {
        vm.message(format!(
            "{subs} substitutions on {lines} line{}",
            if lines == 1 { "" } else { "s" }
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Upper,
    Lower,
}

/// The replacement text for match `m`: `&` and `\0` the whole match, `\1`-`\9` its groups,
/// `\r` and `\n` a line break, `\t` a tab, and `\u` `\l` `\U` `\L` `\e` for case.
pub(crate) fn expand(rep: &str, text: &[char], m: &crate::regex::Match) -> String {
    let mut out = String::new();
    let mut one: Option<Case> = None;
    let mut all: Option<Case> = None;
    let whole: String = text[m.start..m.end].iter().collect();
    let group = |i: usize| -> String {
        match m.groups.get(i).copied().flatten() {
            Some((a, b)) => text[a..b].iter().collect(),
            None => String::new(),
        }
    };
    let mut it = rep.chars();
    while let Some(c) = it.next() {
        match c {
            '&' => push_case(&mut out, &whole, &mut one, all),
            '\\' => match it.next() {
                Some('&') => push_case(&mut out, "&", &mut one, all),
                Some('0') => push_case(&mut out, &whole, &mut one, all),
                Some(d @ '1'..='9') => {
                    push_case(&mut out, &group(d as usize - '1' as usize), &mut one, all)
                }
                Some('n' | 'r') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('u') => one = Some(Case::Upper),
                Some('l') => one = Some(Case::Lower),
                Some('U') => all = Some(Case::Upper),
                Some('L') => all = Some(Case::Lower),
                Some('e' | 'E') => all = None,
                Some(o) => push_case(&mut out, &o.to_string(), &mut one, all),
                None => out.push('\\'),
            },
            c => push_case(&mut out, &c.to_string(), &mut one, all),
        }
    }
    out
}

fn push_case(out: &mut String, s: &str, one: &mut Option<Case>, all: Option<Case>) {
    for c in s.chars() {
        match one.take().or(all) {
            Some(Case::Upper) => out.extend(c.to_uppercase()),
            Some(Case::Lower) => out.extend(c.to_lowercase()),
            None => out.push(c),
        }
    }
}

fn global(vm: &mut VimKeymap, ctx: &mut Ctx, r: (usize, usize), args: &str, invert: bool) -> Res {
    let delim = args.chars().next().ok_or("E476: Invalid command")?;
    let (pat, rest) = split_at_delim(&args[delim.len_utf8()..], delim);
    let cmd = rest.unwrap_or("").trim().to_string();
    let cmd = if cmd.is_empty() { "p".to_string() } else { cmd };
    let pat = if pat.is_empty() {
        vm.search.pattern.clone()
    } else {
        pat
    };
    if pat.is_empty() {
        return Err("E35: No previous regular expression".into());
    }
    let re = Regex::with_case(&pat, vm.case(), vm.opts.magic)?;
    let lines: Vec<usize> = {
        let mut buf = ctx.buf();
        let mut lines = Vec::new();
        let mut overran = false;
        for l in r.0..=r.1.min(buf.last_line()) {
            match re.try_is_match_line(buf.line(l)) {
                Ok(hit) => {
                    if hit != invert {
                        lines.push(l);
                    }
                }
                Err(_) => overran = true,
            }
        }
        if lines.is_empty() && overran {
            return Err(crate::regex::E363.to_owned());
        }
        lines
    };
    vm.search.pattern = pat.clone();
    vm.opts.hlsearch = true;
    if lines.is_empty() {
        return Err(if invert {
            format!("Pattern found in every line: {pat}")
        } else {
            format!("E486: Pattern not found: {pat}")
        });
    }
    if cmd == "p" || cmd == "print" {
        vm.message(format!("{} matching lines", lines.len()));
        return Ok(());
    }
    let before = ctx.doc.line_count();
    let syntax = ctx.syntax;
    let text = {
        let buf = ctx.buf();
        let len = buf.len_bytes();
        buf.slice(0, len)
    };
    let mut shadow = crate::global::Shadow::new(text);
    let marks = std::mem::take(&mut vm.eng.marks);
    let pending: Vec<usize> = {
        let mut buf = ctx.buf();
        lines.iter().map(|&l| buf.idx(Pos::new(l, 0))).collect()
    };
    run_tracked(vm, ctx, &mut shadow, syntax, pending, &cmd);
    vm.eng.marks = marks;
    ctx.flush(vm);
    let after = ctx.doc.line_count();
    if before > after + 2 {
        vm.message(format!("{} fewer lines", before - after));
    } else if after > before + 2 {
        vm.message(format!("{} more lines", after - before));
    }
    Ok(())
}

/// `:g`'s second pass: `cmd` runs on each marked line of `shadow`, a private copy of the
/// text, from the top down; the copy's changed regions then go into `ctx` as one undo unit.
fn run_tracked(
    vm: &mut VimKeymap,
    ctx: &mut Ctx,
    shadow: &mut crate::global::Shadow,
    syntax: Option<&scode_syntax::Document>,
    pending: Vec<usize>,
    cmd: &str,
) {
    let mut sctx = Ctx::new(shadow, syntax);
    sctx.track = Some(crate::global::Tracker::new(pending));
    while let Some(p) = sctx.track.as_mut().and_then(|t| t.next()) {
        let pos = {
            let mut buf = sctx.buf();
            buf.pos(p)
        };
        vm.cursor = pos;
        vm.want_col = 0;
        let _ = run(vm, &mut sctx, cmd);
        sctx.flush(vm);
        ctx.out.append(&mut sctx.out);
    }
    let edits = match sctx.track.take() {
        Some(t) => t.finish(&*sctx.doc),
        None => Vec::new(),
    };
    ctx.edits.extend(edits);
}

fn sort(vm: &mut VimKeymap, ctx: &mut Ctx, a: usize, b: usize, reverse: bool, args: &str) {
    let (mut buf, edits, _, _) = ctx.parts();
    let b = b.min(buf.last_line());
    let mut lines: Vec<String> = (a..=b).map(|l| buf.line_to_string(l)).collect();
    let icase = args.contains('i');
    let numeric = args.contains('n');
    let num = |s: &str| -> i64 {
        let d: String = s
            .chars()
            .skip_while(|c| !c.is_ascii_digit() && *c != '-')
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        d.parse().unwrap_or(i64::MIN)
    };
    if numeric {
        lines.sort_by_key(|l| num(l));
    } else if icase {
        lines.sort_by_key(|l| l.to_lowercase());
    } else {
        lines.sort();
    }
    if reverse {
        lines.reverse();
    }
    if args.contains('u') {
        lines.dedup_by(|x, y| {
            if icase {
                x.to_lowercase() == y.to_lowercase()
            } else {
                x == y
            }
        });
    }
    ops::replace_line_text(&mut buf, edits, a, b, &lines);
    set_cur(vm, &mut buf, Pos::new(a, 0));
}

/// `:marks`: every mark set, on one line.
fn list_marks(vm: &VimKeymap, buf: &mut Buf) -> String {
    let parts: Vec<String> = vm
        .eng
        .marks
        .iter()
        .filter(|(c, _)| {
            c.is_ascii_lowercase() || matches!(c, '\'' | '.' | '^' | '<' | '>' | '[' | ']' | '"')
        })
        .map(|(&c, &b)| {
            let p = buf.pos(b);
            format!("{c} {}:{}", p.line + 1, p.col)
        })
        .collect();
    if parts.is_empty() {
        "no marks set".into()
    } else {
        format!("mark line:col  {}", parts.join("  "))
    }
}

/// `:delmarks a b c-e` and `:delmarks!` (every lowercase mark).
fn del_marks(vm: &mut VimKeymap, args: &str, bang: bool) -> Res {
    let mut names: Vec<char> = Vec::new();
    if bang {
        names.extend('a'..='z');
    }
    let chars: Vec<char> = args.chars().filter(|c| !c.is_whitespace()).collect();
    let mut i = 0;
    while i < chars.len() {
        if i + 2 < chars.len() && chars[i + 1] == '-' {
            names.extend(chars[i]..=chars[i + 2]);
            i += 3;
        } else {
            names.push(chars[i]);
            i += 1;
        }
    }
    if names.is_empty() {
        return Err("E471: Argument required".into());
    }
    for c in names {
        vm.eng.marks.remove(&c);
    }
    Ok(())
}

/// `:normal`: types `keys` in Normal mode, then ends any insert or selection they left open.
fn normal(vm: &mut VimKeymap, ctx: &mut Ctx, keys: &str) {
    if vm.eng.replaying > 20 {
        return;
    }
    vm.eng.mode = Mode::Normal;
    vm.eng.replaying += 1;
    for c in keys.chars() {
        let k = if c == '\n' {
            KeyInput::plain(KeyCode::Enter)
        } else {
            KeyInput::ch(c)
        };
        dispatch(vm, ctx, k);
        ctx.flush(vm);
    }
    if vm.eng.mode != Mode::Normal {
        dispatch(vm, ctx, KeyInput::plain(KeyCode::Esc));
    }
    vm.eng.pending.clear();
    vm.eng.replaying -= 1;
}
