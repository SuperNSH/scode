//! Language packs: compiled grammars and queries, plus the registry
//! that resolves paths and first lines to a pack.

use crate::token::{TokenKind, token_kind_for_capture};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use tree_sitter::{Language, Query};

/// Builds a tree-sitter [`Language`] from a grammar crate's
/// `LANGUAGE` constant (a `tree_sitter_language::LanguageFn`).
/// This is the one place scode-syntax names that type, so grammar
/// crates (tree-sitter-rust, tree-sitter-json, ...) stay behind it.
#[must_use]
#[inline]
pub fn language_from_fn(language_fn: tree_sitter_language::LanguageFn) -> Language {
    Language::new(language_fn)
}

/// Interned language identifier: a small index into the registry's
/// name table. No `String` is carried per token or per document;
/// the human-readable name lives once in the registry (and in
/// `Pack::id`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LanguageId(
    /// Index into the registry name table.
    pub u32,
);

impl LanguageId {
    /// Creates an identifier from its underlying index.
    #[must_use]
    #[inline]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// Returns the underlying index.
    #[must_use]
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

impl fmt::Display for LanguageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "lang:{}", self.0)
    }
}

impl From<u32> for LanguageId {
    fn from(value: u32) -> Self {
        Self(value)
    }
}

/// Which aspect of a pack a [`PackWarning`] refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PackAspect {
    /// The highlights query.
    Highlights,
    /// The folds query.
    Folds,
    /// The brackets query.
    Brackets,
    /// Registration-time conflicts (duplicate extension or filename).
    Registration,
}

/// A non-fatal pack problem: one aspect is disabled, the rest of
/// the pack still works (docs/prd/050-syntax-intel.md section 9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackWarning {
    /// Pack `id` the warning belongs to.
    pub pack_id: String,
    /// Aspect that was disabled or conflicted.
    pub aspect: PackAspect,
    /// Human-readable detail (including the query error position).
    pub message: String,
}

impl PackWarning {
    /// Creates a warning.
    #[must_use]
    #[inline]
    pub fn new(pack_id: impl Into<String>, aspect: PackAspect, message: impl Into<String>) -> Self {
        Self {
            pack_id: pack_id.into(),
            aspect,
            message: message.into(),
        }
    }
}

/// `E_PARSE` for a failed query compile (cold error path).
#[cold]
fn query_err(aspect: &str, pack_id: &str, error: &tree_sitter::QueryError) -> ScodeError {
    ScodeError::new(
        ErrorCode::Parse,
        format!(
            "{aspect} query for pack {pack_id} failed at row {} column {} (offset {}): {}",
            error.row, error.column, error.offset, error.message
        ),
    )
}

/// `E_CONFLICT` for a duplicate pack registration (cold).
#[cold]
fn duplicate_pack_err(pack_id: &str) -> ScodeError {
    ScodeError::new(
        ErrorCode::Conflict,
        format!("language pack {pack_id:?} is already registered"),
    )
}

/// `E_PARSE` for an unusable pack definition (cold).
#[cold]
fn invalid_pack_err(message: String) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message)
}

/// Uncompiled pack inputs: metadata plus query sources, as parsed
/// from a `pack.toml` and its `.scm` files by scode-languages
/// (docs/prd/050-syntax-intel.md section 3). [`Pack::compile`]
/// turns this into a [`Pack`] once, at registration.
#[derive(Clone, Debug)]
pub struct PackSpec {
    /// Pack id, for example "rust".
    pub id: String,
    /// File extensions without the dot, for example ["rs"].
    pub extensions: Vec<String>,
    /// Exact file names, for example ["Makefile"].
    pub filenames: Vec<String>,
    /// Line-comment token, for example "//".
    pub line_comment: Option<String>,
    /// Block-comment delimiters (open, close), for example "/*", "*/".
    pub block_comment: Option<(String, String)>,
    /// Statically linked grammar.
    pub grammar: Language,
    /// Highlights query source (required; must define at least one
    /// pattern).
    pub highlights_query: String,
    /// Folds query source; captures named @fold are fold ranges.
    pub folds_query: Option<String>,
    /// Brackets query source; captures named @open and @close are
    /// bracket tokens.
    pub brackets_query: Option<String>,
    /// LSP recipe id from pack.toml (`lsp = ...`), if any.
    pub lsp_recipe: Option<String>,
}

