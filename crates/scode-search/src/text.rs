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
//! Per file: files > 5 MiB or with a NUL byte in the first 8 KiB
//! are skipped, the file is read (never mmap: `MmapChoice::never()`)
//! and searched as a slice. Literal queries take the fixed-string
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
use std::time::Instant;

/// Whether a path is a plain file (no error, no panic).
fn is_plain_file(path: &Path) -> bool {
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
/// further sink calls happen after the returning call.
/// Implementations must not panic: a panicking sink unwinds
/// through the dispatcher (workers are still joined by the pool
/// unwind path only if the panic is caught by the caller).
pub trait MatchSink {
    /// Called once per file, in walk order, before its matches.
    /// `false` stops the search.
    fn on_file(&mut self, path: &Path) -> bool;
    /// Called per matching line, in file order within a file.
    /// `false` stops the search.
    fn on_match(&mut self, m: FileMatch) -> bool;
    /// Called after all of a file's matches (the worker's matches
    /// for the file, which may exceed what was emitted when the
    /// result cap fired mid-file).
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
/// finish; a partial enumeration is searched as-is (documented:
/// callers wanting completeness should check
/// [`FileIndex::stats`] `complete`).
pub(crate) fn index_paths(index: &dyn FileIndex) -> ScodeResult<Vec<PathBuf>> {
    let _ = index.wait_ready(std::time::Duration::from_secs(5));
    let mut paths: Vec<PathBuf> = index
        .search_paths("", scode_index::MAX_ENTRIES)?
        .into_iter()
        .map(|m| m.path)
        .filter(|p| p.is_file())
        .collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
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
    cancel: CancelToken,
    generation: u64,
}

impl EmitState<'_> {
    fn emit_file(&mut self, path: &Path, items: Vec<FileMatch>) -> bool {
        if !self.sink.on_file(path) {
            return false;
        }
        for m in &items {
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
                    self.sink.on_file_done(path, &items);
                    return false;
                }
                counters.emitted += 1;
            }
            if !self.sink.on_match(m.clone()) {
                self.sink.on_file_done(path, &items);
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
            elapsed: started.elapsed(),
        });
    }
    let matcher = Arc::new(q.build_matcher()?);
    let range_regex: Option<Arc<regex::Regex>> = if q.is_regex {
        Some(Arc::new(
            regex::RegexBuilder::new(&q.pattern)
                .case_insensitive(q.case_insensitive_resolved())
                .build()
                .map_err(|e| parse_err(format!("invalid search pattern {:?}: {e}", q.pattern)))?,
        ))
    } else {
        None
    };
    let pattern_chars: Arc<Vec<char>> = Arc::new(q.pattern.chars().collect());
    let pattern = q.pattern.clone();
    let insensitive = q.case_insensitive_resolved();
    let whole_word = q.whole_word;
    let is_regex = q.is_regex;

    // Pre-enumerate index paths (no walk) or prepare the walker.
    let index_list: Option<Vec<PathBuf>> = match index {
        Some(idx) => {
            let ov = build_overrides(root, q)?;
            let has_includes = !q.include.is_empty();
            let paths = index_paths(idx)?
                .into_iter()
                .filter(|p| override_allows(&ov, has_includes, p))
                .collect();
            Some(paths)
        }
        None => None,
    };
    let walk_overrides = if index.is_none() {
        build_overrides(root, q)?
    } else {
        None
    };
    let root_buf = root.to_path_buf();
    let resolved_workers = pool::resolve_workers(workers);
    let follow_symlinks = q.follow_symlinks;

    let emit_counters = Arc::new(std::sync::Mutex::new(EmitCounters::default()));
    let work_matcher = Arc::clone(&matcher);
    let work_range_re = range_regex.clone();
    let work_pattern_chars = Arc::clone(&pattern_chars);
    let work_pattern = pattern.clone();
    let outcome = pool::run_ordered(
        workers,
        cancel,
        move |producer: pool::Producer| {
            if let Some(paths) = index_list {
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
                    let is_file = dent.file_type().is_some_and(|ft| ft.is_file())
                        || (dent.file_type().is_some_and(|ft| ft.is_symlink())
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
                work_range_re.as_deref(),
                &work_pattern,
                &work_pattern_chars,
                insensitive,
                whole_word,
                is_regex,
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
        elapsed: started.elapsed(),
    })
}

/// Searches one file, returning its matches in line order.
/// Unreadable, vanishing, oversized and binary files yield an
/// empty vec (skipped, not an error).
#[allow(clippy::too_many_arguments)]
fn search_one_file(
    path: &Path,
    matcher: &grep_regex::RegexMatcher,
    range_regex: Option<&regex::Regex>,
    pattern: &str,
    pattern_chars: &[char],
    insensitive: bool,
    whole_word: bool,
    is_regex: bool,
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
    let head = &contents[..contents.len().min(8192)];
    if head.contains(&0) {
        return Vec::new();
    }
    let source = String::from_utf8_lossy(&contents);
    let mut collector = Collector {
        path: path.to_path_buf(),
        pattern_chars,
        pattern,
        insensitive,
        whole_word,
        is_regex,
        range_regex,
        source: &source,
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
    pattern_chars: &'a [char],
    pattern: &'a str,
    insensitive: bool,
    whole_word: bool,
    is_regex: bool,
    range_regex: Option<&'a regex::Regex>,
    source: &'a str,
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
        let raw_line = mat.bytes();
        let line_bytes = trim_line_end(raw_line);
        let line_text: Box<str> = String::from_utf8_lossy(line_bytes)
            .into_owned()
            .into_boxed_str();
        let (range_start, range_end) = if self.is_regex {
            match self.range_regex.and_then(|re| re.find(&line_text)) {
                Some(m) => (m.start(), m.end()),
                None => (0, 0),
            }
        } else {
            find_literal_range(
                &line_text,
                self.pattern,
                self.pattern_chars,
                self.insensitive,
                self.whole_word,
            )
            .unwrap_or((0, 0))
        };
        let line_no = mat
            .line_number()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(1)
            .saturating_sub(1);
        let line_start_byte = mat.absolute_byte_offset() as usize;
        let abs_start = line_start_byte.saturating_add(range_start);
        let abs_end = line_start_byte.saturating_add(range_end);
        let column_utf16 = byte_to_utf16_lenient(&line_text, range_start);
        let range = TextRange {
            start: byte_to_utf16_lenient(self.source, abs_start),
            end: byte_to_utf16_lenient(self.source, abs_end),
        };
        self.out.push(FileMatch {
            path: self.path.clone(),
            line: line_no,
            column_utf16,
            range,
            line_text,
        });
        // Keep scanning the file regardless of match count; the
        // dispatcher enforces the cap. The token check above is
        // the per-match cancellation point.
        Ok(true)
    }
}

fn trim_line_end(mut bytes: &[u8]) -> &[u8] {
    if bytes.last() == Some(&b'\n') {
        bytes = &bytes[..bytes.len() - 1];
    }
    if bytes.last() == Some(&b'\r') {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

/// Byte offset -> UTF-16 offset leniently (clamped, boundary
/// adjusted) via `scode-doc`'s mapper. Never panics.
pub(crate) fn byte_to_utf16_lenient(text: &str, byte_offset: usize) -> u32 {
    let mut clamped = byte_offset.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    scode_doc::byte_to_utf16_in_str(text, clamped)
        .map(|v| u32::try_from(v).unwrap_or(u32::MAX))
        .unwrap_or(u32::MAX)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Finds the byte range of the first literal occurrence of
/// `pattern` in `line` honouring case and whole-word rules.
/// ASCII-sensitive uses `memchr::memmem`; the general path scans
/// char boundaries.
fn find_literal_range(
    line: &str,
    pattern: &str,
    pattern_chars: &[char],
    insensitive: bool,
    whole_word: bool,
) -> Option<(usize, usize)> {
    if pattern.is_empty() {
        return None;
    }
    if !insensitive && pattern.is_ascii() && line.is_ascii() {
        let finder = memchr::memmem::Finder::new(pattern.as_bytes());
        let mut from = 0usize;
        while let Some(rel) = finder.find(&line.as_bytes()[from..]) {
            let start = from + rel;
            let end = start + pattern.len();
            if !whole_word || word_boundaries_ok(line, start, end) {
                return Some((start, end));
            }
            from = start + 1;
            if from > line.len() {
                break;
            }
        }
        return None;
    }
    for (start, _) in line.char_indices() {
        let mut line_chars = line[start..].chars();
        let mut matched = true;
        let mut byte_len = 0usize;
        for pc in pattern_chars {
            match line_chars.next() {
                Some(lc) => {
                    let eq = if insensitive {
                        lc.to_lowercase().eq(pc.to_lowercase())
                    } else {
                        lc == *pc
                    };
                    if !eq {
                        matched = false;
                        break;
                    }
                    byte_len += lc.len_utf8();
                }
                None => {
                    matched = false;
                    break;
                }
            }
        }
        if matched {
            let end = start + byte_len;
            if !whole_word || word_boundaries_ok(line, start, end) {
                return Some((start, end));
            }
        }
    }
    None
}

fn word_boundaries_ok(line: &str, start: usize, end: usize) -> bool {
    let before_ok = line[..start]
        .chars()
        .last()
        .is_none_or(|c| !is_word_char(c));
    let after_ok = line[end..].chars().next().is_none_or(|c| !is_word_char(c));
    before_ok && after_ok
}
