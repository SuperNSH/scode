//! Code structure from tree-sitter, for text objects (`af`, `if`, `ac`, `ic`, `aa`, `ia`,
//! `a/`, `i/`), motions (`]f`, `[f`, `]c`, `[c`) and the symbol list.
//!
//! Ported from nsvim `crates/editor-core/src/syntax/{objects,symbols}.rs` (MIT). The tree is
//! `scode_syntax::Document`'s own incremental one, read through `visit_tree`; nothing here
//! parses or caches.
//!
//! SPDX-License-Identifier: MIT

use scode_syntax::Document;
use tree_sitter::Node;

use crate::buf::Buf;
use crate::langs::{Lang, lang_for};
use crate::state::{Pos, VimSymbol};

/// A kind of code structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Obj {
    /// Functions, methods and closures.
    Function,
    /// Classes, structs, enums, traits, interfaces and impl blocks.
    Class,
    /// A parameter or argument in a list.
    Parameter,
    /// A comment, or a run of line comments.
    Comment,
}

/// A parsed buffer.
pub(crate) struct Doc<'a, 'b> {
    pub buf: &'a mut Buf<'b>,
    pub lang: Lang,
    pub root: Node<'a>,
}

fn lang_of(syntax: &Document, path: Option<&str>) -> Lang {
    lang_for(path)
        .or_else(|| Lang::from_pack_id(&syntax.pack().id))
        .unwrap_or(Lang::Rust)
}

/// The `obj` around `pos` as a byte range `[a, b)`, and whether it covers whole lines. When
/// it does, `a` is the start of the first line and `b` the end of the last line.
///
/// `inner` is the body without its signature and braces (a parameter without its comma, a
/// comment without its markers). `count` 2 picks the enclosing one, and so on. `None` when
/// `pos` is in no such node.
#[allow(clippy::too_many_arguments)]
pub(crate) fn object(
    syntax: &Document,
    path: Option<&str>,
    buf: &mut Buf,
    pos: Pos,
    obj: Obj,
    inner: bool,
    count: usize,
) -> Option<(usize, usize, bool)> {
    let lang = lang_of(syntax, path);
    syntax.visit_tree(|root| Doc { buf, lang, root }.object(pos, obj, inner, count.max(1)))?
}

/// Where the `count`th next (or previous) `obj` starts, or ends when `end` is true. When
/// fewer than `count` remain, the farthest one.
#[allow(clippy::too_many_arguments)]
pub(crate) fn jump(
    syntax: &Document,
    path: Option<&str>,
    buf: &mut Buf,
    pos: Pos,
    obj: Obj,
    forward: bool,
    end: bool,
    count: usize,
) -> Option<Pos> {
    let lang = lang_of(syntax, path);
    syntax.visit_tree(|root| Doc { buf, lang, root }.jump(pos, obj, forward, end, count.max(1)))?
}

/// The functions, methods and classes of a document, in document order: Go to Symbol in File
/// when no language server answers.
pub(crate) fn symbols(syntax: &Document, path: Option<&str>, buf: &mut Buf) -> Vec<VimSymbol> {
    let lang = lang_of(syntax, path);
    syntax
        .visit_tree(|root| Doc { buf, lang, root }.list())
        .unwrap_or_default()
}

impl<'a, 'b> Doc<'a, 'b> {
    fn start(&self, n: Node) -> usize {
        n.start_byte()
    }

    /// The node's end, before any line end it takes in.
    fn end(&self, n: Node) -> usize {
        let a = self.start(n);
        let mut b = n.end_byte();
        while b > a && self.buf.char_before(b) == Some('\n') {
            b -= 1;
        }
        b
    }

    fn text(&self, n: Node) -> String {
        self.buf.slice(self.start(n), n.end_byte())
    }

    fn line(&mut self, i: usize) -> usize {
        self.buf.byte_to_line(i)
    }

    /// Whether only blanks come before byte `i` on its line.
    fn starts_line(&mut self, i: usize) -> bool {
        let p = self.buf.pos(i);
        self.buf
            .line(p.line)
            .chars()
            .take(p.col)
            .all(|c| c == ' ' || c == '\t')
    }

    /// Whether only blanks come after byte `i` (an exclusive end) on its line.
    fn ends_line(&mut self, i: usize) -> bool {
        let p = self.buf.pos(i);
        self.buf
            .line(p.line)
            .chars()
            .skip(p.col)
            .all(|c| c == ' ' || c == '\t')
    }

