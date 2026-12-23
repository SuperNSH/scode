//! `text` (per-page text geometry) and `select` (reading-order text inside a rectangle).
//!
//! The reply header is capped at 64 KiB by `scode-ipc/v1`, so geometry comes in pages of
//! [`CHARS_PER_REPLY`] characters; `next` is the offset of the following page or `null`.

use reader_core::text::TextPage;
use reader_core::{Document, Rect, Size};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::memory::Guard;
use crate::open::page_param;

/// Characters of geometry in one `text` reply (≈ 55 KiB of JSON).
pub const CHARS_PER_REPLY: usize = 480;
/// Most text a `select` reply carries.
pub const SELECT_MAX_BYTES: usize = 48 * 1024;

/// `text { page, offset? }` params.
#[derive(Deserialize, Debug)]
pub struct TextParams {
    /// Page index (0-based).
    pub page: usize,
    /// First character to return (0).
    #[serde(default)]
    pub offset: Option<usize>,
    /// Return the words and lines instead of the characters' geometry.
    #[serde(default)]
    pub layout: bool,
}

/// Most words / lines one `layout` reply carries.
pub const LAYOUT_MAX_ITEMS: usize = 1_200;

/// `select { page, rect: [x0, y0, x1, y1] }` params (page space, points).
#[derive(Deserialize, Debug)]
pub struct SelectParams {
    /// Page index (0-based).
    pub page: usize,
    /// The rectangle, origin top-left, y down.
    pub rect: [f32; 4],
}

/// Characters as `{ i, c, quad: [x0, y0, x1, y1, x2, y2, x3, y3], size }` in page space (the
/// quad's points in drawing order: for horizontal text top-left, top-right, bottom-right,
/// bottom-left); words and lines as character ranges with their boxes.
pub fn text_page_reply(page: &TextPage, offset: usize) -> Value {
    let total = page.chars.len();
    let start = offset.min(total);
    let end = (start + CHARS_PER_REPLY).min(total);
    let chars: Vec<Value> = page.chars[start..end]
        .iter()
        .enumerate()
        .map(|(n, c)| {
            let q = c.quad.points;
            json!({
                "i": start + n,
                "c": c.c.to_string(),
                "quad": q.iter().flat_map(|p| [round2(p.x), round2(p.y)]).collect::<Vec<_>>(),
                "size": round2(c.size),
            })
        })
        .collect();
    json!({
        "page": page.page,
        "size": { "w": round2(page.size.w), "h": round2(page.size.h) },
        "offset": start,
        "chars": chars,
        "total": total,
        "next": if end < total { json!(end) } else { Value::Null },
    })
}

/// Words and lines of a page: ranges into `chars`, boxes in page space.
pub fn text_layout_reply(page: &TextPage) -> Value {
    let words: Vec<Value> = page
        .words
        .iter()
        .take(LAYOUT_MAX_ITEMS)
        .map(|w| json!({ "chars": [w.chars.start, w.chars.end], "bbox": rect_json(w.bbox) }))
        .collect();
    let lines: Vec<Value> = page
        .lines
        .iter()
        .take(LAYOUT_MAX_ITEMS)
        .map(|l| json!({ "chars": [l.chars.start, l.chars.end], "words": [l.words.start, l.words.end], "bbox": rect_json(l.bbox), "rtl": l.rtl }))
        .collect();
    json!({
        "page": page.page,
        "words": words,
        "lines": lines,
        "total": { "words": page.words.len(), "lines": page.lines.len() },
        "truncated": page.words.len() > LAYOUT_MAX_ITEMS || page.lines.len() > LAYOUT_MAX_ITEMS,
    })
}

/// `text` for one page: geometry from `offset`, or the words and lines when asked with
/// `layout: true`.
pub fn text(doc: &Document, params: TextParams, guard: Guard) -> ScodeResult<Value> {
    let page = page_param(&json!({ "page": params.page }), doc.page_count())?;
    let tp = guard.run(reader_core::memtag::Tag::Text, |_| doc.text_page(page))?;
    if params.layout {
        return Ok(text_layout_reply(&tp));
    }
    Ok(text_page_reply(&tp, params.offset.unwrap_or(0)))
}

/// Reading-order text of the characters whose boxes lie inside `rect` (for copy).
pub fn select(doc: &Document, params: SelectParams, guard: Guard) -> ScodeResult<Value> {
    let page = page_param(&json!({ "page": params.page }), doc.page_count())?;
    let [x0, y0, x1, y1] = params.rect;
    if ![x0, y0, x1, y1].iter().all(|v| v.is_finite()) {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            "select: `rect` must be four finite numbers",
        ));
    }
    let rect = Rect {
        x0: x0.min(x1),
        y0: y0.min(y1),
        x1: x0.max(x1),
        y1: y0.max(y1),
    };
    let tp = guard.run(reader_core::memtag::Tag::Text, |_| doc.text_page(page))?;
    let mut range: Option<(usize, usize)> = None;
    for (i, c) in tp.chars.iter().enumerate() {
        if rect.contains(c.quad.bbox().center()) {
            range = Some(match range {
                Some((a, b)) => (a, b.max(i + 1)),
                None => (i, i + 1),
            });
        }
    }
    let (a, b) = range.unwrap_or((0, 0));
    let mut text = tp.text_range(a..b);
    let mut truncated = false;
    if text.len() > SELECT_MAX_BYTES {
        let mut cut = SELECT_MAX_BYTES;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        truncated = true;
    }
    Ok(json!({
        "page": page,
        "text": text,
        "chars": b - a,
        "range": if b > a { json!([a, b]) } else { Value::Null },
        "truncated": truncated,
    }))
}

/// The page's size in points.
#[must_use]
pub fn size_json(size: Size) -> Value {
    json!({ "w": round2(size.w), "h": round2(size.h) })
}

fn rect_json(r: Rect) -> Value {
    json!([round2(r.x0), round2(r.y0), round2(r.x1), round2(r.y1)])
}

/// Two decimals: a hundredth of a point is far below a pixel.
fn round2(v: f32) -> f64 {
    (f64::from(v) * 100.0).round() / 100.0
}
