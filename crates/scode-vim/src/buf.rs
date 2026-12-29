//! Reading a [`VimDoc`] as the engine needs it (positions, lines, char classes) and the
//! per-command edit buffer that becomes one [`VimDoc::edit`] call.
//!
//! Positions are zero-based lines and char columns, as in nsvim's `buffer.rs`; the text is
//! addressed in UTF-8 bytes, as `EditBatch` is.

use scode_proto::ByteChange;

use crate::doc::VimDoc;
use crate::state::{Edit, Pos, VimAction, VimKeymap};

const CHUNK: usize = 8 * 1024;

/// A read view of a document with the last line fetched kept in memory: the word motions
/// ask for the same line char by char.
pub(crate) struct Buf<'a> {
    doc: &'a dyn VimDoc,
    line: Option<(usize, String)>,
    /// The byte where each char of the cached line starts, then its end: built once per
    /// line, so char lookups and lengths do not walk the line again.
    offsets: Vec<u32>,
}

impl<'a> Buf<'a> {
    pub fn new(doc: &'a dyn VimDoc) -> Buf<'a> {
        Buf {
            doc,
            line: None,
            offsets: Vec::new(),
        }
    }

    /// The char start offsets of the cached line, built on demand.
    fn starts(&mut self) -> &[u32] {
        if self.offsets.is_empty() {
            let line = self.line.as_ref().map_or("", |(_, t)| t.as_str());
            self.offsets.clear();
            self.offsets.extend(
                line.char_indices()
                    .chain(std::iter::once((line.len(), ' ')))
                    .map(|(b, _)| b as u32),
            );
        }
        &self.offsets
    }

    pub fn len_bytes(&self) -> usize {
        self.doc.len_bytes()
    }

    pub fn line_count(&self) -> usize {
        self.doc.line_count().max(1)
    }

    pub fn last_line(&self) -> usize {
        self.line_count() - 1
    }

    pub fn ends_with_nl(&self) -> bool {
        self.doc.char_before(self.len_bytes()) == Some('\n')
    }

    /// The rope's own line count: an empty line after a final line end counts.
    pub fn rope_lines(&self) -> usize {
        self.line_count() + usize::from(self.ends_with_nl())
    }

    pub fn line(&mut self, l: usize) -> &str {
        if self.line.as_ref().is_none_or(|(n, _)| *n != l) {
            let text = if l < self.line_count() {
                self.doc.line_slice(l)
            } else {
                String::new()
            };
            self.line = Some((l, text));
            self.offsets.clear();
        }
        self.line.as_ref().map_or("", |(_, t)| t.as_str())
    }

    pub fn line_to_string(&mut self, l: usize) -> String {
        self.line(l).to_string()
    }

    pub fn line_chars(&mut self, l: usize, out: &mut Vec<char>) {
        out.clear();
        out.extend(self.line(l).chars());
    }

    pub fn line_len(&mut self, l: usize) -> usize {
        self.line(l);
        if self.offsets.is_empty() {
            return self.line(l).chars().count();
        }
        self.offsets.len() - 1
    }

    pub fn line_len_bytes(&mut self, l: usize) -> usize {
        self.line(l).len()
    }

    pub fn line_start(&self, l: usize) -> usize {
        if l >= self.line_count() {
            return self.len_bytes();
        }
        self.doc.line_start(l)
    }

    /// The byte offset of char column `col` on line `l`, `col` clamped to the line.
    pub fn line_byte(&mut self, l: usize, col: usize) -> usize {
        let start = self.line_start(l);
        start + byte_at_col(self.line(l), col)
    }

    pub fn char_at(&mut self, p: Pos) -> Option<char> {
        self.line(p.line);
        let at = *self.starts().get(p.col)? as usize;
        self.line(p.line).get(at..).and_then(|t| t.chars().next())
    }

    pub fn char_idx(&self, byte: usize) -> Option<char> {
        self.doc.char_at(byte)
    }

    pub fn char_before(&self, byte: usize) -> Option<char> {
        self.doc.char_before(byte)
    }

    /// The byte offset of `p`, clamped to the text. The empty line after a final `\n` is a
    /// place: `idx` of it is the end of the text.
    pub fn idx(&mut self, p: Pos) -> usize {
        let line = p.line.min(self.rope_lines().saturating_sub(1));
        let len = self.line_len(line);
        self.line_byte(line, p.col.min(len))
    }

    /// The position of byte `byte`. The end of a text with a final `\n` is the empty line
    /// after it.
    pub fn pos(&mut self, byte: usize) -> Pos {
        let byte = byte.min(self.len_bytes());
        if byte >= self.len_bytes() && self.ends_with_nl() {
            return Pos::new(self.line_count(), 0);
        }
        let line = self.byte_to_line(byte);
        let start = self.line_start(line);
        let text = self.line(line);
        // why: a raw offset shifted by an edit may sit inside a multi-byte char; the
        // position is the start of that char.
        let rel = (byte - start).min(text.len());
        let rel = (0..=rel)
            .rev()
            .find(|&b| text.is_char_boundary(b))
            .unwrap_or(0);
        Pos::new(line, text[..rel].chars().count())
    }

    pub fn byte_to_line(&self, byte: usize) -> usize {
        let mut lo = 0;
        let mut hi = self.last_line();
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if self.doc.line_start(mid) <= byte {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        lo
    }

    pub fn slice(&self, a: usize, b: usize) -> String {
        self.doc.slice_bytes(a, b)
    }

    /// The latest byte at or before `byte` that starts a char (or ends the text).
    pub fn floor(&self, byte: usize) -> usize {
        let mut b = byte.min(self.len_bytes());
        while b > 0 && !self.doc.is_char_boundary(b) {
            b -= 1;
        }
        b
    }

    pub fn clamp(&mut self, p: Pos, past_end: bool) -> Pos {
        let line = p.line.min(self.last_line());
        let len = self.line_len(line);
        let max = if past_end { len } else { len.saturating_sub(1) };
        Pos {
            line,
            col: p.col.min(max),
        }
    }

    pub fn first_non_blank(&mut self, l: usize) -> usize {
        self.line(l)
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .count()
    }

    pub fn indent_of(&mut self, l: usize) -> String {
        self.line(l)
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect()
    }

    /// Calls `f` on every char from `byte` to the end of the text (or the start, backward)
    /// with its byte offset, in chunks: bracket matching walks a whole file. Returns the
    /// offset where `f` answered true.
    pub fn scan_chars(
        &self,
        from: usize,
        forward: bool,
        mut f: impl FnMut(usize, char) -> bool,
    ) -> Option<usize> {
        let len = self.len_bytes();
        let mut at = from.min(len);
        while forward && at < len {
            let s = self.doc.slice_bytes(at, (at + CHUNK).min(len));
            if s.is_empty() {
                break;
            }
            for (i, c) in s.char_indices() {
                if f(at + i, c) {
                    return Some(at + i);
                }
            }
            at += s.len();
        }
        while !forward && at > 0 {
            let start = at.saturating_sub(CHUNK);
            let s = self.doc.slice_bytes(start, at);
            if s.is_empty() {
                break;
            }
            let base = at - s.len();
            for (i, c) in s.char_indices().rev() {
                if f(base + i, c) {
                    return Some(base + i);
                }
            }
            at = base;
        }
        None
    }
}

/// The byte offset of char column `col` in `line`, `col` clamped.
pub(crate) fn byte_at_col(line: &str, col: usize) -> usize {
    line.char_indices().nth(col).map_or(line.len(), |(b, _)| b)
}

/// The document, the tree-sitter document and the actions of one key.
pub(crate) struct Ctx<'a> {
    pub doc: &'a mut dyn VimDoc,
    pub syntax: Option<&'a scode_syntax::Document>,
    pub out: Vec<VimAction>,
    pub edits: Vec<Edit>,
    /// Set while a `:g` runs its commands on a private copy: every change is bookkept
    /// before it lands there.
    pub track: Option<crate::global::Tracker>,
}

/// What a function works on: the document to read, the edits to append, the actions to
/// return and the syntax tree, as separate borrows.
pub(crate) type Parts<'a> = (
    Buf<'a>,
    &'a mut Vec<Edit>,
    &'a mut Vec<VimAction>,
    Option<&'a scode_syntax::Document>,
);

