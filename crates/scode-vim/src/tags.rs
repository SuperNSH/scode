//! Tag objects `it` and `at` for HTML and XML: the pair of tags around the cursor, nested
//! pairs matched by name, across lines.
//!
//! Ported from nsvim `crates/editor-core/src/vim/tags.rs` (MIT).
//!
//! SPDX-License-Identifier: MIT

use crate::buf::Buf;
use crate::state::Pos;

use super::textobj::ObjRange;

/// Tags are looked for this many bytes around the cursor at most.
const WINDOW: usize = 200_000;

/// HTML elements that never have a closing tag.
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];

#[derive(Clone, Debug)]
struct Tag {
    start: usize,
    end: usize,
    name: String,
    close: bool,
}

/// The tags in `text`, with byte offsets from `base`. Comments, doctypes and processing
/// instructions are skipped, and so are self-closing and void tags.
fn scan(text: &str, base: usize) -> Vec<Tag> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let at = |i: usize| chars.get(i).map_or(0, |&(b, _)| b);
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i].1;
        if c != '<' {
            i += 1;
            continue;
        }
        let rest = &chars[i + 1..];
        if matches!(rest.first(), Some((_, '!'))) && rest[1..].starts_with(&[(0, '-'), (0, '-')]) {
            let mut j = i + 4;
            while j + 2 < chars.len()
                && !(chars[j].1 == '-' && chars[j + 1].1 == '-' && chars[j + 2].1 == '>')
            {
                j += 1;
            }
            i = j + 3;
            continue;
        }
        if matches!(rest.first(), Some((_, '!' | '?'))) {
            while i < chars.len() && chars[i].1 != '>' {
                i += 1;
            }
            continue;
        }
        let close = rest.first().is_some_and(|(_, c)| *c == '/');
        let mut j = i + 1 + usize::from(close);
        let name_start = j;
        while j < chars.len()
            && (chars[j].1.is_alphanumeric() || matches!(chars[j].1, ':' | '_' | '-' | '.'))
        {
            j += 1;
        }
        if j == name_start {
            i += 1;
            continue;
        }
        let name: String = chars[name_start..j].iter().map(|&(_, c)| c).collect();
        let mut quote: Option<char> = None;
        while j < chars.len() {
            match (quote, chars[j].1) {
                (None, '"' | '\'') => quote = Some(chars[j].1),
                (Some(q), c) if c == q => quote = None,
                (None, '>') => break,
                _ => {}
            }
            j += 1;
        }
        if j >= chars.len() {
            break;
        }
        let self_close =
            chars[j - 1].1 == '/' || VOID.contains(&name.to_ascii_lowercase().as_str());
        if !self_close || close {
            out.push(Tag {
                start: base + at(i),
                end: base + at(j) + 1,
                name,
                close,
            });
        }
        i = j + 1;
    }
    out
}

/// Pairs each closing tag with the nearest open tag of its name; unmatched tags are dropped.
fn pairs(tags: &[Tag]) -> Vec<(Tag, Tag)> {
    let mut stack: Vec<Tag> = Vec::new();
    let mut out = Vec::new();
    for t in tags {
        if !t.close {
            stack.push(t.clone());
            continue;
        }
        if let Some(k) = stack.iter().rposition(|o| o.name == t.name) {
            let open = stack[k].clone();
            stack.truncate(k);
            out.push((open, t.clone()));
        }
    }
    out
}

/// `it` and `at` around `cur`; `count` 2 takes the pair around that one.
pub(crate) fn object(buf: &mut Buf, cur: Pos, inner: bool, count: usize) -> Option<ObjRange> {
    let at = buf.idx(cur);
    // why: the window's ends must sit on char starts, or every tag offset is off by the
    // bytes the slice dropped.
    let a = buf.floor(at.saturating_sub(WINDOW));
    let b = buf.floor(at + WINDOW);
    let text = buf.slice(a, b);
    let mut around: Vec<(Tag, Tag)> = pairs(&scan(&text, a))
        .into_iter()
        .filter(|(o, c)| o.start <= at && at < c.end)
        .collect();
    around.sort_by_key(|p| std::cmp::Reverse(p.0.start));
    let (open, close) = around.get(count.max(1) - 1)?;
    Some(if inner {
        ObjRange::Chars(open.end, close.start)
    } else {
        ObjRange::Chars(open.start, close.end)
    })
}
