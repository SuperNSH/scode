//! The document a [`VimKeymap`](crate::VimKeymap) edits: one trait, byte-offset based,
//! and the `scode_doc::ShadowDoc` binding behind the default `shadow-doc` feature.
//!
//! The trait is the only thing the keymap touches. Cursor, selection and view state live in
//! the keymap. One [`VimDoc::edit`] call is one undo unit: its changes apply in order, each
//! against the result of the preceding ones (the `EditBatch::changes` contract).

use scode_proto::{ByteChange, EolKind, ScodeResult};

/// A text the Vim keymap can read and edit through UTF-8 byte offsets.
///
/// Lines are 0-based; `line_count` counts them as Vim does (`"a\nb\n"` is two lines). Every
/// offset the keymap passes is on a char boundary of the text as last reported.
pub trait VimDoc {
    /// Length in UTF-8 bytes.
    fn len_bytes(&self) -> usize;
    /// Number of lines, Vim's rule: no empty line after a final `\n`.
    fn line_count(&self) -> usize;
    /// Byte offset where `line` starts (its first char, or the end of the text for the
    /// position after a final `\n`). `line` is below `line_count`.
    fn line_start(&self, line: usize) -> usize;
    /// The text of `line` without its line break.
    fn line_slice(&self, line: usize) -> String;
    /// The text from byte `start` to byte `end`, both clamped to the text.
    fn slice_bytes(&self, start: usize, end: usize) -> String;
    /// The char starting at `byte`, or `None` at or past the end.
    fn char_at(&self, byte: usize) -> Option<char>;
    /// The char ending at `byte`, or `None` at the start.
    fn char_before(&self, byte: usize) -> Option<char>;
    /// Whether `byte` starts a char (or is the end of the text). The default walks the
    /// lines; a document with a byte index overrides it.
    fn is_char_boundary(&self, byte: usize) -> bool {
        let len = self.len_bytes();
        if byte >= len {
            return byte == len;
        }
        let mut lo = 0;
        let mut hi = self.line_count().saturating_sub(1);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if self.line_start(mid) <= byte {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let text = self.line_slice(lo);
        let rel = byte - self.line_start(lo).min(byte);
        rel == text.len() || text.is_char_boundary(rel)
    }
    /// The char column of the first non-blank of `line`.
    fn first_non_blank(&self, line: usize) -> usize;
    /// The line ending the text uses.
    fn eol_kind(&self) -> EolKind;
    /// Applies `changes` as one undo unit. An empty list is a no-op. An invalid change
    /// (out of bounds, off a char boundary) is an error and changes nothing.
    fn edit(&mut self, changes: Vec<ByteChange>) -> ScodeResult<()>;
}

/// Whether the text of `len_bytes` ending with `last` counts an extra empty line: `line_count`
/// for a text of `rope_lines` lines.
pub(crate) fn vim_line_count(rope_lines: usize, len_bytes: usize, last: Option<char>) -> usize {
    if rope_lines > 1 && len_bytes > 0 && last == Some('\n') {
        rope_lines - 1
    } else {
        rope_lines
    }
}

#[cfg(feature = "shadow-doc")]
mod shadow {
    use super::VimDoc;
    use scode_doc::ShadowDoc;
    use scode_proto::{ByteChange, ByteRange, DocumentSink, EditBatch, EolKind, ScodeResult};

    fn u32_at(value: usize) -> u32 {
        u32::try_from(value).unwrap_or(u32::MAX)
    }

    fn floor(rope: &scode_doc::Rope, byte: usize) -> usize {
        let mut b = byte.min(rope.len_bytes());
        while b > 0 && !scode_doc::is_byte_char_boundary(rope, b) {
            b -= 1;
        }
        b
    }

    impl VimDoc for ShadowDoc {
        fn len_bytes(&self) -> usize {
            self.rope.len_bytes()
        }

        fn line_count(&self) -> usize {
            let chars = self.rope.len_chars();
            let last = if chars == 0 {
                None
            } else {
                Some(self.rope.char(chars - 1))
            };
            super::vim_line_count(self.len_lines(), self.rope.len_bytes(), last)
        }

        fn line_start(&self, line: usize) -> usize {
            if self.exotic_breaks > 0 {
                let starts = self.line_starts();
                return starts
                    .get(line)
                    .map_or(self.rope.len_bytes(), |&b| b as usize);
            }
            let lines = self.rope.len_lines();
            if line >= lines {
                return self.rope.len_bytes();
            }
            self.rope.line_to_byte(line)
        }

        fn line_slice(&self, line: usize) -> String {
            u32::try_from(line)
                .ok()
                .and_then(|l| self.line_text(l).ok())
                .unwrap_or_default()
        }

        fn slice_bytes(&self, start: usize, end: usize) -> String {
            let (a, b) = (start.min(end), start.max(end));
            let a = floor(&self.rope, a);
            let b = floor(&self.rope, b);
            self.slice_byte(ByteRange {
                start: u32_at(a),
                end: u32_at(b),
            })
            .unwrap_or_default()
        }

        fn char_at(&self, byte: usize) -> Option<char> {
            if byte >= self.rope.len_bytes() {
                return None;
            }
            let mut b = byte;
            while b > 0 && !scode_doc::is_byte_char_boundary(&self.rope, b) {
                b -= 1;
            }
            self.rope.char(self.rope.byte_to_char(b)).into()
        }

        fn char_before(&self, byte: usize) -> Option<char> {
            if byte == 0 {
                return None;
            }
            let b = floor(&self.rope, byte - 1);
            self.rope.char(self.rope.byte_to_char(b)).into()
        }

        fn is_char_boundary(&self, byte: usize) -> bool {
            scode_doc::is_byte_char_boundary(&self.rope, byte)
        }

        fn first_non_blank(&self, line: usize) -> usize {
            self.line_slice(line)
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .count()
        }

        fn eol_kind(&self) -> EolKind {
            scode_doc::detect_eol_rope(&self.rope)
        }

        fn edit(&mut self, changes: Vec<ByteChange>) -> ScodeResult<()> {
            if changes.is_empty() {
                return Ok(());
            }
            let base = self.rev.as_u64();
            let batch = EditBatch {
                document_id: u64::from(self.doc_id.as_u32()),
                base_revision: base,
                new_revision: base + 1,
                changes: changes.into_iter().collect(),
            };
            DocumentSink::edit(self, batch)
        }
    }
}