/// A compiled language pack: grammar plus the highlights query,
/// compiled at registration. Folds and brackets queries compile
/// lazily on first use; a broken one disables only that aspect,
/// is logged with tracing::warn!, and is reported as a
/// PackWarning via Pack::drain_warnings.
/// A broken highlights query refuses the pack with E_PARSE
/// (plain text must be a visible fallback, never silent).
#[derive(Debug)]
pub struct Pack {
    /// Pack id, matching `pack.toml` (`id = ...`).
    pub id: String,
    /// File extensions without the dot.
    pub extensions: Vec<String>,
    /// Exact file names.
    pub filenames: Vec<String>,
    /// Line-comment token, if the language has one.
    pub line_comment: Option<String>,
    /// Block-comment delimiters (open, close), if any.
    pub block_comment: Option<(String, String)>,
    /// Statically linked grammar.
    pub grammar: Language,
    /// Compiled highlights query.
    pub highlights: Query,
    folds_source: Option<String>,
    brackets_source: Option<String>,
    folds_cell: std::sync::OnceLock<Option<Query>>,
    brackets_cell: std::sync::OnceLock<Option<Query>>,
    lazy_warnings: std::sync::Mutex<Vec<PackWarning>>,
    /// LSP recipe id, if the pack declares one.
    pub lsp_recipe: Option<String>,
    /// Per-capture-index token-kind mapping, computed once from
    /// the highlights query's capture names.
    capture_kinds: Vec<Option<TokenKind>>,
}

impl Pack {
    /// Compiles a PackSpec: the highlights query must compile
    /// and be non-empty (else E_PARSE); folds/brackets query
    /// sources are stored and compiled on first use. Capture
    /// names are pre-mapped to TokenKinds here so highlighting
    /// does no string work per token.
    pub fn compile(spec: PackSpec) -> ScodeResult<(Self, Vec<PackWarning>)> {
        if spec.id.trim().is_empty() {
            return Err(invalid_pack_err("pack id must not be empty".to_string()));
        }
        if spec.highlights_query.trim().is_empty() {
            return Err(invalid_pack_err(format!(
                "highlights query for pack {:?} must not be empty",
                spec.id
            )));
        }
        let highlights = Query::new(&spec.grammar, &spec.highlights_query)
            .map_err(|e| query_err("highlights", &spec.id, &e))?;
        if highlights.pattern_count() == 0 {
            return Err(invalid_pack_err(format!(
                "highlights query for pack {:?} defines no patterns",
                spec.id
            )));
        }
        let warnings = Vec::new();
        let capture_kinds = highlights
            .capture_names()
            .iter()
            .map(|name| token_kind_for_capture(name))
            .collect();
        Ok((
            Self {
                id: spec.id,
                extensions: spec.extensions,
                filenames: spec.filenames,
                line_comment: spec.line_comment,
                block_comment: spec.block_comment,
                grammar: spec.grammar,
                highlights,
                folds_source: spec.folds_query,
                brackets_source: spec.brackets_query,
                folds_cell: std::sync::OnceLock::new(),
                brackets_cell: std::sync::OnceLock::new(),
                lazy_warnings: std::sync::Mutex::new(Vec::new()),
                lsp_recipe: spec.lsp_recipe,
                capture_kinds,
            },
            warnings,
        ))
    }

    /// Token kind for a highlights capture index, or None when the
    /// capture is not expressible in the 8-kind theme (or the index
    /// is out of range, defensively).
    #[must_use]
    #[inline]
    pub(crate) fn capture_kind(&self, index: u32) -> Option<TokenKind> {
        self.capture_kinds
            .get(index as usize)
            .copied()
            .unwrap_or_default()
    }

    /// The compiled folds query, compiled on first use. None
    /// when the pack declares no folds query or it is broken
    /// (the aspect stays disabled; see drain_warnings).
    #[must_use]
    pub fn folds(&self) -> Option<&Query> {
        self.folds_cell
            .get_or_init(|| self.compile_lazy(PackAspect::Folds, "folds", &self.folds_source))
            .as_ref()
    }

    /// The compiled brackets query, compiled on first use. None
    /// when the pack declares no brackets query or it is broken
    /// (the aspect stays disabled; see drain_warnings).
    #[must_use]
    pub fn brackets(&self) -> Option<&Query> {
        self.brackets_cell
            .get_or_init(|| {
                self.compile_lazy(PackAspect::Brackets, "brackets", &self.brackets_source)
            })
            .as_ref()
    }

