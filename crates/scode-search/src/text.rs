//! Workspace text search (PRD 090 §5) over `grep-searcher` +
//! `grep-regex`, walked with the `ignore` crate.
//!
//! File selection: when the caller supplies an `scode-index`
//! [`FileIndex`], its enumerated path list is consumed directly
//! (sorted for determinism) and no walk happens; include/exclude
//! globs are then applied through the same `ignore::overrides`
//! matcher the walker would use. With no index, selection is a
//! parallel `ignore::WalkBuilder` walk honouring `.gitignore`,
//! `.ignore`, global gitignore and hidden-file rules, with
//! `require_git(false)` so a `.gitignore` in a non-git workspace
//! root still applies (and with `parents(false)` so rules from
//! above the root never leak in).
//!
//! Index-supplied enumeration applies the same hidden-file and
//! symlink policy as the walker (W9 M2/M6): hidden components are
//! skipped, and symlink components are skipped unless
//! `follow_symlinks` is set (an explicitly-passed symlink file as
//! the root is still searched, as `rg` does).
//!
//! Per file: files > 5 MiB or containing a NUL byte anywhere are
//! skipped (counted in `SearchReport::binary_skipped`), the file
//! is read (never mmap: `MmapChoice::never()`) and searched as a
//! slice. Each worker stops collecting a file at the result cap,
//! and match spans come from a `regex`-crate compile mirroring
//! the grep matcher's case/whole-word options applied to the
//! line without its LF terminator (a trailing CR is kept, so
//! `cat\r$` spans include the CR exactly like `rg --json`).
//! Absolute UTF-16 ranges are computed in lossy coordinates with
//! a monotonic per-file cursor, so non-UTF-8 files neither
//! corrupt ranges nor cost O(file) per match. Literal queries take the fixed-string
//! path (`RegexMatcherBuilder::build_literals`, i.e. the
//! memmem/`memchr` literal extraction inside grep-regex) instead
//! of compiling the pattern as a regex. One [`FileMatch`] is
//! emitted per matching line (first match in the line), which is
//! the unit `rg --json` reports as one `match` message — the
//! parity harness in `tests/rg_parity.rs` compares exactly those
//! counts. `line` is 0-based; `column_utf16` and `range` are
//! UTF-16 code-unit coordinates (range absolute in the file),
//! computed with `scode-doc`'s byte<->UTF-16 mapping, never a
//! second mapper.
//!
//! [`FileIndex`]: scode_index::FileIndex

use crate::cancel::CancelToken;
use crate::pool;
use crate::{SearchReport, TextRange};
use scode_index::FileIndex;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::time::Instant;

/// Whether a path is a plain file (no error, no panic).
pub(crate) fn is_plain_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// Case sensitivity of a text query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Case {
    /// Sensitive iff the pattern contains an uppercase letter,
    /// insensitive otherwise (grep-regex smart case).
    #[default]
    Smart,
    /// Always case-sensitive.
    Sensitive,
    /// Always case-insensitive.
    Insensitive,
}

/// A workspace text search query. Construct with
/// [`TextQuery::default`] and set fields, or use struct literal
/// syntax with `..Default::default()`.
#[derive(Debug, Clone, PartialEq)]
pub struct TextQuery {
    /// Literal string or regex source (see `is_regex`).
    pub pattern: String,
    /// Case sensitivity mode.
    pub case: Case,
    /// Require word boundaries around the match.
    pub whole_word: bool,
    /// True: `pattern` is a regex; false: fixed literal string.
    pub is_regex: bool,
    /// Whitelist globs (`ignore::overrides` syntax, e.g. `*.rs`).
    pub include: Vec<String>,
    /// Blacklist globs (e.g. `target/**`); wins over `include`.
    pub exclude: Vec<String>,
    /// Maximum matches delivered before `truncated` stops the run.
    /// Default 10_000 (PRD 090 §5).
    pub max_results: usize,
    /// Follow symlinked directories during the walk.
    pub follow_symlinks: bool,
}

impl Default for TextQuery {
    fn default() -> Self {
        Self {
            pattern: String::new(),
            case: Case::Smart,
            whole_word: false,
            is_regex: false,
            include: Vec::new(),
            exclude: Vec::new(),
            max_results: crate::DEFAULT_MAX_RESULTS,
            follow_symlinks: false,
        }
    }
}

fn parse_err(message: String) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message)
}

