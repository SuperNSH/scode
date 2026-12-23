//! `find`: one search of the whole document, its matches paged out of a session.
//!
//! The wire's contract is one reply per request, so matches are **paged** rather than streamed
//! (a deviation from `docs/ARCHITECTURE-EXTENSIONS.md` §7.2, noted in
//! `research/notes/core-pdf.md`): the first `find { query, … }` runs the search (2 threads, no
//! background index, at most [`MAX_MATCHES`] offsets kept) and answers the first page; `find
//! { cursor }` answers the next ones from the kept offsets, so a page costs one `text_page`.

use reader_core::Document;
use reader_core::search::{SearchOptions, TextMatch};
use reader_core::text_index::{FindEvent, FindRequest};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::memory::Guard;
use crate::service::reader_error;

/// Most matches a search keeps offsets for.
pub const MAX_MATCHES: usize = 10_000;
/// Matches in one reply.
pub const MATCHES_PER_REPLY: usize = 100;
/// Workers the search runs on.
pub const THREADS: usize = 2;
/// Characters of context on either side of a match.
const CONTEXT: usize = 24;

/// `find` params.
#[derive(Deserialize, Debug)]
pub struct FindParams {
    /// The query (plain text, or a regular expression with `regex: true`).
    #[serde(default)]
    pub query: Option<String>,
    /// Case-sensitive search (default: insensitive).
    #[serde(default)]
    pub case: bool,
    /// `query` is a regular expression.
    #[serde(default)]
    pub regex: bool,
    /// Most matches to keep (`1..=10_000`).
    #[serde(default)]
    pub max: Option<usize>,
    /// Offset of the page to return (from the previous reply's `next`); `null` starts a search.
    #[serde(default)]
    pub cursor: Option<usize>,
}

/// One page's matches in reading order.
#[derive(Debug, Clone, PartialEq)]
pub struct PageOfMatches {
    /// Page index.
    pub page: usize,
    /// Matches on the page (their offsets), in reading order.
    pub matches: Vec<TextMatch>,
}

/// A finished search: the pages with matches and how many offsets were kept.
#[derive(Debug, Default)]
pub struct SearchSession {
    /// The query text the session answers for.
    pub query: String,
    /// Pages with their matches.
    pub pages: Vec<PageOfMatches>,
    /// Matches whose offsets were kept (`<= max`).
    pub kept: usize,
    /// Matches found in total (may exceed `kept`).
    pub total: usize,
    /// Milliseconds the search took.
    pub ms: f64,
}

impl SearchSession {
    /// Offsets kept, in search order.
    pub fn len(&self) -> usize {
        self.kept
    }

    /// Whether nothing was kept.
    pub fn is_empty(&self) -> bool {
        self.kept == 0
    }

    /// The `n`th kept match: `(page, start, end)`.
    pub fn nth(&self, n: usize) -> Option<(usize, u32, u32)> {
        let mut seen = 0;
        for page in &self.pages {
            if n < seen + page.matches.len() {
                let m = &page.matches[n - seen];
                return Some((page.page, m.start, m.end));
            }
            seen += page.matches.len();
        }
        None
    }
}

/// Runs the search (or continues the session when `cursor` is set) and builds one page.
pub fn find(
    doc: &Document,
    params: FindParams,
    session: &mut Option<SearchSession>,
    guard: Guard,
) -> ScodeResult<Value> {
    let max = match params.max {
        Some(max) if (1..=MAX_MATCHES).contains(&max) => max,
        Some(max) => {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!("`max` must be 1..={MAX_MATCHES}, got {max}"),
            ));
        }
        None => MAX_MATCHES,
    };
    let query = params.query.clone().unwrap_or_default();
    if let Some(cursor) = params.cursor {
        let session = session
            .as_ref()
            .filter(|s| s.query == query)
            .ok_or_else(|| {
                ScodeError::new(
                    ErrorCode::Parse,
                    "find: `cursor` without a matching search session",
                )
            })?;
        return page_of_matches(doc, session, cursor, guard);
    }
    if query.is_empty() {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            "find: `query` must not be empty",
        ));
    }
    let opts = SearchOptions {
        case_sensitive: params.case,
        regex: params.regex,
        ..SearchOptions::default()
    };
    let compiled = reader_core::search::Query::new(&query, opts).map_err(reader_error)?;
    let request = FindRequest {
        threads: THREADS,
        build_index: false,
        max_matches: max,
        ..FindRequest::new(compiled)
    };
    let mut pages: Vec<PageOfMatches> = Vec::new();
    let mut total = 0usize;
    let started = std::time::Instant::now();
    guard.run(reader_core::memtag::Tag::Index, |token| {
        doc.find(&request, token, |event| match event {
            FindEvent::Page(pm) => {
                total += pm.count;
                pages.push(PageOfMatches {
                    page: pm.page,
                    matches: pm.matches,
                });
                true
            }
            FindEvent::Progress(_) => true,
        })
    })?;
    let kept: usize = pages.iter().map(|p| p.matches.len()).sum();
    let session_new = SearchSession {
        query,
        kept,
        total,
        pages,
        ms: started.elapsed().as_secs_f64() * 1000.0,
    };
    let reply = page_of_matches(doc, &session_new, 0, guard);
    *session = Some(session_new);
    reply
}

/// The matches from `offset`, with previews, and the `next` cursor.
fn page_of_matches(
    doc: &Document,
    session: &SearchSession,
    offset: usize,
    guard: Guard,
) -> ScodeResult<Value> {
    let end = offset.saturating_add(MATCHES_PER_REPLY).min(session.len());
    let mut matches = Vec::with_capacity(end - offset);
    for n in offset..end {
        let (page, start, end_at) = session
            .nth(n)
            .ok_or_else(|| ScodeError::internal("find: bad cursor"))?;
        let tp = guard.run(reader_core::memtag::Tag::Text, |_| doc.text_page(page))?;
        let len = tp.chars.len();
        let preview = tp.text_range(
            (start as usize).saturating_sub(CONTEXT)..(end_at as usize + CONTEXT).min(len),
        );
        matches.push(json!({
            "page": page,
            "range": [start, end_at],
            "preview": preview,
        }));
    }
    let next = if end < session.len() {
        json!(end)
    } else {
        Value::Null
    };
    Ok(json!({
        "total": session.kept,
        "found": session.total,
        "truncated": session.total > session.kept,
        "matches": matches,
        "offset": offset,
        "next": next,
        "ms": round1(session.ms),
    }))
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
