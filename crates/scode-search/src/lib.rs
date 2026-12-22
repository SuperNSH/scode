#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Workspace text search, ast-grep structural search, and palette
//! fuzzy matching for scode (PRD 090 §5, PRD 050 §6, PRD 010 F-03).
//!
//! Dependency direction (docs/project-structure.md §3): this crate
//! depends on `scode-proto`, `scode-doc`, `scode-syntax` and
//! `scode-index` below it, plus `grep-searcher`/`grep-regex`,
//! `regex`, `memchr`, `ignore`, `ast-grep-core`/`ast-grep-language`
//! and `serde-saphyr` for YAML rules. It never depends on `nsh`,
//! `tokio`, `lsp-types`, `nucleo-matcher` (M2), `globset` directly
//! (glob syntax goes through `ignore::overrides`) or `memmap2`
//! directly (mmap choice goes through `grep_searcher::MmapChoice`,
//! and is `never()` by default here).
//!
//! Concurrency model (specs/tla/SearchCancel.tla): a producer walks
//! files into a bounded pending window, a pool of std worker threads
//! searches files, and the calling thread emits results to the sink
//! in dispatch ("walk") order. Cancellation is generation based:
//! after [`CancelToken::cancel`], no result from an older generation
//! is ever emitted again, and every worker is joined before
//! `search_text`/`search_structural` returns.

/// Cancellation token shared by a search and its workers.
pub mod cancel;
/// Fuzzy palette/command matching.
pub mod palette;
/// ast-grep structural search and YAML rules.
pub mod structural;
/// Workspace text search over the `grep-searcher` engine.
pub mod text;

mod pool;

pub use cancel::CancelToken;
pub use palette::PaletteMatcher;
pub use scode_proto::Utf16Range as TextRange;
pub use structural::{
    ApplyPlan, LangId, RuleSpec, StopBy, StructuralMatch, StructuralQuery, StructuralSink,
    build_apply_plan, search_structural, search_structural_text, support_lang_for,
    support_lang_from_name,
};
pub use text::{
    Case, CollectSink, CompiledTextQuery, FileMatch, MatchSink, TextQuery, search_slice,
    search_slice_compiled, search_text,
};

use std::path::PathBuf;
use std::time::Duration;

/// Default result cap for text search (PRD 090 §5: 10k, then truncated).
pub const DEFAULT_MAX_RESULTS: usize = 10_000;
/// Text files larger than this are skipped (PRD 090 §5: > 5 MB).
pub const MAX_TEXT_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// Structural files larger than this are skipped unless opted in
/// (PRD 050 §6: > 2 MB).
pub const MAX_STRUCTURAL_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Default structural fuel: max tree-node visits per file (PRD 050 §6).
pub const DEFAULT_FUEL_NODES: u64 = 2_000_000;
/// Maximum files dispatched ahead of the emission cursor. This is
/// the bounded pending queue of `SearchCancel.tla` (`MaxQueue` in
/// the model; the production bound is larger for throughput).
pub const MAX_INFLIGHT_FILES: u64 = 512;

/// Outcome counters for one search run.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchReport {
    /// Files examined by workers (including skipped binary/large files).
    pub files: usize,
    /// Matches delivered to the sink.
    pub matches: usize,
    /// True when the result cap was reached (or the sink reported
    /// truncation) and the search stopped early.
    pub truncated: bool,
    /// True when the run ended because the cancel token fired.
    pub cancelled: bool,
    /// True when an index supplied the file list but its
    /// enumeration was incomplete or capped (W9 M6): results may
    /// silently miss files the index had not scanned yet. Always
    /// false for walker searches.
    pub partial: bool,
    /// Text files skipped because they contain a NUL byte
    /// (W9 L8). Always 0 for structural search.
    pub binary_skipped: usize,
    /// Wall time of the whole run, including worker joins.
    pub elapsed: Duration,
}

/// Typed event form of a search stream, for UI-boundary adapters
/// that prefer a push enum over the callback traits. The callback
/// traits ([`MatchSink`], [`StructuralSink`]) are the primary API;
/// this type exists so adapters do not need to invent their own.
#[derive(Debug, Clone, PartialEq)]
pub enum SearchEvent {
    /// A file's results are about to be emitted (walk order).
    FileStarted {
        /// File being emitted.
        path: PathBuf,
    },
    /// One text match.
    Match(FileMatch),
    /// A file's results have all been emitted.
    FileDone {
        /// File that finished.
        path: PathBuf,
        /// Matches emitted for this file.
        matches: usize,
    },
    /// The result cap was reached.
    Truncated,
    /// The token was cancelled; no further matches will follow.
    Cancelled,
    /// The search finished normally.
    Done,
}