impl TextQuery {
    /// Whether matching is effectively case-insensitive, resolving
    /// [`Case::Smart`] against the pattern text.
    #[must_use]
    pub fn case_insensitive_resolved(&self) -> bool {
        match self.case {
            Case::Sensitive => false,
            Case::Insensitive => true,
            Case::Smart => !self.pattern.chars().any(char::is_uppercase),
        }
    }

    /// Builds the `grep-regex` matcher for this query. Literal
    /// queries use the fixed-string builder. Errors are `E_PARSE`
    /// carrying the offending pattern.
    pub fn build_matcher(&self) -> ScodeResult<grep_regex::RegexMatcher> {
        let mut builder = grep_regex::RegexMatcherBuilder::new();
        match self.case {
            Case::Smart => {
                builder.case_smart(true);
            }
            Case::Sensitive => {
                builder.case_insensitive(false);
            }
            Case::Insensitive => {
                builder.case_insensitive(true);
            }
        }
        builder.word(self.whole_word);
        builder.multi_line(false);
        let result = if self.is_regex {
            builder.build(&self.pattern)
        } else {
            // Without fixed_strings(true), build_literals still
            // parses meta characters as regex syntax (found by the
            // W10 re-fuzz: literal "fn helper(" gave E_PARSE and
            // literal "a+b" would match as a regex).
            builder.fixed_strings(true);
            builder.build_literals(&[self.pattern.as_str()])
        };
        result.map_err(|e| parse_err(format!("invalid search pattern {:?}: {e}", self.pattern)))
    }

    /// Validates the query: non-empty single-line pattern within
    /// the audit size cap, compilable regex/literal matcher, and
    /// compilable include/exclude globs. All failures are
    /// `E_PARSE` with the offending text included; nothing panics.
    pub fn validate(&self) -> ScodeResult<()> {
        if self.pattern.is_empty() {
            return Err(parse_err("search pattern must not be empty".to_string()));
        }
        if self.pattern.len() > 4096 {
            return Err(parse_err(format!(
                "search pattern {:?} exceeds 4096 bytes",
                &self.pattern[..self.pattern.char_boundary_floor(64)]
            )));
        }
        if self.pattern.contains('\n') || self.pattern.contains('\r') {
            return Err(parse_err(format!(
                "search pattern {:?} contains a newline; multi-line search is not supported",
                self.pattern
            )));
        }
        self.build_matcher()?;
        if self.is_regex {
            regex::RegexBuilder::new(&self.pattern)
                .case_insensitive(self.case_insensitive_resolved())
                .build()
                .map_err(|e| {
                    parse_err(format!("invalid search pattern {:?}: {e}", self.pattern))
                })?;
        }
        // Glob validation through the same overrides builder the
        // walk uses (root is irrelevant for syntax checking).
        build_overrides(Path::new("."), self)?;
        Ok(())
    }
}

trait CharBoundaryFloor {
    fn char_boundary_floor(&self, max: usize) -> usize;
}

impl CharBoundaryFloor for str {
    fn char_boundary_floor(&self, max: usize) -> usize {
        let mut end = max.min(self.len());
        while end > 0 && !self.is_char_boundary(end) {
            end -= 1;
        }
        end
    }
}

/// Builds the `ignore::overrides` matcher for include/exclude.
/// Includes are whitelists; excludes are added afterwards with a
/// `!` prefix so a later ignore pattern wins over an earlier
/// whitelist match for the same path (gitignore last-match
/// semantics inside the override matcher).
fn build_overrides(root: &Path, q: &TextQuery) -> ScodeResult<Option<ignore::overrides::Override>> {
    if q.include.is_empty() && q.exclude.is_empty() {
        return Ok(None);
    }
    let mut builder = ignore::overrides::OverrideBuilder::new(root);
    for glob in &q.include {
        if glob.starts_with('!') {
            return Err(parse_err(format!(
                "include glob {glob:?} must not start with '!'"
            )));
        }
        builder
            .add(glob)
            .map_err(|e| parse_err(format!("invalid include glob {glob:?}: {e}")))?;
    }
    for glob in &q.exclude {
        if glob.starts_with('!') {
            return Err(parse_err(format!(
                "exclude glob {glob:?} must not start with '!'"
            )));
        }
        builder
            .add(&format!("!{glob}"))
            .map_err(|e| parse_err(format!("invalid exclude glob {glob:?}: {e}")))?;
    }
    builder
        .build()
        .map(Some)
        .map_err(|e| parse_err(format!("invalid include/exclude globs: {e}")))
}

