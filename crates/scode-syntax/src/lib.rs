#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! tree-sitter grammar host: parsers, incremental edits, highlight
//! queries run within a time budget, fold and bracket queries, and
//! a bounded per-document token cache. No NSH types, no LSP, no
//! disk, no scode-doc (docs/prd/050-syntax-intel.md,
//! docs/project-structure.md sections 2-3).
//!
//! Design notes (the reviewer should check these first):
//!
//! - Highlight queries are compiled with a direct
//!   `tree_sitter::Query::new` lazily on first highlight or
//!   prewarm, cached per pack in a `OnceLock` (folds and brackets
//!   queries compile lazily on first use too), and
//!   highlighting runs a `QueryCursor` over the document's own
//!   incremental tree, not the
//!   `tree_sitter_highlight::Highlighter` event iterator: that
//!   iterator re-parses the supplied source internally
//!   (tree-sitter-highlight 0.27.3, src/highlight.rs layer
//!   construction), which would discard the edited tree, double
//!   the parse work after every keystroke, and cannot honour a
//!   per-slice time budget.
//! - `edited()` is record-only (tree edits only, O(edits));
//!   reparsing happens in `reparse()`, which the NSH job calls
//!   before highlighting -- the same split as NSH's
//!   `EditorHighlighter::{edited, highlight}` contract
//!   (references/nsh/crates/nsh-base/src/editor/highlighter.rs).
//! - The incremental oracle: pending edits always seed the
//!   parse from the previous tree, even when it has errors, in a
//!   single parser pass (the editor-standard tree-sitter path).
//!   From an error-free previous tree the result has an error
//!   exactly when a fresh parse would and equals a fresh parse
//!   when error-free (s-expression, node kinds and byte ranges).
//!   From an error tree the result equals a fresh parse whenever
//!   it is error-free; an error result may regroup nodes
//!   differently from a fresh parse and may stay an error for
//!   text a fresh parse accepts (stale error). Every node range
//!   lies within the text. Proven by proptests in scode-languages,
//!   including the revision-gap case of several edited() calls
//!   before one reparse.
//! - Public fallible operations return `ScodeResult` with stable
//!   codes; no public input panics (ranges are clamped or
//!   validated, arithmetic is checked at document boundaries).

/// Documents: parsers, incremental trees, budgeted highlighting.
pub mod document;
/// Per-document pool and bounded token cache.
pub mod engine;
/// Language packs and the registry.
pub mod pack;
/// The 8 expressible token kinds and highlight batches.
pub mod token;

pub use document::{ChangedRanges, Document, SyntaxNode, input_edit};
pub use engine::{HighlightEngine, MAX_IDLE, MAX_PER_DOC_CACHE_BYTES, MAX_TOTAL_CACHE_BYTES};
pub use pack::{LanguageId, Pack, PackAspect, PackSpec, PackWarning, Registry, language_from_fn};
pub use token::{EditorToken, TokenBatch, TokenKind, token_kind_for_capture};

/// tree-sitter's edit record, as accepted by `Document::edited`
/// (build with [`input_edit`]).
pub use tree_sitter::InputEdit;

/// Core protocol types re-exported for adapter convenience.
pub use scode_proto::{ByteRange, DocId, ErrorCode, Revision, ScodeError, ScodeResult};
