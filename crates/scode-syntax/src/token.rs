//! Token kinds and tokens: the 8 kinds the NSH Editor theme can express.

use scode_proto::ByteRange;

/// One of the 8 theme token kinds the NSH Editor can express.
///
/// These are exactly the variants of nsh-base `EditorToken` at
/// references/nsh/crates/nsh-base/src/editor/data.rs:380
/// (`pub enum EditorToken`, variants through line 397): Comment,
/// Keyword, String, Number, Title, Attr, Built, Deletion. The Editor
/// cannot colour variables, operators or punctuation as distinct
/// classes (docs/prd/050-syntax-intel.md section 4), so captures that
/// map to none of these 8 are dropped by the highlighter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TokenKind {
    /// Comments (italic in NSH).
    Comment,
    /// Keywords, and operators that are words (for example `as`).
    Keyword,
    /// Strings, regular expressions and escapes.
    String,
    /// Numbers, constants and literals (`true`, `null`).
    Number,
    /// Names of functions and classes.
    Title,
    /// Attributes, parameters, properties, keys, `self` / `this`.
    Attr,
    /// Built-ins: types, functions, macros; tags.
    Built,
    /// Removed lines (diffs); tree-sitter captures rarely produce it.
    #[default]
    Deletion,
}

impl TokenKind {
    /// All 8 kinds, in NSH declaration order.
    pub const ALL: [Self; 8] = [
        Self::Comment,
        Self::Keyword,
        Self::String,
        Self::Number,
        Self::Title,
        Self::Attr,
        Self::Built,
        Self::Deletion,
    ];

    /// Stable lowercase name: comment, keyword, string, number,
    /// title, attr, built, deletion.
    #[must_use]
    #[inline]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Comment => "comment",
            Self::Keyword => "keyword",
            Self::String => "string",
            Self::Number => "number",
            Self::Title => "title",
            Self::Attr => "attr",
            Self::Built => "built",
            Self::Deletion => "deletion",
        }
    }
}

/// Whether `scope` names `prefix` itself or a dotted child of it
/// (so `string` matches `string` and `string.escape`, not `strings`).
#[inline]
fn scope_has_prefix(scope: &str, prefix: &str) -> bool {
    match scope.strip_prefix(prefix) {
        Some(rest) => rest.is_empty() || rest.starts_with('.'),
        None => false,
    }
}

/// Whether `scope` has any of `prefixes` as a dotted prefix.
#[inline]
fn scope_has_any(scope: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| scope_has_prefix(scope, p))
}

/// Maps a tree-sitter highlight capture name -- or a TextMate scope --
/// to one of the 8 expressible [`TokenKind`]s.
///
/// The mapping and its precedence replicate NSH's
/// `EditorToken::from_scope` at
/// references/nsh/crates/nsh-base/src/editor/highlighter.rs:256
/// (through line 341): a leading '@' is stripped, dotted prefixes
/// match, and groups are tested in NSH's order (comment, string,
/// deletion, attr, number, built, title, keyword), which is why
/// `type.builtin` is Built, `function.macro` is Built and
/// `constant.builtin` is Number. Returns None for what keeps the
/// text's own colour: variables, punctuation and operators.
#[must_use]
pub fn token_kind_for_capture(scope: &str) -> Option<TokenKind> {
    let scope = scope.trim_start_matches('@');
    if scope_has_any(scope, &["comment"]) {
        Some(TokenKind::Comment)
    } else if scope_has_any(
        scope,
        &[
            "string",
            "character",
            "escape",
            "regexp",
            "constant.character.escape",
            "markup.inserted",
            "diff.plus",
        ],
    ) {
        Some(TokenKind::String)
    } else if scope_has_any(scope, &["markup.deleted", "diff.minus"]) {
        Some(TokenKind::Deletion)
    } else if scope_has_any(
        scope,
        &[
            "variable.builtin",
            "variable.parameter",
            "variable.member",
            "variable.other.member",
            "variable.other.property",
            "variable.language",
            "parameter",
            "property",
            "field",
            "attribute",
            "label",
            "key",
            "entity.other.attribute-name",
            "support.type.property-name",
            "tag.attribute",
        ],
    ) {
        Some(TokenKind::Attr)
    } else if scope_has_any(scope, &["number", "float", "boolean", "constant"]) {
        Some(TokenKind::Number)
    } else if scope_has_any(
        scope,
        &[
            "function.builtin",
            "function.macro",
            "type",
            "tag",
            "support.function.builtin",
            "support.macro",
            "support.type",
            "entity.name.tag",
        ],
    ) {
        Some(TokenKind::Built)
    } else if scope_has_any(
        scope,
        &[
            "function",
            "method",
            "constructor",
            "module",
            "namespace",
            "title",
            "support.function",
            "support.class",
            "entity.name",
            "entity.other.inherited-class",
        ],
    ) {
        Some(TokenKind::Title)
    } else if scope_has_any(
        scope,
        &[
            "keyword",
            "storage",
            "conditional",
            "repeat",
            "include",
            "exception",
            "markup.heading",
        ],
    ) {
        Some(TokenKind::Keyword)
    } else {
        None
    }
}