/// Whether `path` passes an overrides matcher (index path case).
fn override_allows(
    ov: &Option<ignore::overrides::Override>,
    has_includes: bool,
    path: &Path,
) -> bool {
    let Some(ov) = ov else { return true };
    match ov.matched(path, false) {
        ignore::Match::Whitelist(_) => true,
        ignore::Match::Ignore(_) => false,
        ignore::Match::None => !has_includes,
    }
}

/// One matching line. `line` is 0-based; `range` is absolute in
/// the file in UTF-16 code units, half-open; `column_utf16` is
/// the 0-based UTF-16 column of the (first) match within the
/// line; `line_text` is the line without its terminator.
#[derive(Debug, Clone, PartialEq)]
pub struct FileMatch {
    /// File containing the match.
    pub path: PathBuf,
    /// 0-based line number.
    pub line: u32,
    /// 0-based UTF-16 column of the match in the line.
    pub column_utf16: u32,
    /// Absolute UTF-16 range of the match in the file, half-open.
    pub range: TextRange,
    /// Line text without terminator (lossy if the file is not
    /// valid UTF-8).
    pub line_text: Box<str>,
}

/// Receiver for text search results. Returning `false` from
/// `on_file`/`on_match` stops the search; the pool then drains
/// and joins all workers before `search_text` returns, and no
/// further sink calls happen after the returning call — not even
/// `on_file_done` (W9 L2). When the result cap stops a file
/// mid-file, `on_file_done` is called once with only the matches
/// actually emitted for that file. Implementations should not
/// panic; if they do, the pool stops, joins every thread, and
/// the panic propagates out of `search_text` (W9 M1).
pub trait MatchSink {
    /// Called once per file, in walk order, before its matches.
    /// `false` stops the search.
    fn on_file(&mut self, path: &Path) -> bool;
    /// Called per matching line, in file order within a file.
    /// `false` stops the search.
    fn on_match(&mut self, m: FileMatch) -> bool;
    /// Called after a file's emitted matches, with exactly the
    /// matches delivered via `on_match` for this file (a prefix
    /// of the worker's matches when the result cap fired).
    /// Not called after `on_match` returns `false` or on cancel.
    fn on_file_done(&mut self, path: &Path, matches: &[FileMatch]);
    /// Whether this sink considers itself truncated (its own cap
    /// fired). The search report ORs this with the query cap.
    fn truncated(&self) -> bool {
        false
    }
}

/// A sink that collects everything into memory. Useful for tests,
/// benches and small searches; unbounded by design — set
/// `truncated_flag` via [`CollectSink::set_truncated`] if an
/// adapter wants the report to reflect a sink-side cap.
#[derive(Debug, Default)]
pub struct CollectSink {
    /// Matched lines, in emission order.
    pub matches: Vec<FileMatch>,
    /// Files reported via `on_file`, in emission order.
    pub files: Vec<PathBuf>,
    truncated_flag: bool,
}

impl CollectSink {
    /// Creates an empty collecting sink.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks this sink truncated (reported by `truncated()`).
    pub fn set_truncated(&mut self) {
        self.truncated_flag = true;
    }
}

impl MatchSink for CollectSink {
    fn on_file(&mut self, path: &Path) -> bool {
        self.files.push(path.to_path_buf());
        true
    }

    fn on_match(&mut self, m: FileMatch) -> bool {
        self.matches.push(m);
        true
    }

    fn on_file_done(&mut self, _path: &Path, _matches: &[FileMatch]) {}

    fn truncated(&self) -> bool {
        self.truncated_flag
    }
}

/// Enumerates an index's paths without re-walking. The
/// `FileIndex` trait has no enumerate API, so enumeration uses
/// `search_paths("", MAX_ENTRIES)`: the empty query matches every
/// entry in `IgnoreIndex` (score 1.0) and resolves to the index's
/// path set in `FffIndex`; results are sorted ascending by path
/// for a deterministic dispatch order. `wait_ready` is awaited
/// briefly first so an fff background scan has a chance to
/// finish; a partial enumeration is searched as-is but flagged
/// via `IndexEnumeration::partial` (surfaced in `SearchReport`).
/// Hidden and symlink components are filtered to match the
/// walker policy (see `index_path_allowed`).
pub(crate) struct IndexEnumeration {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) partial: bool,
}