    /// `[a, b)` as whole lines: the first line's start to the last line's end.
    fn lines(&mut self, first: usize, last: usize) -> (usize, usize, bool) {
        let a = self.buf.line_start(first);
        let b = self.buf.line_start(last) + self.buf.line_len_bytes(last);
        (a, b, true)
    }

    /// `[a, b)`, as whole lines when it starts and ends with its lines.
    fn span(&mut self, a: usize, b: usize) -> (usize, usize, bool) {
        let sa = self.starts_line(a);
        let eb = self.ends_line(b);
        if b > a && sa && eb {
            let la = self.line(a);
            let lb = self.line(b);
            self.lines(la, lb)
        } else {
            (a, b, false)
        }
    }
}

/// Every node `keep` accepts, in document order.
fn collect<'a>(root: Node<'a>, keep: impl Fn(Node<'a>) -> bool) -> Vec<Node<'a>> {
    let mut out = Vec::new();
    let mut c = root.walk();
    loop {
        let n = c.node();
        if keep(n) {
            out.push(n);
        }
        if c.goto_first_child() {
            continue;
        }
        loop {
            if c.goto_next_sibling() {
                break;
            }
            if !c.goto_parent() {
                return out;
            }
        }
    }
}

fn field<'a>(n: Node<'a>, name: &str) -> Option<Node<'a>> {
    n.child_by_field_name(name)
}

fn is_function(lang: Lang, n: Node) -> bool {
    lang.functions().contains(&n.kind())
}

fn is_class(lang: Lang, n: Node) -> bool {
    if !lang.classes().contains(&n.kind()) {
        return false;
    }
    match (lang, n.kind()) {
        (Lang::C | Lang::Cpp, _) => field(n, "body").is_some(),
        (_, "type_alias_declaration") => {
            field(n, "value").is_some_and(|v| v.kind() == "object_type")
        }
        _ => true,
    }
}

fn is_comment(lang: Lang, n: Node) -> bool {
    lang.comments().contains(&n.kind())
}

/// The node a function or class sits in that belongs with it: a decorated definition or an
/// export.
fn outer(n: Node) -> Node {
    match n.parent() {
        Some(p) if p.kind() == "decorated_definition" => p,
        Some(p) if p.kind() == "export_statement" && field(p, "declaration") == Some(n) => p,
        Some(p) if p.kind() == "template_declaration" => p,
        Some(p)
            if matches!(p.kind(), "declaration" | "type_definition")
                && field(p, "type") == Some(n) =>
        {
            p
        }
        _ => n,
    }
}

/// `af` and `ac`: the item with the doc comments and attributes right above it.
fn around(doc: &mut Doc, n: Node) -> (usize, usize, bool) {
    let top = outer(n);
    let mut anchor = top;
    while anchor.prev_named_sibling().is_none() {
        match anchor.parent() {
            Some(p) if p.start_byte() == anchor.start_byte() => anchor = p,
            _ => break,
        }
    }
    let mut first = top;
    let mut prev = anchor.prev_named_sibling();
    while let Some(s) = prev {
        let attached = doc.lang.attachments().contains(&s.kind())
            || (is_comment(doc.lang, s) && doc.lang.is_doc(&doc.text(s)));
        let touching = doc.line(doc.end(s)) + 1 >= doc.line(doc.start(first));
        let starts = doc.starts_line(doc.start(s));
        if !attached || !touching || !starts {
            break;
        }
        first = s;
        prev = s.prev_named_sibling();
    }
    let c_type = matches!(doc.lang, Lang::C | Lang::Cpp) && top.kind().ends_with("_specifier");
    let end = match top.next_sibling() {
        Some(semi)
            if c_type
                && semi.kind() == ";"
                && doc.line(doc.start(semi)) == doc.line(doc.end(top)) =>
        {
            doc.end(semi)
        }
        _ => doc.end(top),
    };
    let a = doc.start(first);
    doc.span(a, end)
}

/// What sits inside a function's or class's braces (or its indented block).
fn body<'a>(lang: Lang, n: Node<'a>) -> Option<Node<'a>> {
    match (lang, n.kind()) {
        (Lang::Go, "type_declaration") => {
            let spec = collect(n, |c| c.kind() == "type_spec").into_iter().next()?;
            let ty = field(spec, "type")?;
            match ty.kind() {
                "struct_type" => collect(ty, |c| c.kind() == "field_declaration_list")
                    .into_iter()
                    .next(),
                "interface_type" => Some(ty),
                _ => None,
            }
        }
        (_, "type_alias_declaration") => field(n, "value"),
        _ => field(n, "body"),
    }
}