    fn compile_lazy(
        &self,
        aspect: PackAspect,
        aspect_name: &str,
        source: &Option<String>,
    ) -> Option<Query> {
        let (query, warning) = compile_lazy_query(
            &self.grammar,
            source.as_deref(),
            aspect,
            aspect_name,
            &self.id,
        );
        if let Some(warning) = warning {
            tracing::warn!(
                pack_id = %warning.pack_id,
                aspect = ?warning.aspect,
                "{}",
                warning.message
            );
            if let Ok(mut guard) = self.lazy_warnings.lock() {
                guard.push(warning);
            }
        }
        query
    }

    /// Warnings from lazy folds/brackets compiles, drained so
    /// each is reported once. Broken aspects surface here at
    /// first use instead of at registration; each is also
    /// logged with tracing::warn! at first use.
    #[must_use]
    pub fn drain_warnings(&self) -> Vec<PackWarning> {
        self.lazy_warnings
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }
}

fn compile_lazy_query(
    grammar: &Language,
    source: Option<&str>,
    aspect: PackAspect,
    aspect_name: &str,
    pack_id: &str,
) -> (Option<Query>, Option<PackWarning>) {
    let Some(source) = source else {
        return (None, None);
    };
    match Query::new(grammar, source) {
        Ok(query) if query.pattern_count() > 0 => (Some(query), None),
        Ok(_) => (
            None,
            Some(PackWarning::new(
                pack_id,
                aspect,
                format!(
                    "{aspect_name} query for pack {pack_id} defines no patterns; aspect disabled"
                ),
            )),
        ),
        Err(error) => {
            let err = query_err(aspect_name, pack_id, &error);
            (None, Some(PackWarning::new(pack_id, aspect, err.message)))
        }
    }
}

/// Registry of compiled packs, keyed by interned [`LanguageId`]
/// with name, filename and extension tables resolved once at
/// registration.
#[derive(Default)]
pub struct Registry {
    /// Packs in registration order; index is the LanguageId.
    packs: Vec<Arc<Pack>>,
    /// Pack id -> LanguageId.
    by_name: HashMap<String, LanguageId>,
    /// Lowercased extension (no dot) -> LanguageId, first wins.
    by_extension: HashMap<String, LanguageId>,
    /// Exact file name -> LanguageId, first wins.
    by_filename: HashMap<String, LanguageId>,
}