/// Whether any component of `path` below `root` (or the file name
/// itself, when `path` is not under `root`) is hidden (starts
/// with `.`), matching the walker's hidden-file policy.
fn has_hidden_component(root: &Path, path: &Path) -> bool {
    let is_hidden = |name: &std::ffi::OsStr| name.to_str().is_some_and(|s| s.starts_with('.'));
    match path.strip_prefix(root) {
        Ok(rel) => rel
            .components()
            .any(|c| matches!(c, std::path::Component::Normal(name) if is_hidden(name))),
        Err(_) => path.file_name().is_some_and(is_hidden),
    }
}

/// Index-enumeration policy shared with the walker (W9 M2/M6):
/// plain files only, hidden components skipped, symlink
/// components skipped unless `follow_symlinks`. One
/// `symlink_metadata` per path plus a cached check per distinct
/// ancestor directory (paths are sorted, so directories repeat
/// heavily) — no syscall-per-component-per-file blowup.
fn index_path_allowed(
    root: &Path,
    path: &Path,
    follow_symlinks: bool,
    dir_link_cache: &mut std::collections::HashMap<PathBuf, bool>,
) -> bool {
    if has_hidden_component(root, path) {
        return false;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let file_type = meta.file_type();
    if file_type.is_symlink() {
        return follow_symlinks && path.is_file();
    }
    if !file_type.is_file() {
        return false;
    }
    if follow_symlinks {
        return true;
    }
    let Ok(rel) = path.strip_prefix(root) else {
        return true;
    };
    let components: Vec<_> = rel.components().collect();
    let mut cur = root.to_path_buf();
    for comp in components.iter().take(components.len().saturating_sub(1)) {
        cur.push(comp.as_os_str());
        let is_link = match dir_link_cache.get(&cur) {
            Some(b) => *b,
            None => {
                let b = std::fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink());
                dir_link_cache.insert(cur.clone(), b);
                b
            }
        };
        if is_link {
            return false;
        }
    }
    true
}

pub(crate) fn index_paths(
    index: &dyn FileIndex,
    root: &Path,
    follow_symlinks: bool,
) -> ScodeResult<IndexEnumeration> {
    let _ = index.wait_ready(std::time::Duration::from_secs(5));
    let stats = index.stats();
    let raw: Vec<PathBuf> = index
        .search_paths("", scode_index::MAX_ENTRIES)?
        .into_iter()
        .map(|m| m.path)
        .collect();
    // Partial when the scan never completed, the wrapper cap was
    // exceeded, or enumeration returned fewer paths than the
    // index holds (the MAX_ENTRIES search limit truncated it).
    let partial = !stats.complete || stats.capped || raw.len() < stats.files;
    // Policy filtering is one metadata syscall per path; run it
    // in parallel chunks for large enumerations (each chunk owns
    // its ancestor cache). Small lists stay sequential.
    let mut paths: Vec<PathBuf> = if raw.len() >= 4096 {
        let nthreads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 8);
        let chunk_size = raw.len().div_ceil(nthreads);
        let chunks: Vec<&[PathBuf]> = raw.chunks(chunk_size).collect();
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(chunks.len());
            for &chunk in &chunks {
                handles.push(scope.spawn(move || {
                    let mut cache: std::collections::HashMap<PathBuf, bool> =
                        std::collections::HashMap::new();
                    chunk
                        .iter()
                        .filter(|p| index_path_allowed(root, p, follow_symlinks, &mut cache))
                        .cloned()
                        .collect::<Vec<PathBuf>>()
                }));
            }
            let mut out: Vec<PathBuf> = Vec::with_capacity(raw.len());
            for (handle, chunk) in handles.into_iter().zip(chunks.iter()) {
                match handle.join() {
                    Ok(mut v) => out.append(&mut v),
                    Err(_) => out.extend(chunk.iter().cloned()),
                }
            }
            out
        })
    } else {
        let mut dir_link_cache: std::collections::HashMap<PathBuf, bool> =
            std::collections::HashMap::new();
        raw.into_iter()
            .filter(|p| index_path_allowed(root, p, follow_symlinks, &mut dir_link_cache))
            .collect()
    };
    paths.sort();
    paths.dedup();
    Ok(IndexEnumeration { paths, partial })
}