/// One highlighted span: a half-open byte range and its kind.
///
/// Byte offsets (not UTF-16) because the NSH highlighter API is
/// byte-based (docs/prd/040-editor-substrate.md section 5.4 and
/// references/nsh/crates/nsh-base/src/editor/buffer.rs lines 1-9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EditorToken {
    /// Half-open byte range `[start, end)` in the document snapshot.
    pub range: ByteRange,
    /// The expressible kind of this span.
    pub kind: TokenKind,
}

impl EditorToken {
    /// Creates a token from its range and kind.
    #[must_use]
    #[inline]
    pub const fn new(range: ByteRange, kind: TokenKind) -> Self {
        Self { range, kind }
    }
}

/// The result of one budgeted highlight call.
///
/// When `complete` is false the caller must call again with a range
/// starting at `next_from`; tokens in this batch are clipped to
/// `[requested.start, next_from)` so concatenated batches, merged
/// where touching neighbours share a kind, equal the token list
/// produced by slicing to completion. Segments over the
/// overlapping-node cap (deep ERROR trees, W10 HIGH-1) drop their
/// tokens deterministically on every path that meets them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TokenBatch {
    /// Tokens found in this slice, sorted by start, disjoint.
    pub tokens: Vec<EditorToken>,
    /// Whether the whole requested range was highlighted.
    pub complete: bool,
    /// Resume offset: `range.end` when complete, else the first
    /// not-yet-highlighted byte.
    pub next_from: u32,
}

impl TokenBatch {
    /// Whether every requested byte was highlighted.
    #[must_use]
    #[inline]
    pub const fn is_complete(&self) -> bool {
        self.complete
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_kind_all_eight_in_nsh_order() {
        assert_eq!(TokenKind::ALL.len(), 8);
        assert_eq!(TokenKind::ALL[0], TokenKind::Comment);
        assert_eq!(TokenKind::ALL[7], TokenKind::Deletion);
        assert_eq!(TokenKind::Comment.name(), "comment");
        assert_eq!(TokenKind::Deletion.name(), "deletion");
        assert_eq!(TokenKind::default(), TokenKind::Deletion);
    }

    #[test]
    fn capture_mapping_matches_nsh_from_scope() {
        let cases: &[(&str, Option<TokenKind>)] = &[
            ("comment", Some(TokenKind::Comment)),
            ("comment.documentation", Some(TokenKind::Comment)),
            ("@keyword.control", Some(TokenKind::Keyword)),
            ("string", Some(TokenKind::String)),
            ("string.escape", Some(TokenKind::String)),
            ("escape", Some(TokenKind::String)),
            ("character", Some(TokenKind::String)),
            ("number", Some(TokenKind::Number)),
            ("float", Some(TokenKind::Number)),
            ("constant.builtin", Some(TokenKind::Number)),
            ("boolean", Some(TokenKind::Number)),
            ("constant", Some(TokenKind::Number)),
            ("type", Some(TokenKind::Built)),
            ("type.builtin", Some(TokenKind::Built)),
            ("function.macro", Some(TokenKind::Built)),
            ("function", Some(TokenKind::Title)),
            ("function.method", Some(TokenKind::Title)),
            ("constructor", Some(TokenKind::Title)),
            ("property", Some(TokenKind::Attr)),
            ("variable.parameter", Some(TokenKind::Attr)),
            ("variable.builtin", Some(TokenKind::Attr)),
            ("label", Some(TokenKind::Attr)),
            ("attribute", Some(TokenKind::Attr)),
            ("entity.name.tag", Some(TokenKind::Built)),
            ("tag", Some(TokenKind::Built)),
            ("markup.deleted", Some(TokenKind::Deletion)),
            ("diff.minus", Some(TokenKind::Deletion)),
            ("diff.plus", Some(TokenKind::String)),
            ("storage.type.rust", Some(TokenKind::Keyword)),
            // Not expressible in the 8-kind theme: plain text.
            ("variable", None),
            ("operator", None),
            ("punctuation.bracket", None),
            ("strings", None),
            ("", None),
        ];
        for (scope, want) in cases {
            assert_eq!(token_kind_for_capture(scope), *want, "scope {scope}");
        }
    }
}