impl<'a> Ctx<'a> {
    pub fn new(doc: &'a mut dyn VimDoc, syntax: Option<&'a scode_syntax::Document>) -> Ctx<'a> {
        Ctx {
            doc,
            syntax,
            out: Vec::new(),
            edits: Vec::new(),
            track: None,
        }
    }

    pub fn buf(&mut self) -> Buf<'_> {
        Buf::new(&*self.doc)
    }

    pub fn parts(&mut self) -> Parts<'_> {
        let Ctx {
            doc,
            syntax,
            out,
            edits,
            ..
        } = self;
        (Buf::new(&**doc), edits, out, *syntax)
    }

    pub fn push(&mut self, a: VimAction) {
        self.out.push(a);
    }

    /// Sends the buffered edits to the document as one undo unit and moves the marks. A
    /// tracked context (`:g`) lands its changes one by one and returns them; otherwise the
    /// return value is empty.
    pub fn flush(&mut self, vm: &mut VimKeymap) -> Vec<ByteChange> {
        if self.edits.is_empty() {
            return Vec::new();
        }
        let mut edits = std::mem::take(&mut self.edits);
        edits.sort_by_key(|e| e.start);
        let len = self.doc.len_bytes();
        let mut cur_len = len;
        let mut changes = Vec::with_capacity(edits.len());
        let mut delta: isize = 0;
        let mut same_start_delta: isize = 0;
        let mut same_start = 0usize;
        for e in &edits {
            if e.start > e.end
                || e.end > len
                || (e.start == e.end && e.text.is_empty())
                || !self.doc.is_char_boundary(e.start)
                || !self.doc.is_char_boundary(e.end)
            {
                continue;
            }
            if e.start != same_start {
                same_start = e.start;
                same_start_delta = 0;
            }
            let at = |v: isize| u32::try_from(v.max(0) as usize).unwrap_or(u32::MAX);
            let d = e.text.len() as isize - (e.end - e.start) as isize;
            let shift = delta - same_start_delta;
            let start = e.start as isize + shift;
            let end = e.end as isize + shift;
            if start < 0 || end < start || end > cur_len as isize {
                continue;
            }
            changes.push(ByteChange {
                start_byte: at(start),
                end_byte_exclusive: at(end),
                inserted: e.text.clone().into(),
            });
            cur_len = (cur_len as isize + d) as usize;
            delta += d;
            if e.start != e.end {
                same_start_delta += d;
            }
        }
        if self.track.is_some() {
            let mut landed = Vec::with_capacity(changes.len());
            for change in changes {
                if let Some(t) = &mut self.track {
                    t.apply(&*self.doc, &change);
                }
                if let Err(err) = self.doc.edit(vec![change.clone()]) {
                    self.out.push(VimAction::Message(err.to_string()));
                    break;
                }
                landed.push(change);
            }
            return landed;
        }
        for change in &changes {
            let start = change.start_byte as usize;
            let end = change.end_byte_exclusive as usize;
            let removed = end.saturating_sub(start);
            for i in vm.eng.marks.values_mut() {
                let byte = *i;
                if byte >= end {
                    *i = byte - removed + change.inserted.len();
                } else if byte > start {
                    *i = start;
                }
            }
        }
        if let Err(err) = self.doc.edit(changes) {
            self.out.push(VimAction::Message(err.to_string()));
        }
        Vec::new()
    }

    pub fn settle(&mut self, vm: &mut VimKeymap) {
        self.flush(vm);
        crate::engine::settle(vm, &*self.doc);
    }
}