#[derive(Debug, Default)]
struct EmitCounters {
    emitted: usize,
    truncated: bool,
}

struct EmitState<'a> {
    sink: &'a mut dyn MatchSink,
    max_results: usize,
    counters: Arc<std::sync::Mutex<EmitCounters>>,
    emitted_atomic: Arc<AtomicUsize>,
    cancel: CancelToken,
    generation: u64,
}

impl EmitState<'_> {
    fn emit_file(&mut self, path: &Path, items: Vec<FileMatch>) -> bool {
        // Cap already reached before this file starts: truncated,
        // and the sink never sees this file at all.
        {
            let mut counters = self.counters.lock().unwrap_or_else(|e| e.into_inner());
            if counters.emitted >= self.max_results && !items.is_empty() {
                counters.truncated = true;
                return false;
            }
        }
        if !self.sink.on_file(path) {
            return false;
        }
        for (idx, m) in items.iter().enumerate() {
            if !self.cancel.is_current(self.generation) {
                // DropStale at match granularity: a sink (or another
                // thread) may have cancelled mid-file. No further
                // sink calls, not even on_file_done.
                return false;
            }
            {
                let mut counters = self.counters.lock().unwrap_or_else(|e| e.into_inner());
                if counters.emitted >= self.max_results {
                    counters.truncated = true;
                    drop(counters);
                    // Only the emitted prefix is reported (W9 L2).
                    self.sink.on_file_done(path, &items[..idx]);
                    return false;
                }
                counters.emitted += 1;
                self.emitted_atomic
                    .store(counters.emitted, AtomicOrdering::Relaxed);
            }
            if !self.sink.on_match(m.clone()) {
                // No further sink calls after false (W9 L2).
                return false;
            }
        }
        self.sink.on_file_done(path, &items);
        true
    }
}

