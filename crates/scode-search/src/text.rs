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
//! `follow_symlinks` is set. An explicitly-passed symlink file
//! as the root is still searched on both paths, as `rg` does
//! (W13 L1).
//!
//! Index enumeration limitation (W11 N4): with
//! `follow_symlinks` set, the walker follows directory symlinks,
//! but an `scode-index` enumeration never contains files under a
//! directory symlink (the index walks with `follow_links(false)`),
//! so index-path searches silently miss those descendants (file
//! symlinks present in the index are followed per policy). The
//! enumeration fix belongs to `scode-index`; the divergence is
//! pinned by `n4_index_follow_symlinks_misses_dirlink_descendants_documented`.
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
use std::borrow::Cow;
use std::cell::RefCell;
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
    /// Insensitive iff the pattern contains a literal and no
    /// uppercase literal (grep-regex smart case; see
    /// [`TextQuery::case_insensitive_resolved`]).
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
    /// Follow symlinked directories during the walk. With an
    /// index supplied, directory-symlink descendants are still
    /// unreachable (W11 N4; see the module docs). An explicitly
    /// passed symlink file as the root is searched even when
    /// this is false, on both the walker and index paths (W13 L1).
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

/// A validated text query with its matcher and range regex compiled once.
#[derive(Debug, Clone)]
pub struct CompiledTextQuery {
    matcher: Arc<grep_regex::RegexMatcher>,
    range_regex: Arc<regex::Regex>,
    case_insensitive: bool,
}

impl CompiledTextQuery {
    /// Whether the compiled query resolves to case-insensitive matching.
    #[must_use]
    pub fn case_insensitive(&self) -> bool {
        self.case_insensitive
    }
    /// The compiled grep matcher for this query.
    #[must_use]
    pub fn matcher(&self) -> &grep_regex::RegexMatcher {
        &self.matcher
    }
    /// The compiled range regex mirroring the matcher.
    #[must_use]
    pub fn range_regex(&self) -> &regex::Regex {
        &self.range_regex
    }
}

fn parse_err(message: String) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message)
}

