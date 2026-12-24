//! `/`, `?`, `n`, `N`, `*` and `#`, and the matches the view highlights.
//!
//! Ported from nsvim `crates/editor-core/src/vim/search.rs` (MIT).
//!
//! SPDX-License-Identifier: MIT

use crate::buf::Buf;
use crate::regex::Regex;
use crate::state::{Pos, Search, VimAction, VimKeymap};

/// The byte ranges of the matches on lines `first_line..=last_line`, for highlighting. A
/// pattern that overruns its budget highlights nothing on that line.
pub(crate) fn search_matches(
    buf: &mut Buf,
    re: &Regex,
    first_line: usize,
    last_line: usize,
) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut chars = Vec::new();
    for l in first_line..=last_line.min(buf.last_line()) {
        let start = buf.line_start(l);
        buf.line_chars(l, &mut chars);
        let line = buf.line_to_string(l);
        let Ok(ms) = line_matches(buf, re, l, &mut chars) else {
            continue;
        };
        let mut bytes = line.char_indices().peekable();
        let mut col = 0usize;
        let mut byte_of = |target: usize| {
            while col < target {
                if bytes.next().is_some() {
                    col += 1;
                } else {
                    break;
                }
            }
            bytes.peek().map_or(line.len(), |&(b, _)| b)
        };
        out.extend(
            ms.into_iter()
                .map(|(a, b)| (start + byte_of(a), start + byte_of(b))),
        );
    }
    out
}

/// The char ranges of the matches on line `l`. `chars` is scratch space, reused across lines.
fn line_matches(
    buf: &mut Buf,
    re: &Regex,
    l: usize,
    chars: &mut Vec<char>,
) -> Result<Vec<(usize, usize)>, String> {
    let text = buf.line_to_string(l);
    if !re.try_is_match_line(&text)? {
        return Ok(Vec::new());
    }
    buf.line_chars(l, chars);
    Ok(re
        .find_all(chars)?
        .into_iter()
        .map(|m| (m.start, m.end))
        .collect())
}

/// The byte range of char columns `[a, b)` on line `l`.
fn byte_range(buf: &mut Buf, l: usize, a: usize, b: usize) -> (usize, usize) {
    let start = buf.line_start(l);
    let text = buf.line_to_string(l);
    (
        start + crate::buf::byte_at_col(&text, a),
        start + crate::buf::byte_at_col(&text, b),
    )
}

/// A found match: its byte range and whether the search wrapped.
type Hit = ((usize, usize), bool);

/// The next match after (or before) `from`, wrapping around the text: the match, and
/// whether a line overran the pattern's budget (such lines match nothing).
fn find(buf: &mut Buf, re: &Regex, from: Pos, backward: bool) -> (Option<Hit>, bool) {
    let n = buf.last_line() + 1;
    let mut chars = Vec::new();
    let mut overran = false;
    for step in 0..=n {
        let (l, wrapped) = if backward {
            ((from.line + n - step % n) % n, step > from.line)
        } else {
            ((from.line + step) % n, from.line + step > n - 1)
        };
        let ms = match line_matches(buf, re, l, &mut chars) {
            Ok(ms) => ms,
            Err(_) => {
                overran = true;
                continue;
            }
        };
        let hit = if backward {
            if step == 0 {
                ms.iter().rev().find(|m| m.0 < from.col).copied()
            } else if step == n {
                ms.iter().rev().find(|m| m.0 >= from.col).copied()
            } else {
                ms.last().copied()
            }
        } else if step == 0 {
            ms.iter().find(|m| m.0 > from.col).copied()
        } else if step == n {
            ms.iter().find(|m| m.0 <= from.col).copied()
        } else {
            ms.first().copied()
        };
        if let Some((a, b)) = hit {
            return (Some((byte_range(buf, l, a, b), wrapped)), overran);
        }
    }
    (None, overran)
}

