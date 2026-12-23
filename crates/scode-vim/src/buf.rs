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
}

impl<'a> Buf<'a> {
    pub fn new(doc: &'a dyn VimDoc) -> Buf<'a> {
        Buf { doc, line: None }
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
        self.line(l).chars().count()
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
        let line = self.line(p.line);
        if p.col >= line.chars().count() {
            return None;
        }
        line.chars().nth(p.col)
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
        } = self;
        (Buf::new(&**doc), edits, out, *syntax)
    }

    pub fn push(&mut self, a: VimAction) {
        self.out.push(a);
    }

    /// Sends the buffered edits to the document as one undo unit and moves the marks.
    pub fn flush(&mut self, vm: &mut VimKeymap) {
        if self.edits.is_empty() {
            return;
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
        for e in &edits {
            for i in vm.eng.marks.values_mut() {
                let byte = *i;
                if byte >= e.end {
                    *i = byte - (e.end - e.start) + e.text.len();
                } else if byte > e.start {
                    *i = e.start;
                }
            }
        }
        if let Err(err) = self.doc.edit(changes) {
            self.out.push(VimAction::Message(err.to_string()));
        }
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