impl Registry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a compiled pack and returns any non-fatal
    /// warnings (extensions or filenames already claimed by an
    /// earlier pack; the first registration wins).
    ///
    /// Registering a pack whose id is already present is
    /// `E_CONFLICT`.
    pub fn register(&mut self, pack: Pack) -> ScodeResult<Vec<PackWarning>> {
        if self.by_name.contains_key(&pack.id) {
            return Err(duplicate_pack_err(&pack.id));
        }
        let index = u32::try_from(self.packs.len())
            .map_err(|_| ScodeError::internal("language registry overflow"))?;
        let id = LanguageId(index);
        let mut warnings = Vec::new();
        for extension in &pack.extensions {
            let key = extension.trim_start_matches('.').to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            match self.by_extension.entry(key.clone()) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(id);
                }
                std::collections::hash_map::Entry::Occupied(slot) => {
                    let owner = self
                        .packs
                        .get(slot.get().0 as usize)
                        .map_or_else(|| "?".to_string(), |p| p.id.clone());
                    warnings.push(PackWarning::new(
                        &pack.id,
                        PackAspect::Registration,
                        format!(
                            "extension {key:?} already claimed by pack {owner:?}; first registration wins"
                        ),
                    ));
                }
            }
        }
        for filename in &pack.filenames {
            match self.by_filename.entry(filename.clone()) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(id);
                }
                std::collections::hash_map::Entry::Occupied(slot) => {
                    let owner = self
                        .packs
                        .get(slot.get().0 as usize)
                        .map_or_else(|| "?".to_string(), |p| p.id.clone());
                    warnings.push(PackWarning::new(
                        &pack.id,
                        PackAspect::Registration,
                        format!(
                            "filename {filename:?} already claimed by pack {owner:?}; first registration wins"
                        ),
                    ));
                }
            }
        }
        self.by_name.insert(pack.id.clone(), id);
        self.packs.push(Arc::new(pack));
        Ok(warnings)
    }

    /// Looks a pack up by interned id.
    #[must_use]
    #[inline]
    pub fn get(&self, id: LanguageId) -> Option<&Pack> {
        self.packs.get(id.0 as usize).map(Arc::as_ref)
    }

    /// Looks a pack up by interned id (alias of [`Registry::get`]).
    #[must_use]
    #[inline]
    pub fn by_id(&self, id: LanguageId) -> Option<&Pack> {
        self.get(id)
    }

    /// Shared handle to a pack, for documents that outlive the
    /// registry borrow.
    #[must_use]
    #[inline]
    pub(crate) fn pack_arc(&self, id: LanguageId) -> Option<Arc<Pack>> {
        self.packs.get(id.0 as usize).cloned()
    }

    /// Resolves a pack id string ("rust") to its interned id.
    #[must_use]
    #[inline]
    pub fn by_name(&self, name: &str) -> Option<LanguageId> {
        self.by_name.get(name).copied()
    }

    /// The registered name for an interned id (the name table).
    #[must_use]
    #[inline]
    pub fn name(&self, id: LanguageId) -> Option<&str> {
        self.packs.get(id.0 as usize).map(|p| p.id.as_str())
    }

    /// Resolves a path to a pack: exact file name first, then
    /// extension (ASCII case-insensitive). Unknown paths are None
    /// (plain text), never an error.
    #[must_use]
    pub fn by_path(&self, path: &Path) -> Option<LanguageId> {
        if let Some(file_name) = path.file_name().and_then(|n| n.to_str())
            && let Some(id) = self.by_filename.get(file_name)
        {
            return Some(*id);
        }
        let extension = path.extension().and_then(|e| e.to_str())?;
        self.by_extension
            .get(&extension.to_ascii_lowercase())
            .copied()
    }

    /// Resolves a language from one first line: a shebang
    /// (`#!/usr/bin/env python`-style, with simple `env` option and
    /// assignment skipping, and a trailing version suffix such as
    /// `python3.11` trimmed), a vim modeline (`vim: set
    /// filetype=rust:` or `vim: ft=rust`), or an Emacs mode cookie
    /// (`-*- rust -*-` or `-*- mode: rust -*-`). The extracted
    /// interpreter or filetype name is matched against pack ids
    /// first, then extensions. Anything else is None.
    #[must_use]
    pub fn by_first_line(&self, first_line: &str) -> Option<LanguageId> {
        let line = first_line.trim();
        if let Some(rest) = line.strip_prefix("#!") {
            return self.by_shebang(rest);
        }
        if let Some(id) = self.by_vim_modeline(line) {
            return Some(id);
        }
        self.by_emacs_mode(line)
    }

    /// Shebang resolution for the text after the opening hash-bang.
    fn by_shebang(&self, rest: &str) -> Option<LanguageId> {
        let mut tokens = rest.split_whitespace();
        let first = tokens.next()?;
        let mut interpreter = basename(first);
        if interpreter == "env" {
            interpreter = loop {
                let token = tokens.next()?;
                if token.starts_with('-') || token.contains('=') {
                    continue;
                }
                break basename(token);
            };
        }
        if let Some(id) = self.lookup_name(interpreter) {
            return Some(id);
        }
        // Trim a trailing version (python3.11 -> python) and retry.
        let trimmed = interpreter.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        if trimmed != interpreter {
            return self.lookup_name(trimmed);
        }
        None
    }

    /// Vim modeline resolution (`filetype=`, `ft=`).
    fn by_vim_modeline(&self, line: &str) -> Option<LanguageId> {
        let start = line.find("vim:")? + "vim:".len();
        let rest = &line[start..];
        for key in ["filetype=", "ft="] {
            if let Some(pos) = rest.find(key) {
                let value = &rest[pos + key.len()..];
                let name: String = value
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '+' | '.'))
                    .collect();
                if !name.is_empty()
                    && let Some(id) = self.lookup_name(&name)
                {
                    return Some(id);
                }
            }
        }
        None
    }

    /// Emacs `-*-` mode cookie resolution.
    fn by_emacs_mode(&self, line: &str) -> Option<LanguageId> {
        let start = line.find("-*-")? + "-*-".len();
        let rest = line[start..].trim_start();
        let name = if let Some(mode) = rest.strip_prefix("mode:") {
            mode.trim_start()
                .chars()
                .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '+' | '.'))
                .collect::<String>()
        } else {
            rest.chars()
                .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '+' | '.'))
                .collect::<String>()
        };
        if name.is_empty() {
            return None;
        }
        self.lookup_name(&name)
    }

    /// Matches a bare name against pack ids, then extensions
    /// (ASCII case-insensitive for extensions).
    fn lookup_name(&self, name: &str) -> Option<LanguageId> {
        if let Some(id) = self.by_name.get(name) {
            return Some(*id);
        }
        self.by_extension.get(&name.to_ascii_lowercase()).copied()
    }

    /// Number of registered packs.
    #[must_use]
    #[inline]
    pub fn len(&self) -> usize {
        self.packs.len()
    }

    /// Whether no pack is registered.
    #[must_use]
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.packs.is_empty()
    }

    /// All registered packs, in LanguageId order.
    #[inline]
    pub fn packs(&self) -> impl Iterator<Item = &Pack> {
        self.packs.iter().map(Arc::as_ref)
    }
}

