//! `:g`, `:g!` and `:v`: Vim's two passes. The matching lines are found once, then the
//! command runs on each of them in order, on the text as the earlier runs left it: a line a
//! command deleted is skipped, and one it moved is still found. The commands edit a private
//! copy of the text ([`Shadow`]); the changed regions land in the document as one undo unit
//! once the last command has run.
//!
//! SPDX-License-Identifier: MIT

use std::collections::VecDeque;

use scode_proto::{ByteChange, EolKind, ScodeResult};

use crate::doc::{VimDoc, vim_line_count};
use crate::state::Edit;

/// A line a command removed: its position is unknown afterwards.
const GONE: usize = usize::MAX;
const CHUNK: usize = 8 * 1024;

/// The whole text as a plain string, with its line starts.
pub(crate) struct Shadow {
    text: String,
    starts: Vec<usize>,
}

impl Shadow {
    pub fn new(text: String) -> Shadow {
        let mut s = Shadow {
            starts: Vec::new(),
            text,
        };
        s.index();
        s
    }

    fn index(&mut self) {
        self.starts.clear();
        self.starts.push(0);
        self.starts.extend(
            self.text
                .bytes()
                .enumerate()
                .filter(|(_, b)| *b == b'\n')
                .map(|(i, _)| i + 1),
        );
    }

    /// Keeps `starts` true after `[s, e)` became `inserted`.
    fn reindex(&mut self, s: usize, e: usize, inserted: &str) {
        let had_s = self.starts.binary_search(&s).is_ok();
        let lo = self.starts.partition_point(|&b| b < s);
        let (lo, hi) = if s == e {
            (lo + usize::from(had_s), lo + usize::from(had_s))
        } else {
            (lo, self.starts.partition_point(|&b| b < e))
        };
        let mut fresh = Vec::new();
        if s < e && had_s {
            fresh.push(s);
        }
        fresh.extend(
            inserted
                .bytes()
                .enumerate()
                .filter(|(_, b)| *b == b'\n')
                .map(|(i, _)| s + i + 1),
        );
        let delta = inserted.len() as isize - (e - s) as isize;
        let kept = lo + fresh.len();
        self.starts.splice(lo..hi, fresh);
        for b in &mut self.starts[kept..] {
            *b = (*b as isize + delta) as usize;
        }
    }
}

impl VimDoc for Shadow {
    fn len_bytes(&self) -> usize {
        self.text.len()
    }
    fn line_count(&self) -> usize {
        let last = self.text.chars().next_back();
        vim_line_count(self.starts.len(), self.text.len(), last)
    }
    fn line_start(&self, line: usize) -> usize {
        self.starts.get(line).copied().unwrap_or(self.text.len())
    }
    fn line_slice(&self, line: usize) -> String {
        let a = self.line_start(line);
        let b = self.text[a..].find('\n').map_or(self.text.len(), |n| a + n);
        self.text[a..b].to_owned()
    }
    fn slice_bytes(&self, start: usize, end: usize) -> String {
        let (a, b) = (start.min(end), start.max(end));
        let a = floor(&self.text, a);
        let b = floor(&self.text, b);
        self.text[a..b].to_owned()
    }
    fn char_at(&self, byte: usize) -> Option<char> {
        self.text.get(byte..).and_then(|t| t.chars().next())
    }
    fn char_before(&self, byte: usize) -> Option<char> {
        self.text.get(..byte).and_then(|t| t.chars().next_back())
    }
    fn is_char_boundary(&self, byte: usize) -> bool {
        self.text.is_char_boundary(byte)
    }
    fn first_non_blank(&self, line: usize) -> usize {
        self.line_slice(line)
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .count()
    }
    fn eol_kind(&self) -> EolKind {
        EolKind::Lf
    }
    fn edit(&mut self, changes: Vec<ByteChange>) -> ScodeResult<()> {
        for c in changes {
            let s = c.start_byte as usize;
            let e = c.end_byte_exclusive as usize;
            self.text.replace_range(s..e, &c.inserted);
            self.reindex(s, e, &c.inserted);
        }
        Ok(())
    }
}

fn floor(text: &str, mut b: usize) -> usize {
    b = b.min(text.len());
    while b > 0 && !text.is_char_boundary(b) {
        b -= 1;
    }
    b
}

/// Where the line starting at byte `p` ends (the byte of its `\n`, or the end of the text).
fn line_end(doc: &dyn VimDoc, p: usize) -> usize {
    let len = doc.len_bytes();
    let mut at = p;
    while at < len {
        let s = doc.slice_bytes(at, (at + CHUNK).min(len));
        if let Some(n) = s.find('\n') {
            return at + n;
        }
        at += s.len().max(1);
    }
    len
}

/// A stretch of the private copy that differs from the document: where it is now, and the
/// document's text it replaced.
struct Region {
    a: usize,
    b: usize,
    orig: String,
}

/// The marked lines a `:g` still has to visit (byte offsets, ascending) and what its
/// commands changed so far.
pub(crate) struct Tracker {
    pending: VecDeque<usize>,
    regions: Vec<Region>,
}