/// Searches `root` (a file or directory tree) for `q`, delivering
/// matches to `sink` in walk order. See the module docs for file
/// selection, skipping and coordinate semantics. `workers == 0`
/// selects available parallelism (capped). A missing `root` is
/// `E_NOT_FOUND`; an invalid query is `E_PARSE` before any I/O.
pub fn search_text(
    index: Option<&dyn FileIndex>,
    root: &Path,
    q: &TextQuery,
    sink: &mut dyn MatchSink,
    cancel: &CancelToken,
    workers: usize,
) -> ScodeResult<SearchReport> {
    let started = Instant::now();
    q.validate()?;
    if !root.exists() {
        return Err(ScodeError::new(
            ErrorCode::NotFound,
            format!("search root {} does not exist", root.display()),
        ));
    }
    let generation = cancel.generation();
    if cancel.is_cancelled() {
        cancel.acknowledge();
        return Ok(SearchReport {
            files: 0,
            matches: 0,
            truncated: false,
            cancelled: true,
            partial: false,
            binary_skipped: 0,
            elapsed: started.elapsed(),
        });
    }
    // max_results == 0 is defined up front (W9 L5): a truncated
    // empty report, no sink calls, no scan — for every corpus.
    if q.max_results == 0 {
        return Ok(SearchReport {
            files: 0,
            matches: 0,
            truncated: true,
            cancelled: false,
            partial: false,
            binary_skipped: 0,
            elapsed: started.elapsed(),
        });
    }
    let matcher = Arc::new(q.build_matcher()?);
    // Span regex mirroring the grep matcher (W9 H1): literal
    // patterns are escaped, regex patterns used as-is, both with
    // the resolved case mode and — for whole-word queries —
    // unicode word-half boundaries (grep-regex `into_word`).
    let range_source = if q.is_regex {
        q.pattern.clone()
    } else {
        regex::escape(&q.pattern)
    };
    let range_pattern = if q.whole_word {
        format!(r"\b{{start-half}}(?:{range_source})\b{{end-half}}")
    } else {
        range_source
    };
    let range_regex: Arc<regex::Regex> = Arc::new(
        regex::RegexBuilder::new(&range_pattern)
            .case_insensitive(q.case_insensitive_resolved())
            .build()
            .map_err(|e| parse_err(format!("invalid search pattern {:?}: {e}", q.pattern)))?,
    );
    let cap = q.max_results;

    // Pre-enumerate index paths (no walk) or prepare the walker.
    let mut enumeration_partial = false;
    let index_list: Option<Vec<PathBuf>> = match index {
        Some(idx) => {
            let ov = build_overrides(root, q)?;
            let has_includes = !q.include.is_empty();
            let enumeration = index_paths(idx, root, q.follow_symlinks)?;
            enumeration_partial = enumeration.partial;
            let paths = enumeration
                .paths
                .into_iter()
                .filter(|p| override_allows(&ov, has_includes, p))
                .collect();
            Some(paths)
        }
        None => None,
    };
    // Candidate prefilter eligibility (W9 M5, index path only):
    // case-sensitive literal queries can be prefiltered by exact
    // byte containment, a superset of whole-word matches.
    let prefilter_needle: Option<String> = if !q.is_regex && !q.case_insensitive_resolved() {
        Some(q.pattern.clone())
    } else {
        None
    };
    let prefilter_cancel = cancel.clone();
    let walk_overrides = if index.is_none() {
        build_overrides(root, q)?
    } else {
        None
    };
    let root_buf = root.to_path_buf();
    let resolved_workers = pool::resolve_workers(workers);
    let follow_symlinks = q.follow_symlinks;

    let emit_counters = Arc::new(std::sync::Mutex::new(EmitCounters::default()));
    let emitted_atomic = Arc::new(AtomicUsize::new(0));
    let binary_skipped = Arc::new(AtomicUsize::new(0));
    let work_matcher = Arc::clone(&matcher);
    let work_range_re = Arc::clone(&range_regex);
    let work_emitted = Arc::clone(&emitted_atomic);
    let work_binary = Arc::clone(&binary_skipped);
    let outcome = pool::run_ordered(
        workers,
        cancel,
        move |producer: pool::Producer| {
            if let Some(paths) = index_list {
                if let Some(needle) = &prefilter_needle
                    && let Some(candidates) = prefilter_candidates(
                        &paths,
                        needle,
                        &prefilter_cancel,
                        generation,
                        resolved_workers,
                    )
                {
                    for p in candidates {
                        if !producer.send(p) {
                            return;
                        }
                    }
                    return;
                }
                for p in paths {
                    if !producer.send(p) {
                        return;
                    }
                }
                return;
            }
            let mut builder = ignore::WalkBuilder::new(&root_buf);
            builder
                .follow_links(follow_symlinks)
                .threads(resolved_workers)
                .hidden(true)
                .git_ignore(true)
                .git_global(true)
                .git_exclude(true)
                .ignore(true)
                .require_git(false)
                .parents(false);
            if let Some(ov) = walk_overrides {
                builder.overrides(ov);
            }
            let walk = builder.build_parallel();
            let producer_base = producer.clone();
            walk.run(|| {
                let prod = producer_base.clone();
                Box::new(move |entry| {
                    let Ok(dent) = entry else {
                        return ignore::WalkState::Continue;
                    };
                    // Depth 0 is the caller's explicit argument: a
                    // symlinked file root is searched (like `rg`)
                    // even when follow_symlinks is false (W9 M2).
                    let is_file = dent.file_type().is_some_and(|ft| ft.is_file())
                        || ((follow_symlinks || dent.depth() == 0)
                            && dent.file_type().is_some_and(|ft| ft.is_symlink())
                            && is_plain_file(dent.path()));
                    if !is_file {
                        return ignore::WalkState::Continue;
                    }
                    if prod.send(dent.path().to_path_buf()) {
                        ignore::WalkState::Continue
                    } else {
                        ignore::WalkState::Quit
                    }
                })
            });
        },
        move |path: &PathBuf,
              token: &CancelToken,
              generation: u64|
              -> ScodeResult<Vec<FileMatch>> {
            Ok(search_one_file(
                path,
                &work_matcher,
                &work_range_re,
                cap,
                &work_emitted,
                &work_binary,
                token,
                generation,
            ))
        },
        {
            let counters = Arc::clone(&emit_counters);
            let mut state = EmitState {
                sink,
                max_results: q.max_results,
                counters,
                emitted_atomic: Arc::clone(&emitted_atomic),
                cancel: cancel.clone(),
                generation,
            };
            move |path: &PathBuf, items: Vec<FileMatch>| state.emit_file(path, items)
        },
    );
    if let Some(e) = outcome.error {
        return Err(e);
    }
    let cancelled = !cancel.is_current(generation);
    let counters = emit_counters.lock().unwrap_or_else(|e| e.into_inner());
    let truncated = counters.truncated || sink.truncated();
    Ok(SearchReport {
        files: outcome.dispatched,
        matches: counters.emitted,
        truncated,
        cancelled,
        partial: enumeration_partial,
        binary_skipped: binary_skipped.load(AtomicOrdering::Relaxed),
        elapsed: started.elapsed(),
    })
}

