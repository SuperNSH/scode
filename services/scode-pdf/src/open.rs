//! `open`: the document on fd 0, its page sizes, outline and metadata.

use std::time::Instant;

use reader_core::document::Document;
use reader_core::outline::OutlineItem;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::memory::{self, Guard};
use crate::service::page_sizes;
use crate::tiles::PageSize;

/// Pages `Document::page_sizes_quick` measures exactly before it estimates.
pub const QUICK_EXACT_PAGES: usize = 500;
/// Outline entries in one reply (the header is capped at 64 KiB).
pub const OUTLINE_PAGE: usize = 200;

/// `open` params.
#[derive(Deserialize, Debug, Default)]
pub struct OpenParams {
    /// The document's password, when it asks for one.
    #[serde(default)]
    pub password: Option<String>,
}

/// What `open` returns.
#[derive(Debug)]
pub struct Opened {
    /// The document, `None` when it is encrypted and the password is missing.
    pub document: Option<Document>,
    /// The reply's result.
    pub result: Value,
}

/// Opens the read-only file behind fd 0. An encrypted document without a (valid) password is
/// `ok` with `encrypted: true` and no pages; the next `open { password }` tries again.
pub fn open(file: std::fs::File, params: OpenParams, guard: Guard) -> ScodeResult<Opened> {
    let started = Instant::now();
    let password = params.password.as_deref();
    let outcome = guard.run(reader_core::memtag::Tag::Open, |_| {
        Document::open_file(file, "<fd0>", password)
    });
    let doc = match outcome {
        Ok(doc) => doc,
        Err(error) if error.code == ErrorCode::Parse && error.message.contains("encrypted") => {
            return Ok(Opened {
                document: None,
                result: json!({ "encrypted": true, "pageCount": null, "pages": [], "outline": [] }),
            });
        }
        Err(error) => return Err(error),
    };
    doc.set_text_index_budget(memory::BUDGET / 4);
    let count = doc.page_count();
    let visible: Vec<usize> = (0..count.min(QUICK_EXACT_PAGES)).collect();
    let (sizes, exact) = doc.page_sizes_quick(&visible);
    let sizes = if exact || sizes.len() == count {
        sizes
    } else {
        doc.page_sizes()
    };
    let (outline, outline_truncated) = flatten_outline(&doc.outline(), OUTLINE_PAGE);
    let info = doc.info();
    let repairs = doc.repairs().len();
    let result = json!({
        "pageCount": count,
        "pages": page_sizes(&sizes),
        "exactSizes": exact || sizes.len() == count,
        "outline": outline,
        "outlineTruncated": outline_truncated,
        "encrypted": doc.is_encrypted(),
        "info": {
            "title": info.title,
            "author": info.author,
            "subject": info.subject,
            "keywords": info.keywords,
            "creator": info.creator,
            "producer": info.producer,
            "creationDate": info.creation_date,
            "modificationDate": info.modification_date,
            "pdfVersion": info.pdf_version,
            "pageLayout": info.page_layout,
            "direction": info.direction,
        },
        "repairs": repairs,
        "ms": json!(started.elapsed().as_secs_f64() * 1000.0),
    });
    Ok(Opened {
        document: Some(doc),
        result,
    })
}

/// The outline, depth-first, `limit` entries at a time: `{ items, total, next }` where `next` is
/// the offset of the following page or `null`.
pub fn outline_page(items: &[OutlineItem], offset: usize, limit: usize) -> Value {
    let (all, _) = flatten_outline(items, usize::MAX);
    let total = all.len();
    let end = offset.saturating_add(limit).min(total);
    json!({
        "items": all.get(offset..end).map(|s| s.to_vec()).unwrap_or_default(),
        "total": total,
        "next": if end < total { json!(end) } else { Value::Null },
    })
}

/// `outline { offset?, limit? }` params.
#[derive(Deserialize, Debug)]
pub struct OutlineParams {
    /// First entry to return (0).
    #[serde(default)]
    pub offset: Option<usize>,
    /// Entries to return ([`OUTLINE_PAGE`]).
    #[serde(default)]
    pub limit: Option<usize>,
}

/// The outline as one flat list in reading order: `{ title, page, top, depth, open }`.
fn flatten_outline(items: &[OutlineItem], limit: usize) -> (Vec<Value>, bool) {
    let mut out = Vec::new();
    let mut total = 0usize;
    let mut stack: Vec<(usize, &OutlineItem)> = Vec::new();
    for item in items.iter().rev() {
        stack.push((0, item));
    }
    while let Some((depth, item)) = stack.pop() {
        total += 1;
        if out.len() < limit {
            out.push(json!({
                "title": item.title,
                "page": item.page,
                "top": item.top,
                "depth": depth,
                "open": item.open,
            }));
        }
        for child in item.children.iter().rev() {
            stack.push((depth + 1, child));
        }
    }
    (out, total > limit)
}

/// Reads a required page index out of params, checked against the document.
pub fn page_param(params: &Value, count: usize) -> ScodeResult<usize> {
    let page = params.get("page").and_then(Value::as_u64).ok_or_else(|| {
        ScodeError::new(
            ErrorCode::Parse,
            "render/text: `page` must be a non-negative integer",
        )
    })?;
    if page >= count as u64 {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("page index {page} is out of range (the document has {count} pages)"),
        ));
    }
    Ok(page as usize)
}

/// A page's size in points.
#[must_use]
pub fn page_size_of(size: reader_core::Size) -> PageSize {
    PageSize {
        w: size.w,
        h: size.h,
    }
}