/// `if` and `ic`: the body without its braces, as whole lines when the braces sit on their
/// own lines.
fn inner(doc: &mut Doc, n: Node) -> Option<(usize, usize, bool)> {
    let b = body(doc.lang, n)?;
    let count = b.child_count();
    let open = b.child(0).filter(|c| matches!(c.kind(), "{" | "(" | "["));
    let close = count
        .checked_sub(1)
        .and_then(|i| b.child(i))
        .filter(|c| matches!(c.kind(), "}" | ")" | "]"));
    let mut cur = b.walk();
    let named: Vec<Node> = b.named_children(&mut cur).collect();
    match (open, close) {
        (Some(o), Some(c)) if o.id() != c.id() => {
            let ol = doc.line(doc.start(o));
            let cl = doc.line(doc.start(c));
            let ends = doc.ends_line(o.end_byte());
            let starts = doc.starts_line(doc.start(c));
            if cl >= ol + 2 && ends && starts {
                return Some(doc.lines(ol + 1, cl - 1));
            }
            match (named.first(), named.last()) {
                (Some(f), Some(l)) => Some((doc.start(*f), doc.end(*l), false)),
                _ => {
                    let p = o.end_byte();
                    Some((p, p, false))
                }
            }
        }
        _ => {
            let (a, e) = (doc.start(b), doc.end(b));
            let la = doc.line(a);
            let ln = doc.line(doc.start(n));
            let sa = doc.starts_line(a);
            let ee = doc.ends_line(e);
            if la > ln && sa && ee {
                let le = doc.line(e);
                Some(doc.lines(la, le))
            } else {
                Some((a, e, false))
            }
        }
    }
}

/// Whether `i` is in `r`, counting a whole-lines range by its lines.
fn contains(doc: &mut Doc, r: (usize, usize, bool), i: usize) -> bool {
    if r.2 {
        let l = doc.line(i);
        return l >= doc.line(r.0) && l <= doc.line(r.1);
    }
    i >= r.0 && i < r.1.max(r.0 + 1)
}

impl<'a, 'b> Doc<'a, 'b> {
    fn object(
        &mut self,
        pos: Pos,
        obj: Obj,
        inner_only: bool,
        count: usize,
    ) -> Option<(usize, usize, bool)> {
        let i = self.buf.idx(pos);
        match obj {
            Obj::Function | Obj::Class => {
                let lang = self.lang;
                let items = collect(self.root, |n| {
                    if obj == Obj::Function {
                        is_function(lang, n)
                    } else {
                        is_class(lang, n)
                    }
                });
                let mut hits: Vec<(Node, (usize, usize, bool))> = Vec::new();
                for n in &items {
                    let r = around(self, *n);
                    if contains(self, r, i) {
                        hits.push((*n, r));
                    }
                }
                hits.sort_by_key(|(_, r)| r.1 - r.0);
                hits.dedup_by_key(|(_, r)| (r.0, r.1));
                let n = match hits.get(count - 1) {
                    Some((n, _)) => *n,
                    None if hits.is_empty() && count == 1 => *items
                        .iter()
                        .find(|n| self.line(self.start(**n)) == pos.line)?,
                    None => return None,
                };
                if inner_only {
                    inner(self, n)
                } else {
                    Some(around(self, n))
                }
            }
            Obj::Parameter => parameter(self, i, inner_only, count),
            Obj::Comment => comment(self, pos, i, inner_only),
        }
    }

    fn list(&mut self) -> Vec<VimSymbol> {
        let lang = self.lang;
        let mut out = Vec::new();
        for n in collect(self.root, |n| is_function(lang, n) || is_class(lang, n)) {
            let Some((name, at)) = name_of(self, n) else {
                continue;
            };
            let mut depth = 0;
            let mut in_class = None;
            let mut p = n.parent();
            while let Some(q) = p {
                let class = is_class(lang, q);
                if class || is_function(lang, q) {
                    depth += 1;
                    in_class.get_or_insert(class);
                }
                p = q.parent();
            }
            let kind = if is_class(lang, n) {
                class_kind(n.kind())
            } else if in_class == Some(true) {
                "Method"
            } else {
                "Function"
            };
            let pos = self.buf.pos(at);
            out.push(VimSymbol {
                name,
                kind: kind.to_string(),
                pos,
                depth,
            });
        }
        out
    }

