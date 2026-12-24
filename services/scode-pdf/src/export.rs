//! `export`: PDF → Markdown or plain text through `reader-export`, paged out of one conversion.
//!
//! The conversion holds every page's draft until written, so it runs once per `export` request
//! (2 threads, no images) and the text is kept as a session; `export { cursor }` then returns the
//! following chunk of at most [`CHUNK_BYTES`] (carried in the frame's payload).

use reader_core::Document;
use reader_export::{Format, Options, TextMode};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::memory::Guard;

/// Most text in one reply (one page of Markdown is ~2–4 KiB).
pub const CHUNK_BYTES: usize = 512 * 1024;
/// Workers the export reads pages on.
pub const THREADS: usize = 2;
/// Most pages one export converts.
pub const MAX_PAGES: usize = 20_000;

/// `export` params.
#[derive(Deserialize, Debug)]
pub struct ExportParams {
    /// Pages to export (0-based); every page when absent.
    #[serde(default)]
    pub pages: Option<Vec<usize>>,
    /// `"markdown"` (default) or `"text"`.
    #[serde(default)]
    pub format: Option<String>,
    /// Byte offset of the chunk to return (from the previous reply's `next`).
    #[serde(default)]
    pub cursor: Option<usize>,
}

/// A finished conversion, kept until the next export or `close`.
#[derive(Debug, Default)]
pub struct ExportSession {
    /// The text.
    pub text: String,
    /// 1-based page numbers that failed.
    pub failed_pages: Vec<usize>,
    /// Blocks written, by kind.
    pub blocks: serde_json::Value,
    /// Milliseconds the conversion took.
    pub ms: f64,
}

/// Converts (or continues the session when `cursor` is set) and returns one chunk.
pub fn export(
    doc: &Document,
    params: ExportParams,
    session: &mut Option<ExportSession>,
    guard: Guard,
) -> ScodeResult<Value> {
    if let Some(cursor) = params.cursor {
        let session = session.as_ref().ok_or_else(|| {
            ScodeError::new(
                ErrorCode::Parse,
                "export: `cursor` without an export session",
            )
        })?;
        return chunk(session, cursor);
    }
    let format = match params.format.as_deref() {
        None | Some("markdown") => Format::Markdown,
        Some("text") => Format::Text,
        Some(other) => {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!("export: `format` must be \"markdown\" or \"text\", got {other:?}"),
            ));
        }
    };
    let count = doc.page_count();
    let pages: Vec<usize> = match &params.pages {
        Some(list) => {
            if list.len() > MAX_PAGES {
                return Err(ScodeError::new(
                    ErrorCode::Parse,
                    format!("export: at most {MAX_PAGES} pages"),
                ));
            }
            for page in list {
                if *page >= count {
                    return Err(ScodeError::new(
                        ErrorCode::Parse,
                        format!(
                            "export: page index {page} is out of range (the document has {count} pages)"
                        ),
                    ));
                }
            }
            list.clone()
        }
        None => {
            if count > MAX_PAGES {
                return Err(ScodeError::new(
                    ErrorCode::Parse,
                    format!(
                        "export: the document has {count} pages, over the {MAX_PAGES} one export converts; name the pages"
                    ),
                ));
            }
            (0..count).collect()
        }
    };
    let options = Options {
        format,
        text_mode: TextMode::Paragraphs,
        threads: THREADS,
        ..Options::default()
    };
    let started = std::time::Instant::now();
    let mut bytes = Vec::new();
    let report = guard.run(reader_core::memtag::Tag::Other, |token| {
        reader_export::export(doc, &pages, &options, None, token, &mut bytes)
    })?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let session_new = ExportSession {
        text,
        failed_pages: report.failed_pages.clone(),
        blocks: json!({
            "headings": report.blocks.headings,
            "paragraphs": report.blocks.paragraphs,
            "lists": report.blocks.lists,
            "code": report.blocks.code,
            "tables": report.blocks.tables,
            "figures": report.blocks.figures,
            "captions": report.blocks.captions,
            "footnotes": report.blocks.footnotes,
        }),
        ms: started.elapsed().as_secs_f64() * 1000.0,
    };
    let reply = chunk(&session_new, 0);
    *session = Some(session_new);
    reply
}

/// The chunk from `cursor`: `{ text, next, total }` with `next` the following byte offset or `null`.
pub fn chunk(session: &ExportSession, cursor: usize) -> ScodeResult<Value> {
    let total = session.text.len();
    if cursor > total || !session.text.is_char_boundary(cursor) {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("export: `cursor` {cursor} is not on the text"),
        ));
    }
    let mut end = (cursor + CHUNK_BYTES).min(total);
    while !session.text.is_char_boundary(end) {
        end -= 1;
    }
    Ok(json!({
        "text": &session.text[cursor..end],
        "offset": cursor,
        "next": if end < total { json!(end) } else { Value::Null },
        "total": total,
        "failedPages": if cursor == 0 { json!(session.failed_pages) } else { json!([]) },
        "blocks": if cursor == 0 { session.blocks.clone() } else { Value::Null },
        "ms": if cursor == 0 { json!(round1(session.ms)) } else { Value::Null },
    }))
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
