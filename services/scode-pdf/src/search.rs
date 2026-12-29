//! `find`: one search of the whole document, its matches paged out of a session.
//!
//! The wire's contract is one reply per request, so matches are **paged** rather than streamed
//! (a deviation from `docs/ARCHITECTURE-EXTENSIONS.md` §7.2, noted in
//! `research/notes/core-pdf.md`): the first `find { query, … }` runs the search (2 threads, no
//! background index, at most [`MAX_MATCHES`] offsets kept) and answers the first page; `find
//! { cursor }` answers the next ones from the kept offsets. The search keeps each match as a
//! byte range of the page's *search text*; a reply turns them into caret ranges and highlight
//! rectangles through `Document::resolve_matches`, one guard per page of the reply.

use reader_core::Document;
use reader_core::search::{SearchHit, SearchOptions, TextMatch};
use reader_core::text::TextPage;
use reader_core::text_index::{FindEvent, FindRequest};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

use crate::memory::Guard;
use crate::service::reader_error;
use crate::text::round2;

/// Most matches a search keeps offsets for.
pub const MAX_MATCHES: usize = 10_000;
/// Matches in one reply.
pub const MATCHES_PER_REPLY: usize = 100;
/// Workers the search runs on.
pub const THREADS: usize = 2;
/// Characters of context on either side of a match.
const CONTEXT: usize = 24;
/// Most characters of a match a preview shows (a `.+` regular expression matches a page).
const PREVIEW_CHARS: usize = 200;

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
    /// The session answers only while `query`, `case` and `regex` are those of the search.
    #[serde(default)]
    pub cursor: Option<usize>,
}

/// One page's matches in reading order.
#[derive(Debug, Clone, PartialEq)]
pub struct PageOfMatches {
    /// Page index.
    pub page: usize,
    /// Matches on the page (their byte ranges in the search text), in reading order.
    pub matches: Vec<TextMatch>,
}

/// A finished search: the pages with matches and how many offsets were kept.
#[derive(Debug, Default)]
pub struct SearchSession {
    /// The query text the session answers for.
    pub query: String,
    /// Case-sensitive search.
    pub case: bool,
    /// `query` is a regular expression.
    pub regex: bool,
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
    /// Whether the session was made by this query with these options.
    fn answers(&self, query: &str, case: bool, regex: bool) -> bool {
        self.query == query && self.case == case && self.regex == regex
    }

    /// Offsets kept, in search order.
    pub fn len(&self) -> usize {
        self.kept
    }

    /// Whether nothing was kept.
    pub fn is_empty(&self) -> bool {
        self.kept == 0
    }

    /// The `n`th kept match: its page and its byte range of that page's search text.
    fn nth(&self, n: usize) -> Option<(usize, TextMatch)> {
        let mut seen = 0;
        for page in &self.pages {
            if n < seen + page.matches.len() {
                let m = page.matches[n - seen];
                return Some((page.page, m));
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
            .filter(|s| s.answers(&query, params.case, params.regex))
            .ok_or_else(|| {
                ScodeError::new(
                    ErrorCode::Parse,
                    "find: `cursor` without a matching search session (the same query, case and regex)",
                )
            })?;
        if cursor > session.len() {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!(
                    "find: `cursor` {cursor} is past the end of the search ({})",
                    session.len()
                ),
            ));
        }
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
        case: params.case,
        regex: params.regex,
        kept,
        total,
        pages,
        ms: started.elapsed().as_secs_f64() * 1000.0,
    };
    let reply = page_of_matches(doc, &session_new, 0, guard);
    *session = Some(session_new);
    reply
}

struct PageRun {
    page: usize,
    matches: Vec<TextMatch>,
    hits: Vec<SearchHit>,
    text: Arc<TextPage>,
}

fn page_of_matches(
    doc: &Document,
    session: &SearchSession,
    offset: usize,
    guard: Guard,
) -> ScodeResult<Value> {
    let end = offset.saturating_add(MATCHES_PER_REPLY).min(session.len());
    let mut order: Vec<(usize, TextMatch)> = Vec::with_capacity(end - offset);
    for n in offset..end {
        let found = session
            .nth(n)
            .ok_or_else(|| ScodeError::internal("find: bad cursor"))?;
        order.push(found);
    }
    let mut grouped: Vec<(usize, Vec<TextMatch>)> = Vec::new();
    for (page, m) in &order {
        match grouped.last_mut() {
            Some((p, ms)) if *p == *page => ms.push(*m),
            _ => grouped.push((*page, vec![*m])),
        }
    }
    let mut runs: Vec<PageRun> = Vec::with_capacity(grouped.len());
    for (page, matches) in grouped {
        let text = guard.run(reader_core::memtag::Tag::Text, |_| doc.text_page(page))?;
        let hits = doc.resolve_matches(page, &matches).map_err(reader_error)?;
        runs.push(PageRun {
            page,
            matches,
            hits,
            text,
        });
    }
    let mut matches = Vec::with_capacity(order.len());
    let (mut run_at, mut hit_at) = (0usize, 0usize);
    for _ in 0..order.len() {
        let run = &runs[run_at];
        let hit = &run.hits[hit_at];
        hit_at += 1;
        if hit_at == run.matches.len() {
            run_at += 1;
            hit_at = 0;
        }
        let len = run.text.chars.len();
        let long = hit.end - hit.start > PREVIEW_CHARS;
        let preview_to = if long {
            (hit.start + PREVIEW_CHARS).min(len)
        } else {
            hit.end.saturating_add(CONTEXT).min(len)
        };
        let preview = run
            .text
            .text_range(hit.start.saturating_sub(CONTEXT)..preview_to);
        matches.push(json!({
            "page": run.page,
            "range": [hit.start, hit.end],
            "rects": hit.rects.iter().map(|r| json!([round2(r.x0), round2(r.y0), round2(r.x1), round2(r.y1)])).collect::<Vec<_>>(),
            "preview": preview,
            "previewCut": long,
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