/// Monotonic byte-to-UTF-16 mapper for one file (W9 H1/H2).
/// Line starts are precomputed once; offsets then advance a
/// cursor instead of rescanning from the file start per match.
/// Offsets before the cursor fall back to the owning line start
/// plus a within-line scan. Lenient: clamped and adjusted down
/// to a char boundary.
pub(crate) struct Utf16Mapper<'a> {
    source: &'a str,
    line_starts: Vec<(usize, u32)>,
    total_utf16: u32,
    cursor_byte: usize,
    cursor_utf16: u32,
}

impl<'a> Utf16Mapper<'a> {
    pub(crate) fn new(source: &'a str) -> Self {
        let mut line_starts: Vec<(usize, u32)> = vec![(0, 0)];
        let mut utf16: u32 = 0;
        for (byte, ch) in source.char_indices() {
            if ch == '\n' {
                line_starts.push((byte + 1, utf16 + 1));
            }
            utf16 = utf16.saturating_add(ch.len_utf16() as u32);
        }
        Self {
            source,
            line_starts,
            total_utf16: utf16,
            cursor_byte: 0,
            cursor_utf16: 0,
        }
    }

    fn utf16_len(s: &str) -> u32 {
        s.encode_utf16().count() as u32
    }

    /// (byte start, UTF-16 start) of 0-based line.
    pub(crate) fn line_start(&self, line: usize) -> (usize, u32) {
        self.line_starts
            .get(line)
            .copied()
            .unwrap_or((self.source.len(), self.total_utf16))
    }

    pub(crate) fn utf16_at(&mut self, byte_offset: usize) -> u32 {
        let mut clamped = byte_offset.min(self.source.len());
        while clamped > 0 && !self.source.is_char_boundary(clamped) {
            clamped -= 1;
        }
        if clamped >= self.cursor_byte {
            self.cursor_utf16 = self
                .cursor_utf16
                .saturating_add(Self::utf16_len(&self.source[self.cursor_byte..clamped]));
            self.cursor_byte = clamped;
            self.cursor_utf16
        } else {
            let idx = self
                .line_starts
                .partition_point(|(b, _)| *b <= clamped)
                .saturating_sub(1);
            let (line_byte, line_utf16) = self.line_starts[idx];
            let result =
                line_utf16.saturating_add(Self::utf16_len(&self.source[line_byte..clamped]));
            self.cursor_byte = clamped;
            self.cursor_utf16 = result;
            result
        }
    }
}

/// Candidate prefilter for the index path (W9 M5): parallel exact
/// byte-containment scan over enumerated paths, returning only
/// files that can contain a case-sensitive literal match, in the
/// original order. Returns None (dispatch every path) for small
/// lists or if any chunk thread fails.
fn prefilter_candidates(
    paths: &[PathBuf],
    needle: &str,
    cancel: &CancelToken,
    generation: u64,
    workers: usize,
) -> Option<Vec<PathBuf>> {
    if needle.is_empty() || paths.len() < 1024 {
        return None;
    }
    let finder = memchr::memmem::Finder::new(needle.as_bytes());
    let nthreads = workers.clamp(1, 64).min(paths.len());
    let chunk_size = paths.len().div_ceil(nthreads);
    let chunks: Vec<&[PathBuf]> = paths.chunks(chunk_size).collect();
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            let finder = finder.clone();
            handles.push(scope.spawn(move || {
                chunk
                    .iter()
                    .filter(|p| {
                        cancel.is_current(generation)
                            && read_capped(p, crate::MAX_TEXT_FILE_BYTES)
                                .is_some_and(|bytes| finder.find(&bytes).is_some())
                    })
                    .cloned()
                    .collect::<Vec<PathBuf>>()
            }));
        }
        let mut out: Vec<PathBuf> = Vec::new();
        let mut ok = true;
        for handle in handles {
            match handle.join() {
                Ok(mut v) => out.append(&mut v),
                Err(_) => {
                    ok = false;
                }
            }
        }
        if ok { Some(out) } else { None }
    })
}