/// The portion of a token after the last path separator.
fn basename(token: &str) -> &str {
    token.rsplit('/').next().unwrap_or(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basename_and_language_id() {
        assert_eq!(basename("/usr/bin/env"), "env");
        assert_eq!(basename("python3"), "python3");
        assert_eq!(basename("/"), "");
        assert_eq!(LanguageId::new(3).as_u32(), 3);
        assert_eq!(LanguageId::from(3).to_string(), "lang:3");
    }

    struct W34Capture {
        events: Arc<std::sync::Mutex<Vec<String>>>,
    }

    struct W34Visit {
        fields: Vec<String>,
    }

    impl tracing::field::Visit for W34Visit {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.fields.push(format!("{}={value:?}", field.name()));
        }
    }

    impl tracing::Subscriber for W34Capture {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut visitor = W34Visit { fields: Vec::new() };
            event.record(&mut visitor);
            self.events
                .lock()
                .expect("capture lock")
                .push(visitor.fields.join(" "));
        }
        fn enter(&self, _span: &tracing::span::Id) {}
        fn exit(&self, _span: &tracing::span::Id) {}
    }

    #[test]
    fn w34_lazy_folds_warning_is_logged_at_first_use() {
        let foreign = scode_languages::builtin_packs()
            .expect("builtin packs")
            .into_iter()
            .find(|s| s.id == "rust")
            .expect("rust spec");
        let spec = PackSpec {
            id: "broken-w34".to_string(),
            extensions: foreign.extensions.clone(),
            filenames: foreign.filenames.clone(),
            line_comment: foreign.line_comment.clone(),
            block_comment: foreign.block_comment.clone(),
            grammar: foreign.grammar.clone(),
            highlights_query: foreign.highlights_query.clone(),
            folds_query: Some("(function_item @fold".to_string()),
            brackets_query: Some("(((".to_string()),
            lsp_recipe: None,
        };
        let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
        let dispatch = tracing::Dispatch::new(W34Capture {
            events: Arc::clone(&captured),
        });
        let pack = tracing::dispatcher::with_default(&dispatch, || {
            let (pack, warnings) = Pack::compile(spec).expect("compile");
            assert!(
                warnings.is_empty(),
                "lazy aspects warn at first use: {warnings:?}"
            );
            assert!(pack.folds().is_none());
            assert!(pack.folds().is_none());
            pack
        });
        assert_eq!(pack.drain_warnings().len(), 1);
        let events = captured.lock().expect("capture lock");
        assert_eq!(
            events.iter().filter(|e| e.contains("broken-w34")).count(),
            1,
            "broken folds warning must be logged exactly once at first use: {events:?}"
        );
    }

    #[test]
    fn registry_empty_lookups_are_none() {
        let registry = Registry::new();
        assert!(registry.is_empty());
        assert_eq!(registry.len(), 0);
        assert!(registry.get(LanguageId::new(0)).is_none());
        assert_eq!(registry.by_name("rust"), None);
        assert_eq!(registry.by_path(Path::new("x.unknown")), None);
        assert_eq!(registry.by_first_line("#!/usr/bin/env python"), None);
    }
}