/// Replaces `[a, b)` with `s`, later in the text than every edit before it.
pub(crate) fn replace(edits: &mut Vec<Edit>, a: usize, b: usize, s: &str) {
    edits.push(Edit {
        start: a,
        end: b,
        text: s.to_string(),
    });
}

/// Replaces the text of lines `a..=b` (not their line ends) with `lines`, one or more.
pub(crate) fn replace_lines(
    buf: &mut Buf,
    edits: &mut Vec<Edit>,
    a: usize,
    b: usize,
    lines: &[String],
) {
    let s = buf.idx(Pos::new(a, 0));
    let bl = buf.line_len(b);
    let e = buf.idx(Pos::new(b, bl));
    replace(edits, s, e, &lines.join("\n"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use scode_proto::EolKind;

    struct Text(String);

    impl VimDoc for Text {
        fn len_bytes(&self) -> usize {
            self.0.len()
        }
        fn line_count(&self) -> usize {
            1 + usize::from(self.0.ends_with('\n'))
        }
        fn line_start(&self, line: usize) -> usize {
            if line == 0 { 0 } else { self.0.len() }
        }
        fn line_slice(&self, line: usize) -> String {
            if line == 0 {
                self.0.trim_end_matches('\n').to_owned()
            } else {
                String::new()
            }
        }
        fn slice_bytes(&self, start: usize, end: usize) -> String {
            let cut = |b: usize| {
                let mut b = b.min(self.0.len());
                while b > 0 && !self.0.is_char_boundary(b) {
                    b -= 1;
                }
                b
            };
            self.0[cut(start)..cut(end)].to_owned()
        }
        fn char_at(&self, byte: usize) -> Option<char> {
            self.0.get(byte..).and_then(|rest| rest.chars().next())
        }
        fn char_before(&self, byte: usize) -> Option<char> {
            self.0.get(..byte).and_then(|rest| rest.chars().next_back())
        }
        fn is_char_boundary(&self, byte: usize) -> bool {
            self.0.is_char_boundary(byte)
        }
        fn first_non_blank(&self, _line: usize) -> usize {
            self.0
                .chars()
                .take_while(|c| matches!(c, ' ' | '\t'))
                .count()
        }
        fn eol_kind(&self) -> EolKind {
            EolKind::Lf
        }
        fn edit(&mut self, changes: Vec<ByteChange>) -> scode_proto::ScodeResult<()> {
            for change in &changes {
                let s = change.start_byte as usize;
                let e = change.end_byte_exclusive as usize;
                assert!(
                    s <= e && e <= self.0.len(),
                    "change {s}..{e} outside {}",
                    self.0.len()
                );
                assert!(self.0.is_char_boundary(s) && self.0.is_char_boundary(e));
                self.0.replace_range(s..e, &change.inserted);
            }
            Ok(())
        }
    }

    fn flush(
        text: &str,
        edits: Vec<Edit>,
        marks: &[(char, usize)],
    ) -> (String, Vec<(char, usize)>, Vec<VimAction>) {
        let mut doc = Text(text.to_owned());
        let mut ctx = Ctx::new(&mut doc, None);
        ctx.edits = edits;
        let mut vm = VimKeymap::new();
        for (name, byte) in marks {
            vm.eng.marks.insert(*name, *byte);
        }
        ctx.flush(&mut vm);
        let mut marks: Vec<_> = vm.eng.marks.into_iter().collect();
        marks.sort();
        let out = std::mem::take(&mut ctx.out);
        drop(ctx);
        (doc.0, marks, out)
    }

    fn edit(start: usize, end: usize, text: &str) -> Edit {
        Edit {
            start,
            end,
            text: text.to_owned(),
        }
    }

    #[test]
    fn dropped_edits_never_move_marks_or_underflow() {
        let (text, marks, out) = flush(
            "a\u{e9}cd",
            vec![edit(5, 2, ""), edit(3, 99, "x"), edit(2, 3, "x")],
            &[('a', 4), ('b', 0), ('c', 5)],
        );
        assert_eq!(text, "a\u{e9}cd");
        assert_eq!(marks, vec![('a', 4), ('b', 0), ('c', 5)]);
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn valid_edits_move_marks_once() {
        let (text, marks, _) = flush(
            "abcdefgh",
            vec![edit(1, 3, "XY"), edit(6, 8, "")],
            &[('a', 5), ('b', 2), ('c', 8), ('d', 1)],
        );
        assert_eq!(text, "aXYdef");
        assert_eq!(marks, vec![('a', 5), ('b', 1), ('c', 6), ('d', 1)]);
    }

    #[test]
    fn later_edits_compare_against_the_shifted_marks() {
        let (text, marks, _) = flush(
            "0123456789",
            vec![edit(2, 5, ""), edit(5, 7, "")],
            &[('a', 6), ('b', 9)],
        );
        assert_eq!(text, "01789");
        assert_eq!(marks, vec![('a', 2), ('b', 4)]);
    }
}