/// Searches one file, returning its matches in line order.
/// Unreadable, vanishing, oversized and binary files yield an
/// empty vec (skipped, not an error).
#[allow(clippy::too_many_arguments)]
fn search_one_file(
    path: &Path,
    matcher: &grep_regex::RegexMatcher,
    range_regex: &regex::Regex,
    cap: usize,
    emitted_global: &AtomicUsize,
    binary_skipped: &AtomicUsize,
    cancel: &CancelToken,
    generation: u64,
) -> Vec<FileMatch> {
    if !cancel.is_current(generation) {
        return Vec::new();
    }
    let Ok(meta) = std::fs::metadata(path) else {
        return Vec::new();
    };
    if !meta.is_file() || meta.len() > crate::MAX_TEXT_FILE_BYTES {
        return Vec::new();
    }
    let contents = match read_capped(path, crate::MAX_TEXT_FILE_BYTES) {
        Some(c) => c,
        None => return Vec::new(),
    };
    // Binary policy (W9 L8): a NUL byte anywhere skips the file
    // (the slice searcher's quit(0) detection discards the whole
    // file likewise), counted in the report.
    if contents.contains(&0) {
        binary_skipped.fetch_add(1, AtomicOrdering::Relaxed);
        return Vec::new();
    }
    let source = String::from_utf8_lossy(&contents);
    let mapper = Utf16Mapper::new(&source);
    let mut collector = Collector {
        path: path.to_path_buf(),
        range_regex,
        mapper,
        cap,
        emitted_global,
        cancel,
        generation,
        out: Vec::new(),
    };
    let mut searcher = grep_searcher::SearcherBuilder::new()
        .memory_map(grep_searcher::MmapChoice::never())
        .binary_detection(grep_searcher::BinaryDetection::quit(0))
        .line_number(true)
        .multi_line(false)
        .build();
    let _ = searcher.search_slice(matcher, &contents, &mut collector);
    collector.out
}

fn read_capped(path: &Path, cap: u64) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    let limit = cap.saturating_add(1);
    file.by_ref().take(limit).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > cap {
        None
    } else {
        Some(buf)
    }
}

struct Collector<'a> {
    path: PathBuf,
    range_regex: &'a regex::Regex,
    mapper: Utf16Mapper<'a>,
    cap: usize,
    emitted_global: &'a AtomicUsize,
    cancel: &'a CancelToken,
    generation: u64,
    out: Vec<FileMatch>,
}

impl grep_searcher::Sink for Collector<'_> {
    type Error = std::io::Error;

    fn matched(
        &mut self,
        _searcher: &grep_searcher::Searcher,
        mat: &grep_searcher::SinkMatch<'_>,
    ) -> Result<bool, Self::Error> {
        if !self.cancel.is_current(self.generation) {
            return Ok(false);
        }
        if self.out.len() > self.cap
            || self.emitted_global.load(AtomicOrdering::Relaxed) >= self.cap
        {
            return Ok(false);
        }
        let raw_line = mat.bytes();
        let span_bytes = match raw_line.last() {
            Some(b'\n') => &raw_line[..raw_line.len() - 1],
            _ => raw_line,
        };
        let span_text = String::from_utf8_lossy(span_bytes);
        let line_text: Box<str> = span_text
            .strip_suffix('\r')
            .unwrap_or(&span_text)
            .to_owned()
            .into_boxed_str();
        let (range_start, range_end) = match self.range_regex.find(&span_text) {
            Some(m) => (m.start(), m.end()),
            None => match self.range_regex.find(&line_text) {
                Some(m) => (m.start(), m.end()),
                None => (0, 0),
            },
        };
        let line_no = mat
            .line_number()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(1)
            .saturating_sub(1);
        let (line_start_byte, line_start_utf16) = self.mapper.line_start(line_no as usize);
        let abs_start = line_start_byte.saturating_add(range_start);
        let abs_end = line_start_byte.saturating_add(range_end);
        let range_start_utf16 = self.mapper.utf16_at(abs_start);
        let range_end_utf16 = self.mapper.utf16_at(abs_end);
        let range = TextRange {
            start: range_start_utf16,
            end: range_end_utf16,
        };
        self.out.push(FileMatch {
            path: self.path.clone(),
            line: line_no,
            column_utf16: range_start_utf16.saturating_sub(line_start_utf16),
            range,
            line_text,
        });
        Ok(self.out.len() <= self.cap)
    }
}