/// Searches `count` times for the last pattern, in its direction or the other way when
/// `reverse`. Sets the message and returns the match's byte range.
pub(crate) fn step_match(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    reverse: bool,
    count: usize,
    out: &mut Vec<VimAction>,
) -> Option<(usize, usize)> {
    let pat = vm.search.pattern.clone();
    if pat.is_empty() {
        vm.error("E35: No previous regular expression");
        return None;
    }
    let re = compile(vm, &pat)?;
    let backward = vm.search.backward != reverse;
    let mut p = vm.cursor;
    let mut wrapped = false;
    let mut hit = None;
    for _ in 0..count.max(1) {
        match find(buf, &re, p, backward) {
            (Some(((a, b), w)), _) => {
                p = buf.pos(a);
                wrapped |= w;
                hit = Some((a, b));
            }
            (None, true) => {
                vm.error(crate::regex::E363);
                return None;
            }
            (None, false) => {
                vm.error(format!("E486: Pattern not found: {pat}"));
                return None;
            }
        }
    }
    let range = found(hit, vm, out, backward)?;
    let pat = vm.search.pattern.clone();
    if wrapped {
        vm.message(if backward {
            "search hit TOP, continuing at BOTTOM"
        } else {
            "search hit BOTTOM, continuing at TOP"
        });
    } else {
        vm.message(format!(
            "{}{pat}",
            if vm.search.backward { '?' } else { '/' }
        ));
    }
    Some(range)
}

fn found(
    range: Option<(usize, usize)>,
    vm: &mut VimKeymap,
    out: &mut Vec<VimAction>,
    backward: bool,
) -> Option<(usize, usize)> {
    let range = range?;
    vm.opts.hlsearch = true;
    out.push(VimAction::Search {
        pattern: vm.search.pattern.clone(),
        backward,
    });
    Some(range)
}

/// [`step_match`]'s start.
pub(crate) fn step(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    reverse: bool,
    count: usize,
    out: &mut Vec<VimAction>,
) -> Option<Pos> {
    let (a, _) = step_match(vm, buf, reverse, count, out)?;
    Some(buf.pos(a))
}

pub(crate) fn compile(vm: &mut VimKeymap, pat: &str) -> Option<Regex> {
    match Regex::with_case(pat, vm.case(), vm.opts.magic) {
        Ok(re) => Some(re),
        Err(e) => {
            vm.error(e);
            None
        }
    }
}

/// `*` and `#`: searches for the keyword under or after the cursor. `whole` adds `\<` `\>`.
pub(crate) fn star(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    backward: bool,
    whole: bool,
    count: usize,
    out: &mut Vec<VimAction>,
) -> Option<Pos> {
    let cur = vm.cursor;
    let line: Vec<char> = buf.line(cur.line).chars().collect();
    let kw = |c: char| c.is_alphanumeric() || c == '_';
    let mut s = cur.col.min(line.len());
    while s < line.len() && !kw(line[s]) {
        s += 1;
    }
    if s >= line.len() {
        vm.error("E348: No string under cursor");
        return None;
    }
    while s > 0 && kw(line[s - 1]) {
        s -= 1;
    }
    let mut e = s;
    while e < line.len() && kw(line[e]) {
        e += 1;
    }
    let word: String = line[s..e].iter().collect();
    let pattern = if whole { format!("\\<{word}\\>") } else { word };
    vm.search = Search { pattern, backward };
    vm.cursor = Pos::new(cur.line, s);
    let found = step(vm, buf, false, count, out);
    if found.is_none() {
        vm.cursor = cur;
    }
    found
}

/// `gn` and `dgn`: the match under the cursor, else the next one (the one before for `gN`),
/// wrapping around the text. Its byte range.
pub(crate) fn match_here(
    vm: &mut VimKeymap,
    buf: &mut Buf,
    forward: bool,
    out: &mut Vec<VimAction>,
) -> Option<(usize, usize)> {
    let pat = vm.search.pattern.clone();
    if pat.is_empty() {
        vm.error("E35: No previous regular expression");
        return None;
    }
    let re = compile(vm, &pat)?;
    let cur = vm.cursor;
    let overran = match line_matches(buf, &re, cur.line, &mut Vec::new()) {
        Ok(ms) => {
            let here = if forward {
                ms.iter()
                    .find(|m| m.1 > cur.col || (m.0 == cur.col && m.1 == m.0))
            } else {
                ms.iter().rev().find(|m| m.0 <= cur.col)
            };
            if let Some(&(a, b)) = here {
                return found(Some(byte_range(buf, cur.line, a, b)), vm, out, false);
            }
            false
        }
        Err(_) => true,
    };
    let (hit, overran_there) = find(buf, &re, cur, !forward);
    match hit {
        Some((m, _)) => found(Some(m), vm, out, !forward),
        None if overran || overran_there => {
            vm.error(crate::regex::E363);
            None
        }
        None => {
            vm.error(format!("E486: Pattern not found: {pat}"));
            None
        }
    }
}