impl TextQuery {
    /// Whether matching is effectively case-insensitive, resolving
    /// [`Case::Smart`] against the pattern with the same semantics
    /// as grep-regex smart case (W11 N1): for regex patterns, an
    /// AST analysis over literal nodes only (`any_literal &&
    /// !any_uppercase`; uppercase in escapes/classes/properties
    /// such as `\p{Lu}` does not count, an escaped literal such as
    /// `\x41` does); for literal patterns every character is a
    /// literal node once escaped, so the character scan applies.
    #[must_use]
    pub fn case_insensitive_resolved(&self) -> bool {
        match self.case {
            Case::Sensitive => false,
            Case::Insensitive => true,
            Case::Smart => {
                if self.is_regex {
                    smart_case_insensitive_regex(&self.pattern)
                } else {
                    !self.pattern.is_empty() && !self.pattern.chars().any(char::is_uppercase)
                }
            }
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
    pub fn validate(&self) -> ScodeResult<CompiledTextQuery> {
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
        let matcher = self.build_matcher()?;
        let resolved = self.case_insensitive_resolved();
        let range_regex = range_regex_for_resolved(self, resolved)?;
        build_overrides(Path::new("."), self)?;
        Ok(CompiledTextQuery {
            matcher: Arc::new(matcher),
            range_regex,
            case_insensitive: resolved,
        })
    }
}

/// Whether a regex pattern resolves case-insensitively under
/// grep-regex smart case: `any_literal && !any_uppercase` over
/// literal AST nodes (grep-regex `AstAnalysis`, crate-private).
/// This scanner mirrors that analysis without a new dependency:
/// it walks the pattern structure (groups, alternation,
/// quantifiers, bracketed classes, escapes) and notes only
/// characters that become literal AST nodes - plain characters,
/// escapes decoding to a character (`\x41`, `\.`, `\n`, ...),
/// and class items/range endpoints. Class escapes (`\d`, `\p{..}`),
/// assertions (`\b`, `^`), the dot, group headers/names/flags, and
/// quantifier bodies contribute nothing. Malformed patterns
/// (rejected later by matcher construction) scan best-effort and
/// resolve sensitive once both facts are known.
fn smart_case_insensitive_regex(pattern: &str) -> bool {
    let mut scan = SmartScan {
        chars: pattern.chars().collect(),
        pos: 0,
        any_literal: false,
        any_uppercase: false,
        ignore_ws: false,
        depth: 0,
    };
    scan.parse_alt();
    scan.any_literal && !scan.any_uppercase
}

struct SmartScan {
    chars: Vec<char>,
    pos: usize,
    any_literal: bool,
    any_uppercase: bool,
    ignore_ws: bool,
    depth: usize,
}

const SMART_SCAN_MAX_DEPTH: usize = 250;

fn is_ascii_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

impl SmartScan {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek2(&self) -> Option<char> {
        self.chars.get(self.pos + 1).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn note(&mut self, c: char) {
        self.any_literal = true;
        if c.is_uppercase() {
            self.any_uppercase = true;
        }
    }

    fn skip_until(&mut self, delim: char) {
        while let Some(c) = self.bump() {
            if c == delim {
                break;
            }
        }
    }

    fn parse_alt(&mut self) {
        loop {
            self.parse_concat();
            if self.peek() == Some('|') {
                self.bump();
                continue;
            }
            break;
        }
    }

    fn parse_concat(&mut self) {
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            if self.ignore_ws {
                if is_ascii_ws(c) {
                    self.bump();
                    continue;
                }
                if c == '#' {
                    while let Some(ch) = self.bump() {
                        if ch == '\n' {
                            break;
                        }
                    }
                    continue;
                }
            }
            self.parse_atom();
            self.parse_quantifier();
        }
    }

    fn parse_quantifier(&mut self) {
        loop {
            match self.peek() {
                Some('*' | '+' | '?') => {
                    self.bump();
                    if matches!(self.peek(), Some('?') | Some('+')) {
                        self.bump();
                    }
                }
                Some('{') => {
                    if !self.try_parse_repetition() {
                        break;
                    }
                }
                _ => break,
            }
        }
    }

    fn try_parse_repetition(&mut self) -> bool {
        let mut i = self.pos + 1;
        let digits_start = i;
        while i < self.chars.len() && self.chars[i].is_ascii_digit() {
            i += 1;
        }
        if i == digits_start {
            return false;
        }
        if i < self.chars.len() && self.chars[i] == ',' {
            i += 1;
            while i < self.chars.len() && self.chars[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i < self.chars.len() && self.chars[i] == '}' {
            self.pos = i + 1;
            true
        } else {
            false
        }
    }

    fn parse_atom(&mut self) {
        let Some(c) = self.bump() else { return };
        match c {
            '(' => self.parse_group(),
            '[' => self.parse_class(),
            '\\' => {
                if let Some(lit) = self.parse_escape(false) {
                    self.note(lit);
                }
            }
            '.' | '^' | '$' => {}
            _ => self.note(c),
        }
    }

    fn parse_group(&mut self) {
        if self.depth >= SMART_SCAN_MAX_DEPTH {
            // Force sensitive and stop recursing (pattern is
            // rejected by the nest limit at matcher build anyway).
            self.any_literal = true;
            self.any_uppercase = true;
            return;
        }
        let saved_ws = self.ignore_ws;
        if self.peek() == Some('?') {
            self.bump();
            match self.peek() {
                Some(':') => {
                    self.bump();
                }
                Some('P') if self.peek2() == Some('<') => {
                    self.bump();
                    self.skip_until('>');
                }
                Some('<') => {
                    self.bump();
                    if matches!(self.peek(), Some('=') | Some('!')) {
                        self.bump();
                    } else {
                        self.skip_until('>');
                    }
                }
                Some('\'') => {
                    self.bump();
                    self.skip_until('\'');
                }
                Some('>') => {
                    self.bump();
                }
                _ => {
                    let mut neg = false;
                    let mut enable_x = false;
                    let mut disable_x = false;
                    while let Some(ch) = self.peek() {
                        if ch == '-' {
                            neg = true;
                            self.bump();
                        } else if ch.is_ascii_alphabetic() {
                            if ch == 'x' {
                                if neg {
                                    disable_x = true;
                                } else {
                                    enable_x = true;
                                }
                            }
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    match self.peek() {
                        Some(':') => {
                            self.bump();
                            if enable_x {
                                self.ignore_ws = true;
                            }
                            if disable_x {
                                self.ignore_ws = false;
                            }
                        }
                        Some(')') => {
                            self.bump();
                            if enable_x {
                                self.ignore_ws = true;
                            }
                            if disable_x {
                                self.ignore_ws = false;
                            }
                            // Flag directive: applies to the rest
                            // of the enclosing group (restored by
                            // that group's parse_group).
                            return;
                        }
                        _ => {}
                    }
                }
            }
        }
        self.depth += 1;
        self.parse_alt();
        self.depth -= 1;
        if self.peek() == Some(')') {
            self.bump();
        }
        self.ignore_ws = saved_ws;
    }

    fn parse_escape(&mut self, in_class: bool) -> Option<char> {
        let c = self.bump()?;
        match c {
            'p' | 'P' => {
                self.skip_property();
                None
            }
            'd' | 'D' | 's' | 'S' | 'w' | 'W' => None,
            'b' if in_class => Some('\u{8}'),
            'b' | 'B' if !in_class => {
                if self.peek() == Some('{') {
                    self.skip_until('}');
                }
                None
            }
            'A' | 'z' | 'G' | 'K' => None,
            'x' => self.parse_hex_escape(2),
            'u' => self.parse_hex_escape(4),
            'U' => self.parse_hex_escape(8),
            'n' => Some('\n'),
            'r' => Some('\r'),
            't' => Some('\t'),
            'f' => Some('\x0c'),
            'v' => Some('\x0b'),
            'a' => Some('\x07'),
            'e' => Some('\x1b'),
            '0' => Some('\0'),
            c if c.is_ascii_alphanumeric() => None,
            c => Some(c),
        }
    }

    fn skip_property(&mut self) {
        if self.peek() == Some('{') {
            self.skip_until('}');
        } else {
            self.bump();
        }
    }

    fn parse_hex_escape(&mut self, default_digits: usize) -> Option<char> {
        let value: u32 = if self.peek() == Some('{') {
            self.bump();
            let mut text = String::new();
            while let Some(c) = self.peek() {
                if c == '}' {
                    self.bump();
                    break;
                }
                text.push(c);
                self.bump();
            }
            u32::from_str_radix(&text, 16).ok()?
        } else {
            let mut text = String::new();
            for _ in 0..default_digits {
                text.push(self.bump()?);
            }
            u32::from_str_radix(&text, 16).ok()?
        };
        char::from_u32(value)
    }

    fn parse_class(&mut self) {
        // The opening '[' has been consumed by the caller.
        if self.depth >= SMART_SCAN_MAX_DEPTH {
            self.any_literal = true;
            self.any_uppercase = true;
            return;
        }
        self.depth += 1;
        if self.peek() == Some('^') {
            self.bump();
        }
        let mut first = true;
        while let Some(c) = self.peek() {
            if c == ']' && !first {
                self.bump();
                break;
            }
            if self.ignore_ws && is_ascii_ws(c) && !matches!(self.peek2(), Some(']')) {
                self.bump();
                continue;
            }
            if c == '&' && self.peek2() == Some('&') {
                self.bump();
                self.bump();
                first = false;
                continue;
            }
            let item = self.parse_class_item();
            first = false;
            let Some(start) = item else { continue };
            if self.ignore_ws {
                while self.peek().is_some_and(is_ascii_ws) {
                    self.bump();
                }
            }
            let is_range =
                self.peek() == Some('-') && self.peek2().is_some() && self.peek2() != Some(']');
            if is_range {
                self.bump();
                self.note(start);
                if self.ignore_ws {
                    while self.peek().is_some_and(is_ascii_ws) {
                        self.bump();
                    }
                }
                if let Some(end) = self.parse_class_item() {
                    self.note(end);
                }
            } else {
                self.note(start);
            }
        }
        self.depth -= 1;
    }

    fn parse_class_item(&mut self) -> Option<char> {
        let c = self.bump()?;
        match c {
            '[' => {
                if self.try_parse_posix_class() {
                    return None;
                }
                self.parse_class();
                None
            }
            '\\' => self.parse_escape(true),
            _ => Some(c),
        }
    }

    fn try_parse_posix_class(&mut self) -> bool {
        // At entry the inner '[' is consumed; a POSIX class is
        // `[:alpha:]` / `[:^alpha:]` - an ASCII class, not literals.
        let saved = self.pos;
        if self.peek() != Some(':') {
            return false;
        }
        self.bump();
        if self.peek() == Some('^') {
            self.bump();
        }
        let mut letters = 0usize;
        while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            letters += 1;
            self.bump();
        }
        if letters == 0 || self.peek() != Some(':') {
            self.pos = saved;
            return false;
        }
        self.bump();
        if self.peek() == Some(']') {
            self.bump();
            true
        } else {
            self.pos = saved;
            false
        }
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
    fn on_match(&mut self, m: &FileMatch) -> bool;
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

    fn on_match(&mut self, m: &FileMatch) -> bool {
        self.matches.push(m.clone());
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

/// Whether `path` canonicalizes to the (already canonicalized)
/// search root. Only called behind a file-name gate on the
/// symlink and hidden branches, so the extra syscall never
/// lands on the common plain-file path.
fn is_canonical_root(root_canonical: Option<&Path>, path: &Path) -> bool {
    root_canonical.is_some_and(|root| std::fs::canonicalize(path).is_ok_and(|p| p == root))
}

/// Canonicalized parent directory of `path` (its spelled parent
/// resolved, not the parent of its canonical target).
fn canonical_parent(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    if parent.as_os_str().is_empty() {
        std::fs::canonicalize(".").ok()
    } else {
        std::fs::canonicalize(parent).ok()
    }
}

/// Whether `path` is the explicit root itself under a different
/// spelling (W13 L1), not merely a same-name symlink elsewhere
/// that happens to target the same file (W15 L3): canonical
/// equality plus equality of the canonical spelled parents
/// identifies the same directory entry (a legitimate variant
/// spells the same parent via `..`, `.` or a directory alias,
/// all of which canonicalize alike). Only called behind the
/// callers' file-name gate.
fn is_explicit_canonical_root(root: &Path, root_canonical: Option<&Path>, path: &Path) -> bool {
    if !is_canonical_root(root_canonical, path) {
        return false;
    }
    match (canonical_parent(root), canonical_parent(path)) {
        (Some(root_parent), Some(path_parent)) => root_parent == path_parent,
        _ => false,
    }
}

/// The shallowest ancestor of `path` (including `path` itself)
/// that canonicalizes to `root_canonical`, or `None` when the
/// path is not under the root under any spelling. Shallowest
/// (not deepest) so a descendant directory symlink that points
/// back at the root is not mistaken for the root and its
/// policy component is not stripped away. `cache` memoizes the
/// canonical-equality verdict per distinct ancestor spelling
/// (sorted listings repeat prefixes heavily), so canonicalize
/// runs once per distinct ancestor, not once per file.
fn root_listing_ancestor(
    path: &Path,
    root_canonical: &Path,
    cache: &mut std::collections::HashMap<PathBuf, bool>,
) -> Option<PathBuf> {
    let mut chain: Vec<&Path> = path.ancestors().collect();
    chain.reverse();
    for ancestor in chain {
        let is_root = match cache.get(ancestor) {
            Some(b) => *b,
            None => {
                let b = std::fs::canonicalize(ancestor).is_ok_and(|c| c == root_canonical);
                cache.insert(ancestor.to_path_buf(), b);
                b
            }
        };
        if is_root {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

/// Index-enumeration policy shared with the walker (W9 M2/M6):
/// plain files only, hidden components skipped, symlink
/// components skipped unless `follow_symlinks`. One
/// `symlink_metadata` per path plus a cached check per distinct
/// ancestor directory (paths are sorted, so directories repeat
/// heavily) — no syscall-per-component-per-file blowup.
///
/// Explicit-root exception (W13 L1): the walker searches a
/// symlinked file passed as the root even when
/// `follow_symlinks` is false (depth 0, like `rg`); the index
/// path applies the same exception so an index listing the root
/// agrees with the walker. `root_canonical` is computed once per
/// enumeration in `index_paths` and rescues a root spelled
/// differently from the listed path (e.g. relative or `sub/../`
/// forms). The exception additionally requires the same
/// canonical parent (W15 L3), so a same-name symlink in another
/// directory targeting the same file is not admitted.
///
/// Per-path spelling fallback (W15 L2): when `path` does not
/// textually strip under `root`, its ancestors are searched
/// (cached) for the prefix canonicalizing to the root and the
/// hidden/directory-symlink policy is applied relative to
/// that prefix. A single enumeration-wide spelling cannot
/// cover mixed-spelling listings, and a bounded scan misses
/// when outside entries come first. Paths with no such
/// ancestor are not under the root under any spelling and
/// keep the pre-existing permissive fallback below. The
/// common textual case pays no extra syscall.
fn index_path_allowed(
    root: &Path,
    root_canonical: Option<&Path>,
    path: &Path,
    follow_symlinks: bool,
    dir_link_cache: &mut std::collections::HashMap<PathBuf, bool>,
    root_ancestor_cache: &mut std::collections::HashMap<PathBuf, bool>,
) -> bool {
    if path == root {
        return path.is_file();
    }
    let resolved_root = if path.strip_prefix(root).is_err() {
        root_canonical.and_then(|rc| root_listing_ancestor(path, rc, root_ancestor_cache))
    } else {
        None
    };
    let effective_root: &Path = resolved_root.as_deref().unwrap_or(root);
    if has_hidden_component(effective_root, path) {
        // A hidden explicit root spelled differently from the
        // listed path (so the textual check above missed) still
        // gets the exception; the file-name gate keeps the
        // canonicalize off unrelated hidden paths.
        let same_name = path
            .file_name()
            .is_some_and(|name| Some(name) == root.file_name());
        return same_name
            && is_explicit_canonical_root(root, root_canonical, path)
            && path.is_file();
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let file_type = meta.file_type();
    if file_type.is_symlink() {
        if follow_symlinks {
            return path.is_file();
        }
        // Only a same-named symlink can be the explicit root
        // under a different spelling, so the canonicalize stays
        // off unrelated symlinks (the follow=false fast path).
        let same_name = path
            .file_name()
            .is_some_and(|name| Some(name) == root.file_name());
        return same_name
            && path.is_file()
            && is_explicit_canonical_root(root, root_canonical, path);
    }
    if !file_type.is_file() {
        return false;
    }
    if follow_symlinks {
        return true;
    }
    let Ok(rel) = path.strip_prefix(effective_root) else {
        return true;
    };
    let components: Vec<_> = rel.components().collect();
    let mut cur = effective_root.to_path_buf();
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

/// The spelling of the root as used by the index's listed paths.
///
/// Listed paths normally share the root's spelling and
/// `strip_prefix` just works. When they do not (a relative or
/// `spacer/../`-spelled root against absolute listings), every
/// prefix-based policy check in `index_path_allowed` would miss
/// and fall back to permitting the path, so hidden and
/// directory-symlink descendants leak in. This finds, once per
/// enumeration, the listed prefix that canonicalizes to the
/// root and uses it as the effective root for filtering. The
/// textual fast path keeps the common case free of extra
/// syscalls: if any listed path already strips under `root`,
/// the root spelling is used unchanged (mixed-spelling entries
/// that do not strip are still handled per-path in
/// `index_path_allowed`, W15 L2). Otherwise the scan is
/// unbounded — a `take(64)` bound missed the root whenever
/// outside entries came first (W15 L2) — with canonicalize
/// verdicts cached per distinct ancestor spelling, so the
/// syscalls stay proportional to distinct prefixes, not
/// files. A candidate equal to the listed path itself for a
/// file root must pass the same-parent explicit-root check
/// (W15 L3), so a same-target symlink in another directory
/// cannot become the effective root.
fn listing_root_spelling(raw: &[PathBuf], root: &Path, root_canonical: Option<&Path>) -> PathBuf {
    if raw.iter().any(|p| p.strip_prefix(root).is_ok()) {
        return root.to_path_buf();
    }
    let Some(root_canonical) = root_canonical else {
        return root.to_path_buf();
    };
    let root_is_file = root.is_file();
    let mut cache: std::collections::HashMap<PathBuf, bool> = std::collections::HashMap::new();
    for path in raw {
        if let Some(ancestor) = root_listing_ancestor(path, root_canonical, &mut cache)
            && (ancestor.as_path() != path.as_path()
                || !root_is_file
                || is_explicit_canonical_root(root, Some(root_canonical), path))
        {
            return ancestor;
        }
    }
    root.to_path_buf()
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
    // Canonical root for the W13 L1 explicit-root exception,
    // computed once per enumeration (see `index_path_allowed`).
    let root_canonical = std::fs::canonicalize(root).ok();
    let root_canonical_ref = root_canonical.as_deref();
    // Spelling of the root in the listing (see
    // `listing_root_spelling`); filtering uses it in place of
    // `root` so prefix policies apply under any root spelling.
    let effective_root = listing_root_spelling(&raw, root, root_canonical_ref);
    let effective_root_ref = effective_root.as_path();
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
                    let mut root_ancestor_cache: std::collections::HashMap<PathBuf, bool> =
                        std::collections::HashMap::new();
                    chunk
                        .iter()
                        .filter(|p| {
                            index_path_allowed(
                                effective_root_ref,
                                root_canonical_ref,
                                p,
                                follow_symlinks,
                                &mut cache,
                                &mut root_ancestor_cache,
                            )
                        })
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
        let mut root_ancestor_cache: std::collections::HashMap<PathBuf, bool> =
            std::collections::HashMap::new();
        raw.into_iter()
            .filter(|p| {
                index_path_allowed(
                    effective_root_ref,
                    root_canonical_ref,
                    p,
                    follow_symlinks,
                    &mut dir_link_cache,
                    &mut root_ancestor_cache,
                )
            })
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
            if !self.sink.on_match(m) {
                // No further sink calls after false (W9 L2).
                return false;
            }
        }
        if !self.cancel.is_current(self.generation) {
            return false;
        }
        self.sink.on_file_done(path, &items);
        true
    }
}

/// Span regex mirroring the grep matcher (W9 H1): literal
/// patterns are escaped, regex patterns used as-is, both with
/// the resolved case mode and — for whole-word queries —
/// unicode word-half boundaries (grep-regex `into_word`).
fn range_regex_for_resolved(q: &TextQuery, resolved: bool) -> ScodeResult<Arc<regex::Regex>> {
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
    Ok(Arc::new(
        regex::RegexBuilder::new(&range_pattern)
            .case_insensitive(resolved)
            .build()
            .map_err(|e| parse_err(format!("invalid search pattern {:?}: {e}", q.pattern)))?,
    ))
}
/// Searches `root` (a file or directory tree) for `q`, delivering
/// matches to `sink` in walk order. See the module docs for file
/// selection, skipping and coordinate semantics - including the
/// index-path directory-symlink limitation when
/// `follow_symlinks` is set (W11 N4). `workers == 0`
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
    let compiled = q.validate()?;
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
    let matcher = Arc::clone(&compiled.matcher);
    let range_regex: Arc<regex::Regex> = Arc::clone(&compiled.range_regex);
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
                if let Some(needle) = &prefilter_needle {
                    let stop_producer = producer.clone();
                    let taken = prefilter_dispatch(
                        &paths,
                        needle,
                        &prefilter_cancel,
                        generation,
                        resolved_workers,
                        &|| stop_producer.is_stopped(),
                        &mut |p| producer.send(p),
                    );
                    if taken {
                        return;
                    }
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

pub(crate) struct Utf16Mapper<'a> {
    source: &'a str,
    starts: Option<Vec<usize>>,
    cursor_byte: usize,
    cursor_utf16: u32,
}

impl<'a> Utf16Mapper<'a> {
    pub(crate) fn new(source: &'a str) -> Self {
        Self {
            source,
            starts: None,
            cursor_byte: 0,
            cursor_utf16: 0,
        }
    }

    fn utf16_len(s: &str) -> u32 {
        if s.is_ascii() {
            return s.len() as u32;
        }
        let mut units: u32 = 0;
        for &b in s.as_bytes() {
            if b & 0xC0 != 0x80 {
                units = units.saturating_add(1);
                if b >= 0xF0 {
                    units = units.saturating_add(1);
                }
            }
        }
        units
    }

    pub(crate) fn line_start(&mut self, line: usize) -> (usize, u32) {
        let byte = {
            let starts = self.starts.get_or_insert_with(|| {
                let mut starts = vec![0usize];
                for pos in memchr::memchr_iter(b'\n', self.source.as_bytes()) {
                    starts.push(pos + 1);
                }
                starts
            });
            starts.get(line).copied().unwrap_or(self.source.len())
        };
        let utf16 = self.utf16_at(byte);
        (byte, utf16)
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
        } else {
            self.cursor_utf16 = self
                .cursor_utf16
                .saturating_sub(Self::utf16_len(&self.source[clamped..self.cursor_byte]));
        }
        self.cursor_byte = clamped;
        self.cursor_utf16
    }
}

/// Candidate prefilter for the index path (W9 M5, W11 N5):
/// parallel exact byte-containment scan over enumerated paths,
/// dispatching only files that can contain a case-sensitive
/// literal match, in the original order. Candidates are sent
/// chunk-by-chunk as each scan chunk finishes (instead of after
/// the whole scan), so workers start on early chunks while later
/// chunks are still scanning; every chunk thread rechecks the
/// cancel generation and the pool stop flag (`stop`) per file,
/// so a sink panic/refusal, worker error, or cancel aborts the
/// remaining scan instead of running to completion while the
/// dispatcher waits to join (W11 N5). Returns false (dispatch
/// every path) only for small lists or an empty needle; a failed
/// chunk thread falls back to dispatching its whole chunk.
fn prefilter_dispatch<F>(
    paths: &[PathBuf],
    needle: &str,
    cancel: &CancelToken,
    generation: u64,
    workers: usize,
    stop: &(dyn Fn() -> bool + Sync),
    send: &mut F,
) -> bool
where
    F: FnMut(PathBuf) -> bool,
{
    if needle.is_empty() || paths.len() < 1024 {
        return false;
    }
    let finder = memchr::memmem::Finder::new(needle.as_bytes());
    let nthreads = workers.clamp(1, 64).min(paths.len());
    const SUBCHUNK: usize = 128;
    for batch in paths.chunks(SUBCHUNK * nthreads) {
        let chunks: Vec<&[PathBuf]> = batch.chunks(SUBCHUNK).collect();
        let stopped = std::thread::scope(|scope| {
            let mut handles: Vec<(&[PathBuf], std::thread::ScopedJoinHandle<'_, Vec<PathBuf>>)> =
                Vec::with_capacity(chunks.len());
            for chunk in &chunks {
                let finder = finder.clone();
                handles.push((
                    chunk,
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .filter(|p| {
                                cancel.is_current(generation)
                                    && !stop()
                                    && read_capped(p, crate::MAX_TEXT_FILE_BYTES, None)
                                        .is_some_and(|bytes| finder.find(&bytes).is_some())
                            })
                            .cloned()
                            .collect::<Vec<PathBuf>>()
                    }),
                ));
            }
            let mut stopped = false;
            for (chunk, handle) in handles {
                if stopped {
                    let _ = handle.join();
                    continue;
                }
                match handle.join() {
                    Ok(candidates) => {
                        for p in candidates {
                            if !send(p) {
                                stopped = true;
                                break;
                            }
                        }
                    }
                    Err(_) => {
                        for p in chunk.iter().cloned() {
                            if !send(p) {
                                stopped = true;
                                break;
                            }
                        }
                    }
                }
            }
            stopped
        });
        if stopped || !cancel.is_current(generation) || stop() {
            return true;
        }
    }
    true
}
/// Searches one in-memory text slice for `q`, delivering matches
/// to `sink` attributed to `path` (W14 task 4). This is the
/// slice counterpart of [`search_text`] for content that does
/// not live on disk (open dirty buffers): the same matcher,
/// span regex, binary/oversized policy and `grep-searcher`
/// slice search produce identical `FileMatch` values as the
/// on-disk path would for the same bytes. `path` is a label
/// only (never read). Include/exclude globs are the caller's
/// file-selection concern and are not applied here; the pattern
/// is validated exactly as in `search_text` (`E_PARSE`).
pub fn search_slice(
    path: &Path,
    text: &[u8],
    q: &TextQuery,
    sink: &mut dyn MatchSink,
    cancel: &CancelToken,
) -> ScodeResult<SearchReport> {
    let compiled = q.validate()?;
    search_slice_compiled(path, text, &compiled, q.max_results, sink, cancel)
}

/// Searches one in-memory slice with an already-validated compiled query; `max_results` is supplied per call.
#[allow(clippy::too_many_arguments)]
pub fn search_slice_compiled(
    path: &Path,
    text: &[u8],
    compiled: &CompiledTextQuery,
    max_results: usize,
    sink: &mut dyn MatchSink,
    cancel: &CancelToken,
) -> ScodeResult<SearchReport> {
    let started = Instant::now();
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
    if max_results == 0 {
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
    let emitted = AtomicUsize::new(0);
    let binary_skipped = AtomicUsize::new(0);
    // Collect before emitting, exactly as the disk worker +
    // emitter pair does: `on_file` is an emission-time call,
    // so a cancel raised inside it drops the
    // already-collected matches at the first per-match check
    // below (W15 M1, the k=0 cancel case) instead of
    // aborting collection here. Oversized slices collect
    // nothing, like an oversized disk file.
    let collected = if text.len() as u64 > crate::MAX_TEXT_FILE_BYTES {
        Vec::new()
    } else {
        search_contents(
            path,
            text,
            &compiled.matcher,
            &compiled.range_regex,
            max_results,
            &emitted,
            &binary_skipped,
            cancel,
            generation,
        )
    };
    if !sink.on_file(path) {
        let cancelled = !cancel.is_current(generation);
        if cancelled {
            cancel.acknowledge();
        }
        return Ok(SearchReport {
            files: 1,
            matches: 0,
            truncated: sink.truncated(),
            cancelled,
            partial: false,
            binary_skipped: binary_skipped.load(AtomicOrdering::Relaxed),
            elapsed: started.elapsed(),
        });
    }
    // Delivery mirrors `EmitState::emit_file` on the disk path
    // (W15 M1/L1): check cancellation before each match, count
    // the match before `on_match` (so a false return still
    // counts), stop at `max_results` (the collector's cap+1
    // probe item is never delivered) with `on_file_done`
    // carrying only the emitted prefix, and suppress
    // `on_file_done` after cancel or a false return.
    // Exactly-at-cap with no further collected item never
    // reaches the cap check, so it is not truncated; the
    // cap+1 probe (`collected_len > max_results` when the
    // delivery completes) trips the check and truncates. The
    // pool acknowledges cancellation on the disk path; do the
    // same here.
    let mut delivered = 0usize;
    let mut truncated_by_cap = false;
    let mut stopped = false;
    for m in &collected {
        if !cancel.is_current(generation) {
            stopped = true;
            break;
        }
        if delivered >= max_results {
            truncated_by_cap = true;
            sink.on_file_done(path, &collected[..delivered]);
            stopped = true;
            break;
        }
        delivered += 1;
        if !sink.on_match(m) {
            stopped = true;
            break;
        }
    }
    if !stopped && cancel.is_current(generation) {
        sink.on_file_done(path, &collected[..delivered]);
    }
    let cancelled = !cancel.is_current(generation);
    if cancelled {
        cancel.acknowledge();
    }
    Ok(SearchReport {
        files: 1,
        matches: delivered,
        truncated: sink.truncated() || truncated_by_cap,
        cancelled,
        partial: false,
        binary_skipped: binary_skipped.load(AtomicOrdering::Relaxed),
        elapsed: started.elapsed(),
    })
}

thread_local! {
    static SEARCHER: RefCell<grep_searcher::Searcher> = RefCell::new(build_searcher());
}

fn build_searcher() -> grep_searcher::Searcher {
    grep_searcher::SearcherBuilder::new()
        .memory_map(grep_searcher::MmapChoice::never())
        .binary_detection(grep_searcher::BinaryDetection::quit(0))
        .line_number(true)
        .multi_line(false)
        .build()
}

struct FirstMatchSink<'a> {
    found: bool,
    cancel: &'a CancelToken,
    generation: u64,
}

impl grep_searcher::Sink for FirstMatchSink<'_> {
    type Error = std::io::Error;
    fn matched(
        &mut self,
        _searcher: &grep_searcher::Searcher,
        _mat: &grep_searcher::SinkMatch<'_>,
    ) -> Result<bool, Self::Error> {
        if !self.cancel.is_current(self.generation) {
            return Ok(false);
        }
        self.found = true;
        Ok(false)
    }
}

/// Slice search over already-read `contents` (shared by the
/// on-disk worker and `search_slice`): binary (NUL) contents are
/// counted and skipped; everything else goes through the same
/// grep-searcher `search_slice` collector.
#[allow(clippy::too_many_arguments)]
fn search_contents(
    path: &Path,
    contents: &[u8],
    matcher: &grep_regex::RegexMatcher,
    range_regex: &regex::Regex,
    cap: usize,
    emitted_global: &AtomicUsize,
    binary_skipped: &AtomicUsize,
    cancel: &CancelToken,
    generation: u64,
) -> Vec<FileMatch> {
    if contents.contains(&0) {
        binary_skipped.fetch_add(1, AtomicOrdering::Relaxed);
        return Vec::new();
    }
    let mut probe = FirstMatchSink {
        found: false,
        cancel,
        generation,
    };
    SEARCHER.with(|cell| {
        let mut searcher = cell.borrow_mut();
        let _ = searcher.search_slice(matcher, contents, &mut probe);
    });
    if !probe.found {
        return Vec::new();
    }
    let source: Cow<'_, str> = match std::str::from_utf8(contents) {
        Ok(valid) => Cow::Borrowed(valid),
        Err(_) => String::from_utf8_lossy(contents),
    };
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
    SEARCHER.with(|cell| {
        let mut searcher = cell.borrow_mut();
        let _ = searcher.search_slice(matcher, contents, &mut collector);
    });
    collector.out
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
    let contents = match read_capped(path, crate::MAX_TEXT_FILE_BYTES, Some(meta.len())) {
        Some(c) => c,
        None => return Vec::new(),
    };
    // Binary policy (W9 L8) and the slice search itself live in
    // `search_contents` (shared with `search_slice`).
    search_contents(
        path,
        &contents,
        matcher,
        range_regex,
        cap,
        emitted_global,
        binary_skipped,
        cancel,
        generation,
    )
}

fn read_capped(path: &Path, cap: u64, known_len: Option<u64>) -> Option<Vec<u8>> {
    let len = match known_len {
        Some(len) => len,
        None => std::fs::metadata(path).ok()?.len(),
    };
    if len > cap {
        return None;
    }
    let capacity = usize::try_from(len).ok()?;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(capacity);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_utf16(source: &str, mut byte: usize) -> u32 {
        byte = byte.min(source.len());
        while byte > 0 && !source.is_char_boundary(byte) {
            byte -= 1;
        }
        source[..byte].encode_utf16().count() as u32
    }

    fn reference_line_starts(source: &str) -> Vec<(usize, u32)> {
        let mut starts = vec![(0, 0)];
        let mut utf16: u32 = 0;
        for (byte, ch) in source.char_indices() {
            if ch == '\n' {
                starts.push((byte + 1, utf16 + 1));
            }
            utf16 = utf16.saturating_add(ch.len_utf16() as u32);
        }
        starts
    }

    #[test]
    fn utf16_mapper_offsets_match_reference_forward_and_backward() {
        let sources = [
            "",
            "abc",
            "a\nb\n",
            "漢字🦀 abc\nplain 🦀\n",
            "no newline 漢字",
            "\n\n🦀",
        ];
        for source in sources {
            let mut mapper = Utf16Mapper::new(source);
            let mut offsets: Vec<usize> = (0..=source.len()).step_by(3).collect();
            if offsets.last().copied() != Some(source.len()) {
                offsets.push(source.len());
            }
            for offset in offsets.iter().copied().chain(offsets.iter().rev().copied()) {
                assert_eq!(mapper.utf16_at(offset), reference_utf16(source, offset));
            }
            let starts = reference_line_starts(source);
            for line in 0..starts.len() + 2 {
                let expected = starts
                    .get(line)
                    .copied()
                    .unwrap_or((source.len(), reference_utf16(source, source.len())));
                assert_eq!(mapper.line_start(line), expected);
            }
        }
    }

    #[test]
    fn prefilter_first_send_waits_only_for_first_subchunk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let filler = "filler line alpha beta gamma delta epsilon zeta\n".repeat(700);
        let mut paths = Vec::with_capacity(2000);
        for i in 0..2000usize {
            let path = dir.path().join(format!("f{i:04}.txt"));
            let content = if i % 100 == 0 {
                format!("{filler}needle_xyz here\n")
            } else {
                filler.clone()
            };
            std::fs::write(&path, content).expect("write fixture");
            paths.push(path);
        }
        let token = CancelToken::new();
        let generation = token.generation();
        let started = Instant::now();
        let mut first_send: Option<std::time::Duration> = None;
        let mut sent: Vec<PathBuf> = Vec::new();
        let handled = prefilter_dispatch(
            &paths,
            "needle_xyz",
            &token,
            generation,
            1,
            &|| false,
            &mut |p| {
                if first_send.is_none() {
                    first_send = Some(started.elapsed());
                }
                sent.push(p);
                true
            },
        );
        assert!(handled);
        let expected: Vec<PathBuf> = paths
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 100 == 0)
            .map(|(_, p)| p.clone())
            .collect();
        assert_eq!(sent, expected);
        let elapsed = first_send.expect("at least one candidate sent");
        assert!(
            elapsed < std::time::Duration::from_millis(80),
            "O4 first prefilter send after {elapsed:?} (bound 80ms)"
        );
    }

    struct W34CancelSink {
        token: CancelToken,
        cancel_on: usize,
        count: usize,
        done_calls: usize,
    }

    impl MatchSink for W34CancelSink {
        fn on_file(&mut self, _path: &Path) -> bool {
            true
        }
        fn on_match(&mut self, _m: &FileMatch) -> bool {
            self.count += 1;
            if self.count == self.cancel_on {
                self.token.cancel();
            }
            true
        }
        fn on_file_done(&mut self, _path: &Path, _matches: &[FileMatch]) {
            self.done_calls += 1;
        }
    }

    #[test]
    fn w34_cancel_inside_final_on_match_suppresses_on_file_done_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..5 {
            std::fs::write(dir.path().join(format!("f{i}.txt")), "needle\n")
                .expect("write fixture");
        }
        let query = TextQuery {
            pattern: "needle".to_string(),
            case: Case::Sensitive,
            ..TextQuery::default()
        };
        let token = CancelToken::new();
        let mut sink = W34CancelSink {
            token: token.clone(),
            cancel_on: 5,
            count: 0,
            done_calls: 0,
        };
        let report = search_text(None, dir.path(), &query, &mut sink, &token, 1).expect("search");
        assert_eq!(sink.count, 5);
        assert!(report.cancelled, "{report:?}");
        assert_eq!(
            sink.done_calls, 4,
            "cancel inside the final on_match of a file must suppress that file's on_file_done on the disk path"
        );
    }

    #[test]
    fn w34_cancel_inside_final_on_match_suppresses_on_file_done_slice() {
        let query = TextQuery {
            pattern: "needle".to_string(),
            case: Case::Sensitive,
            ..TextQuery::default()
        };
        let token = CancelToken::new();
        let mut sink = W34CancelSink {
            token: token.clone(),
            cancel_on: 5,
            count: 0,
            done_calls: 0,
        };
        let report = search_slice(
            Path::new("x.txt"),
            b"needle\nneedle\nneedle\nneedle\nneedle\n",
            &query,
            &mut sink,
            &token,
        )
        .expect("slice search");
        assert_eq!(sink.count, 5);
        assert!(report.cancelled, "{report:?}");
        assert_eq!(
            sink.done_calls, 0,
            "cancel inside the final on_match must suppress on_file_done on the slice path"
        );
    }
}
