//! Shared test harness: an in-memory `VimDoc` with undo, and the `feed` loop that answers
//! clipboard reads and undo like the app would.
#![allow(dead_code)]

use scode_proto::{ByteChange, EolKind, ScodeResult};
use scode_vim::{KeyInput, Pos, VimAction, VimDoc, VimKeymap, VimMode};

pub struct TestDoc {
    pub text: String,
    pub undo: Vec<Vec<(ByteChange, ByteChange)>>,
    pub redo: Vec<Vec<(ByteChange, ByteChange)>>,
    pub units: usize,
}

impl TestDoc {
    pub fn new(text: &str) -> TestDoc {
        TestDoc {
            text: text.to_string(),
            undo: Vec::new(),
            redo: Vec::new(),
            units: 0,
        }
    }

    fn apply(&mut self, changes: impl Iterator<Item = &'static ByteChange>) {
        let changes: Vec<ByteChange> = changes.cloned().collect();
        for c in &changes {
            let s = c.start_byte as usize;
            let e = c.end_byte_exclusive as usize;
            self.text.replace_range(s..e, &c.inserted);
        }
    }

    fn apply_owned(&mut self, changes: &[ByteChange]) {
        for c in changes {
            let s = c.start_byte as usize;
            let e = c.end_byte_exclusive as usize;
            self.text.replace_range(s..e, &c.inserted);
        }
    }

    pub fn undo(&mut self) {
        if let Some(unit) = self.undo.pop() {
            let inv: Vec<ByteChange> = unit.iter().map(|(_, i)| i.clone()).collect();
            self.apply_owned(&inv.iter().rev().cloned().collect::<Vec<_>>());
            self.redo.push(unit);
        }
    }

    pub fn redo(&mut self) {
        if let Some(unit) = self.redo.pop() {
            let fwd: Vec<ByteChange> = unit.iter().map(|(f, _)| f.clone()).collect();
            self.apply_owned(&fwd);
            self.undo.push(unit);
        }
    }
}

fn boundary_down(s: &str, mut b: usize) -> usize {
    while b > 0 && !s.is_char_boundary(b) {
        b -= 1;
    }
    b
}

impl VimDoc for TestDoc {
    fn len_bytes(&self) -> usize {
        self.text.len()
    }
    fn line_count(&self) -> usize {
        let n = self.text.split('\n').count();
        if n > 1 && self.text.ends_with('\n') {
            n - 1
        } else {
            n
        }
    }
    fn line_start(&self, line: usize) -> usize {
        if line >= self.line_count() {
            return self.text.len();
        }
        self.text.split('\n').take(line).map(|l| l.len() + 1).sum()
    }
    fn line_slice(&self, line: usize) -> String {
        self.text.split('\n').nth(line).unwrap_or("").to_string()
    }
    fn slice_bytes(&self, start: usize, end: usize) -> String {
        let (a, b) = (start.min(end), start.max(end));
        let a = boundary_down(&self.text, a.min(self.text.len()));
        let b = boundary_down(&self.text, b.min(self.text.len()));
        self.text[a..b].to_string()
    }
    fn char_at(&self, byte: usize) -> Option<char> {
        if byte >= self.text.len() {
            return None;
        }
        self.text[boundary_down(&self.text, byte)..].chars().next()
    }
    fn char_before(&self, byte: usize) -> Option<char> {
        if byte == 0 {
            return None;
        }
        let b = boundary_down(&self.text, byte - 1);
        self.text[b..].chars().next()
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
        let mut unit: Vec<(ByteChange, ByteChange)> = Vec::new();
        for c in &changes {
            let s = c.start_byte as usize;
            let e = c.end_byte_exclusive as usize;
            assert!(
                s <= e && e <= self.text.len(),
                "change {s}..{e} outside {} ({:?})",
                self.text.len(),
                self.text
            );
            assert!(
                self.text.is_char_boundary(s) && self.text.is_char_boundary(e),
                "change {s}..{e} off a char boundary in {:?}",
                self.text
            );
            let inv = ByteChange {
                start_byte: s as u32,
                end_byte_exclusive: (s + c.inserted.len()) as u32,
                inserted: self.text[s..e].to_string().into(),
            };
            self.text.replace_range(s..e, &c.inserted);
            unit.push((c.clone(), inv));
        }
        if !unit.is_empty() {
            self.undo.push(unit);
            self.redo.clear();
            self.units += 1;
        }
        Ok(())
    }
}

pub struct Harness {
    pub vm: VimKeymap,
    pub doc: TestDoc,
    pub clipboard: String,
}

pub fn ed(text: &str) -> Harness {
    let mut vm = VimKeymap::new();
    let mut opts = vm.options().clone();
    opts.autoclose = false;
    vm.set_options(opts);
    vm.set_rows(20);
    Harness {
        vm,
        doc: TestDoc::new(text),
        clipboard: String::new(),
    }
}

pub fn feed(h: &mut Harness, s: &str) -> Vec<VimAction> {
    let mut all = Vec::new();
    for k in keys(s) {
        let acts = h.vm.handle_key(&mut h.doc, k);
        for a in acts {
            match &a {
                VimAction::Undo => {
                    h.doc.undo();
                    h.vm.document_changed(&h.doc);
                }
                VimAction::Redo => {
                    h.doc.redo();
                    h.vm.document_changed(&h.doc);
                }
                VimAction::ClipboardWrite { text, .. } => h.clipboard = text.clone(),
                VimAction::ClipboardRead { .. } => {
                    let clip = h.clipboard.clone();
                    h.vm.clipboard_arrived(&mut h.doc, &clip);
                }
                _ => {}
            }
            all.push(a);
        }
    }
    all
}

pub fn text(h: &Harness) -> String {
    h.doc.text.clone()
}

pub fn cur(h: &Harness) -> (usize, usize) {
    (h.vm.cursor().line, h.vm.cursor().col)
}

pub fn at(h: &mut Harness, line: usize, col: usize) {
    h.vm.cursor = Pos::new(line, col);
    h.vm.want_col = col;
}

pub fn mode(h: &Harness) -> VimMode {
    h.vm.mode()
}

pub fn msg(h: &Harness) -> Option<String> {
    h.vm.last_message().map(str::to_string)
}

pub fn anchor(h: &Harness) -> Option<(usize, usize)> {
    h.vm.visual().map(|v| (v.start.line, v.start.col))
}

pub fn reg(h: &Harness, name: Option<char>) -> Option<String> {
    h.vm.register(name)
        .filter(|r| !r.text.is_empty())
        .map(|r| r.text.clone())
}

pub fn keys(s: &str) -> Vec<KeyInput> {
    scode_vim::key::parse_keys(s).unwrap()
}

pub fn writes(acts: &[VimAction]) -> Vec<String> {
    acts.iter()
        .filter_map(|a| match a {
            VimAction::ClipboardWrite { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}