    fn jump(&mut self, pos: Pos, obj: Obj, forward: bool, end: bool, count: usize) -> Option<Pos> {
        let i = self.buf.idx(pos);
        let lang = self.lang;
        let nodes: Vec<(usize, usize)> = match obj {
            Obj::Function => collect(self.root, |n| is_function(lang, n))
                .into_iter()
                .map(|n| (self.start(n), self.end(n)))
                .collect(),
            Obj::Class => collect(self.root, |n| is_class(lang, n))
                .into_iter()
                .map(|n| (self.start(n), self.end(n)))
                .collect(),
            Obj::Parameter => params(self)
                .into_iter()
                .map(|n| (self.start(n), self.end(n)))
                .collect(),
            Obj::Comment => {
                let mut runs: Vec<(usize, usize)> = Vec::new();
                for c in collect(self.root, |n| is_comment(lang, n)) {
                    let (f, l) = run(self, c);
                    let r = (self.start(f), self.end(l));
                    if !runs.contains(&r) {
                        runs.push(r);
                    }
                }
                runs
            }
        };
        let mut points: Vec<usize> = nodes
            .iter()
            .map(|&(a, b)| if end { b.saturating_sub(1).max(a) } else { a })
            .collect();
        points.sort_unstable();
        points.dedup();
        let pick = if forward {
            let after: Vec<usize> = points.into_iter().filter(|&p| p > i).collect();
            after.get(count - 1).or(after.last()).copied()
        } else {
            let before: Vec<usize> = points.into_iter().filter(|&p| p < i).rev().collect();
            before.get(count - 1).or(before.last()).copied()
        };
        pick.map(|p| self.buf.pos(p))
    }
}

/// Every parameter or argument: the named, non-comment children of list nodes.
fn params<'a, 'b>(doc: &Doc<'a, 'b>) -> Vec<Node<'a>> {
    let lists = doc.lang.lists();
    let lang = doc.lang;
    collect(doc.root, |n| {
        n.is_named()
            && !is_comment(lang, n)
            && n.parent().is_some_and(|p| lists.contains(&p.kind()))
    })
}

fn parameter(
    doc: &mut Doc,
    i: usize,
    inner_only: bool,
    count: usize,
) -> Option<(usize, usize, bool)> {
    let all = params(doc);
    let mut hits: Vec<Node> = all
        .iter()
        .copied()
        .filter(|n| doc.start(*n) <= i && i < doc.end(*n).max(doc.start(*n) + 1))
        .collect();
    hits.sort_by_key(|n| doc.end(*n) - doc.start(*n));
    let n = match hits.get(count - 1) {
        Some(n) => *n,
        None if hits.is_empty() && count == 1 => {
            let lists = doc.lang.lists();
            let list = collect(doc.root, |n| {
                lists.contains(&n.kind()) && doc.start(n) <= i && i < doc.end(n)
            })
            .into_iter()
            .last()?;
            let kids: Vec<Node> = all
                .iter()
                .copied()
                .filter(|n| n.parent() == Some(list))
                .collect();
            *kids.iter().find(|n| doc.start(**n) >= i).or(kids.last())?
        }
        None => return None,
    };
    let (a, b) = (doc.start(n), doc.end(n));
    if inner_only {
        return Some((a, b, false));
    }
    let siblings: Vec<Node> = all
        .iter()
        .copied()
        .filter(|s| s.parent() == n.parent())
        .collect();
    let at = siblings.iter().position(|s| *s == n)?;
    if let Some(next) = siblings.get(at + 1) {
        Some((a, doc.start(*next), false))
    } else if let Some(prev) = at.checked_sub(1).and_then(|p| siblings.get(p)) {
        Some((doc.end(*prev), b, false))
    } else {
        Some((a, b, false))
    }
}

fn comment(doc: &mut Doc, pos: Pos, i: usize, inner_only: bool) -> Option<(usize, usize, bool)> {
    let lang = doc.lang;
    let all = collect(doc.root, |n| is_comment(lang, n));
    let c = all
        .iter()
        .copied()
        .find(|n| doc.start(*n) <= i && i < doc.end(*n).max(doc.start(*n) + 1))
        .or_else(|| {
            all.iter()
                .copied()
                .find(|n| doc.line(doc.start(*n)) == pos.line)
        })?;
    if inner_only {
        return Some(comment_inner(doc, c));
    }
    let (first, last) = run(doc, c);
    let a = doc.start(first);
    let b = doc.end(last);
    Some(doc.span(a, b))
}