impl Tracker {
    pub fn new(pending: Vec<usize>) -> Tracker {
        Tracker {
            pending: pending.into(),
            regions: Vec::new(),
        }
    }

    /// The next marked line that is still in the text, as a byte offset in the private copy.
    pub fn next(&mut self) -> Option<usize> {
        let p = self.pending.pop_front()?;
        (p != GONE).then_some(p)
    }

    /// Bookkeeps one change about to land in the private copy; `doc` is the copy as it is
    /// before the change.
    pub fn apply(&mut self, doc: &dyn VimDoc, c: &ByteChange) {
        let s = c.start_byte as usize;
        let e = c.end_byte_exclusive as usize;
        let delta = c.inserted.len() as isize - (e - s) as isize;
        let first = self.regions.partition_point(|r| r.b < s);
        let mut hi = e;
        let mut run = 0usize;
        while let Some(r) = self.regions.get(first + run)
            && r.a <= e
        {
            hi = hi.max(r.b);
            run += 1;
        }
        let mut orig = String::new();
        let mut at = s;
        let lo = self.regions[first..first + run]
            .first()
            .map_or(s, |r| r.a.min(s));
        for r in &self.regions[first..first + run] {
            if r.a > at {
                orig.push_str(&doc.slice_bytes(at, r.a));
            }
            orig.push_str(&r.orig);
            at = r.b;
        }
        if at < hi {
            orig.push_str(&doc.slice_bytes(at, hi));
        }
        let merged = Region {
            a: lo,
            b: (hi as isize + delta) as usize,
            orig,
        };
        let tail = first + run;
        for r in &mut self.regions[tail..] {
            r.a = (r.a as isize + delta) as usize;
            r.b = (r.b as isize + delta) as usize;
        }
        let changed = run > 0 || s < e || !c.inserted.is_empty();
        if changed {
            self.regions.splice(first..tail, [merged]);
        }
        let from = self.pending.partition_point(|&p| p < s);
        let (head, tail) = self.pending.as_mut_slices();
        let mut fix = |p: &mut usize| {
            if *p == GONE {
                return;
            }
            if *p >= e {
                *p = (*p as isize + delta) as usize;
            } else if *p > s || (e > s && e > line_end(doc, *p)) {
                *p = GONE;
            }
        };
        let n = head.len();
        if from < n {
            head[from.min(n)..].iter_mut().for_each(&mut fix);
            tail.iter_mut().for_each(&mut fix);
        } else {
            tail[from - n..].iter_mut().for_each(&mut fix);
        }
    }

    /// The edits that turn the document into the private copy `doc`: one per changed
    /// region, in document coordinates.
    pub fn finish(self, doc: &dyn VimDoc) -> Vec<Edit> {
        let mut shift = 0isize;
        let mut out = Vec::new();
        for r in self.regions {
            let a = (r.a as isize + shift) as usize;
            let b = a + r.orig.len();
            shift += r.orig.len() as isize - (r.b - r.a) as isize;
            let text = doc.slice_bytes(r.a, r.b);
            if text != r.orig {
                out.push(Edit {
                    start: a,
                    end: b,
                    text,
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(s: usize, e: usize, t: &str) -> ByteChange {
        ByteChange {
            start_byte: s as u32,
            end_byte_exclusive: e as u32,
            inserted: t.to_owned().into(),
        }
    }

    #[test]
    fn regions_merge_overlap_and_shift_like_the_text() {
        let mut shadow = Shadow::new("0123\n4567\n89\n".to_owned());
        let mut t = Tracker::new(vec![0, 5]);
        assert_eq!(t.next(), Some(0));
        let c = change(5, 10, "ab\n");
        t.apply(&shadow, &c);
        shadow.edit(vec![c]).unwrap();
        assert_eq!(t.next(), None, "the line at 5 was replaced whole");
        let c = change(0, 0, "x");
        t.apply(&shadow, &c);
        shadow.edit(vec![c]).unwrap();
        assert_eq!(shadow.text, "x0123\nab\n89\n");
        let edits: Vec<_> = t
            .finish(&shadow)
            .into_iter()
            .map(|e| (e.start, e.end, e.text))
            .collect();
        assert_eq!(
            edits,
            vec![(0, 0, "x".to_owned()), (5, 10, "ab\n".to_owned())]
        );
        let mut shadow = Shadow::new("0123\n4567\n89\n".to_owned());
        let mut t = Tracker::new(vec![0, 5, 10]);
        assert_eq!(t.next(), Some(0));
        let c = change(2, 3, "");
        t.apply(&shadow, &c);
        shadow.edit(vec![c]).unwrap();
        assert_eq!(t.next(), Some(4), "the line at 5 moved up one byte");
        let c = change(4, 5, "45");
        t.apply(&shadow, &c);
        shadow.edit(vec![c]).unwrap();
        assert_eq!(t.next(), Some(10));
        let edits: Vec<_> = t
            .finish(&shadow)
            .into_iter()
            .map(|e| (e.start, e.end, e.text))
            .collect();
        assert_eq!(edits, vec![(2, 3, "".to_owned()), (5, 6, "45".to_owned())]);
    }
}