/// The run of whole-line comments with the same marker around `c`, as its first and last.
fn run<'a>(doc: &mut Doc, c: Node<'a>) -> (Node<'a>, Node<'a>) {
    let text = doc.text(c);
    let Some(marker) = doc.lang.line_marker(&text) else {
        return (c, c);
    };
    if !doc.starts_line(doc.start(c)) {
        return (c, c);
    }
    let lang = doc.lang;
    let mut first = c;
    let mut last = c;
    while let Some(p) = first.prev_named_sibling() {
        let l = doc.line(doc.start(first));
        let ok = is_comment(lang, p)
            && doc.lang.line_marker(&doc.text(p)) == Some(marker)
            && doc.starts_line(doc.start(p))
            && doc.line(doc.start(p)) == l - 1;
        if l == 0 || !ok {
            break;
        }
        first = p;
    }
    while let Some(n) = last.next_named_sibling() {
        let l = doc.line(doc.start(last)) + 1;
        let ok = is_comment(lang, n)
            && doc.lang.line_marker(&doc.text(n)) == Some(marker)
            && doc.starts_line(doc.start(n))
            && doc.line(doc.start(n)) == l;
        if !ok {
            break;
        }
        last = n;
    }
    (first, last)
}

/// A comment's text without its markers and the blanks around it.
fn comment_inner(doc: &mut Doc, c: Node) -> (usize, usize, bool) {
    let a = doc.start(c);
    let text = doc.text(c);
    let chars = text.chars().count();
    let (mut lo, mut hi) = (0usize, chars);
    if let Some(m) = doc.lang.line_marker(&text) {
        lo = text.chars().take_while(|c| c.is_whitespace()).count() + m.chars().count();
    } else {
        for open in ["/**", "/*!", "/*", "--[[", "=begin"] {
            if text.starts_with(open) {
                lo = open.chars().count();
                break;
            }
        }
        for close in ["*/", "]]", "=end"] {
            if text.ends_with(close) && hi >= lo + close.chars().count() {
                hi -= close.chars().count();
                break;
            }
        }
    }
    let items: Vec<char> = text.chars().collect();
    while lo < hi && items[lo].is_whitespace() {
        lo += 1;
    }
    while hi > lo && items[hi - 1].is_whitespace() {
        hi -= 1;
    }
    let b0 = a + crate::buf::byte_at_col(&text, lo);
    let b1 = a + crate::buf::byte_at_col(&text, hi);
    (b0, b1, false)
}

/// Fields of a parent that name the function in it: `const f = () => {}`, `f: function () {}`.
const NAMING_FIELDS: &[&str] = &["name", "left", "key", "pattern"];

fn class_kind(node: &str) -> &'static str {
    for (part, kind) in [
        ("struct", "Struct"),
        ("enum", "Enum"),
        ("union", "Union"),
        ("trait", "Trait"),
        ("interface", "Interface"),
    ] {
        if node.contains(part) {
            return kind;
        }
    }
    match node {
        "impl_item" => "Impl",
        "type_alias_declaration" | "type_declaration" => "Type",
        "module" | "mod_item" => "Module",
        _ => "Class",
    }
}

/// A short, one-line name.
fn plain(doc: &mut Doc, n: Node) -> Option<String> {
    let t = doc.text(n);
    let t = t.trim();
    (!t.is_empty() && !t.contains('\n') && t.chars().count() <= 80).then(|| t.to_string())
}

/// The symbol's name and the byte where it starts. `None` for a closure with no name.
fn name_of(doc: &mut Doc, n: Node) -> Option<(String, usize)> {
    if n.kind() == "impl_item" {
        let ty = field(n, "type")?;
        let ty_name = plain(doc, ty)?;
        let name = match field(n, "trait").and_then(|t| plain(doc, t)) {
            Some(t) => format!("impl {t} for {ty_name}"),
            None => format!("impl {ty_name}"),
        };
        return Some((name, doc.start(n)));
    }
    if n.kind() == "type_declaration"
        && let Some(spec) = collect(n, |c| c.kind() == "type_spec").into_iter().next()
    {
        let id = field(spec, "name")?;
        return Some((plain(doc, id)?, doc.start(id)));
    }
    if let Some(id) = field(n, "name") {
        return Some((plain(doc, id)?, doc.start(id)));
    }
    if let Some(mut d) = field(n, "declarator") {
        while let Some(inner) = field(d, "declarator") {
            d = inner;
        }
        return Some((plain(doc, d)?, doc.start(d)));
    }
    let parent = n.parent()?;
    let id = NAMING_FIELDS
        .iter()
        .filter_map(|f| field(parent, f))
        .find(|c| c.id() != n.id())?;
    Some((plain(doc, id)?, doc.start(id)))
}
