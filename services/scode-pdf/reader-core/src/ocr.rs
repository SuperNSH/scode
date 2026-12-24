//! OCR words as text: what to recognise on a page, and how recognised words join the page's
//! own text so selection, copy and search treat them the same.
//!
//! The core decides *what* to OCR ([`plan`]) and *how the result merges*
//! ([`TextPage::with_ocr`]); recognition itself is a [`Recognizer`]. With the `ocr` feature,
//! [`OcrEngine`] is one, backed by the `reader-ocr` crate (Apple Vision on macOS and iOS,
//! PP-OCR elsewhere). [`crate::Document::recognize`] ties them together.

use crate::error::Result;
use crate::geom::{Point, Quad, Rect, Size};
use crate::render::{Bitmap, CancelToken};
use crate::text::{TextChar, TextLine, TextPage, TextSource, TextWord};

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OcrWord {
    pub text: String,
    /// In page space; corners in reading order (top-left, top-right, bottom-right,
    /// bottom-left of the text as read), so rotated text keeps its direction.
    pub quad: Quad,
    /// 0..=1.
    pub confidence: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OcrLine {
    pub words: Vec<OcrWord>,
    pub rtl: bool,
    /// Ends in a hyphen that splits a word continued on the next line.
    pub hyphenated: bool,
    /// Lines of one block (a paragraph or label) share a number.
    pub block: u32,
}

/// Whether a synthetic space belongs between two words: not between CJK characters, which are
/// written without them.
fn needs_space(prev: &str, next: &str) -> bool {
    !(prev.chars().last().is_some_and(crate::text::is_cjk) && next.chars().next().is_some_and(crate::text::is_cjk))
}

impl OcrLine {
    pub fn text(&self) -> String {
        let mut s = String::new();
        for (i, w) in self.words.iter().enumerate() {
            if i > 0 && needs_space(&self.words[i - 1].text, &w.text) {
                s.push(' ');
            }
            s.push_str(&w.text);
        }
        s
    }
    pub fn bbox(&self) -> Rect {
        self.words.iter().fold(Rect::EMPTY, |r, w| r.union(&w.quad.bbox()))
    }
}

/// A part of a page that was (or should be) recognised.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OcrRegion {
    /// In page space.
    pub rect: Rect,
    /// The whole page (a scan), rather than one image on it.
    pub whole_page: bool,
}

/// Recognised text of one page, in reading order, in page space.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OcrPage {
    pub lines: Vec<OcrLine>,
    /// The engine that produced it (`"vision"`, `"paddle:…"`).
    pub engine: String,
    pub regions: Vec<OcrRegion>,
    /// Milliseconds spent rendering and recognising.
    pub ms: f32,
}

impl OcrPage {
    pub fn word_count(&self) -> usize {
        self.lines.iter().map(|l| l.words.len()).sum()
    }
}

/// Turns an image into words. The OCR crate implements it (see [`OcrEngine`]); the core only
/// calls it.
pub trait Recognizer: Send + Sync {
    /// `image` is RGBA; `image.page_to_pixel` maps page space to its pixels. Return the words
    /// in page space.
    fn recognize(&self, image: &Bitmap, cancel: &CancelToken) -> Result<OcrPage>;

    /// Everything about this recogniser that changes its output (engine, model and OS
    /// versions, options), for [`OcrCache`] keys. `None`: results are not cached.
    fn cache_id(&self) -> Option<String> {
        None
    }
}

/// The long side, in pixels, past which OCR renders are scaled down.
pub const OCR_MAX_SIDE: f32 = 6000.0;
/// A page is a scan when its images cover more than this share of it.
const SCAN_IMAGE_COVER: f32 = 0.5;
/// ...and its own text covers less than this share of the area its images cover: none at all,
/// or a stamp, a page number or a "Downloaded from" line over the picture of the page.
const SCAN_MAX_TEXT: f32 = 0.10;
/// A page with this many of its own characters beside its images (a caption, a heading, a
/// paragraph next to a screenshot) has a text layer.
const TEXT_BESIDE_IMAGES: usize = 20;
/// Glyphs drawn invisibly (render mode 3) over a page's images, readable and outnumbering broken
/// ones: this many or more is an OCR layer a scanner or archive already added, which is used as
/// it is. As many as make a text layer beside images: fewer is a stamp ("Scanned", "Page 1") over
/// the picture of the page, not its words.
const LAYER_MIN_GLYPHS: usize = TEXT_BESIDE_IMAGES;

/// Whether a character is text to search and copy: not U+FFFD, a control, a noncharacter or a
/// private-use code point, which is what a font without a usable ToUnicode map gives its glyphs.
fn readable(c: char) -> bool {
    let u = c as u32;
    !(c == '\u{FFFD}' || c.is_control() || matches!(u, 0xE000..=0xF8FF | 0xF_0000..=0x10_FFFF | 0xFDD0..=0xFDEF) || u & 0xFFFE == 0xFFFE)
}

/// A glyph of the page's own that is text: not synthetic, readable, not a space.
fn usable(c: &TextChar) -> bool {
    !c.synthetic && !c.c.is_whitespace() && readable(c.c)
}

/// A word of the page's own that reads as one, as `plan` counts a layer: more letters and digits
/// than broken glyphs (a comma left mapped in a word of private-use glyphs isn't one).
fn readable_word(chars: &[TextChar]) -> bool {
    let words = chars.iter().filter(|c| usable(c) && c.c.is_alphanumeric()).count();
    let broken = chars.iter().filter(|c| !c.synthetic && !readable(c.c)).count();
    words > broken
}

/// What automatic OCR recognises on a page: the whole page when it needs it, nothing otherwise.
///
/// A page needs it when it is mostly image (images cover more than half of it), has no usable
/// text of its own (under 20 characters beside its images, and glyphs over them covering under
/// 10% of their area: none, or a stamp or page number on the picture) and no OCR layer already
/// (fewer than 20 readable invisible glyphs over its images, or more broken than readable ones:
/// U+FFFD, controls, private-use code points). Broken glyphs aren't text of its own either.
/// Born-digital pages, with a text layer, are never recognised automatically, figures and
/// screenshots on them included; `OcrParams::force` recognises a whole page on request.
/// `invisible`: the boxes and text of glyphs drawn in render mode 3.
static PLANNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Whether [`plan`] runs for each page read (on by default). A host with no recogniser turns it
/// off: the plan is never used, and a page of many images walks them all against each other.
pub fn set_planning(enabled: bool) {
    PLANNING.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// Whether [`plan`] runs for each page read ([`set_planning`]).
pub fn planning() -> bool {
    PLANNING.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn plan(size: Size, text: &TextPage, images: &[Rect], invisible: &[(Rect, &str)]) -> Vec<OcrRegion> {
    let page = Rect::new(0.0, 0.0, size.w, size.h);
    // Merge overlapping image placements (a picture drawn as strips, a mask under an image).
    let mut rects: Vec<Rect> = Vec::new();
    for r in images.iter().map(|r| r.intersect(&page)).filter(|r| !r.is_empty()) {
        let mut r = r;
        while let Some(i) = rects.iter().position(|o| o.intersects(&r.inflate(1.0, 1.0))) {
            r = r.union(&rects.remove(i));
        }
        rects.push(r);
    }
    let image_area: f32 = rects.iter().map(|r| r.area()).sum();
    if image_area <= SCAN_IMAGE_COVER * page.area().max(1.0) {
        return Vec::new();
    }
    // The page's own glyphs over its images (invisible ones count too: an OCR layer is text).
    let in_images = |g: &Rect| rects.iter().map(|r| g.intersect(r).area()).sum::<f32>();
    let own: f32 = text.chars.iter().filter(|c| usable(c)).map(|c| in_images(&c.quad.bbox())).sum();
    let beside = text.chars.iter().filter(|c| usable(c) && !rects.iter().any(|r| r.contains(c.quad.bbox().center()))).count();
    let (mut words, mut broken) = (0, 0);
    for (_, t) in invisible.iter().filter(|(g, _)| rects.iter().any(|r| r.contains(g.center()))) {
        if !t.chars().all(readable) {
            broken += 1;
        } else if t.chars().any(char::is_alphanumeric) {
            words += 1;
        }
    }
    let layered = words >= LAYER_MIN_GLYPHS && words > broken;
    if layered || beside >= TEXT_BESIDE_IMAGES || own >= SCAN_MAX_TEXT * image_area {
        return Vec::new();
    }
    vec![OcrRegion { rect: page, whole_page: true }]
}

fn iou(a: &Rect, b: &Rect) -> f32 {
    let i = a.intersect(b).area();
    if i <= 0.0 { 0.0 } else { i / (a.area() + b.area() - i) }
}

/// Split a quad into `n` equal parts along its reading direction.
fn split(q: &Quad, n: usize) -> Vec<Quad> {
    let [tl, tr, br, bl] = q.points;
    let lerp = |a: Point, b: Point, t: f32| Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
    (0..n.max(1))
        .map(|i| {
            let (t0, t1) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
            Quad { points: [lerp(tl, tr, t0), lerp(tl, tr, t1), lerp(bl, br, t1), lerp(bl, br, t0)] }
        })
        .collect()
}

impl TextPage {
    /// Build a text layer from OCR lines alone.
    pub fn from_ocr(page: usize, size: Size, ocr: &OcrPage) -> TextPage {
        TextPage::empty(page, size).with_ocr(ocr)
    }

    /// This page's text with OCR words joined in:
    /// - OCR words that overlap the page's own words (IoU > 0.5) or whose middle falls on one
    ///   of its glyphs are dropped, so live text over an image isn't doubled; spaces, broken
    ///   glyphs (U+FFFD, private-use: a layer without a usable ToUnicode map) and words mostly
    ///   made of them don't count, as they are no text the words would double;
    /// - each OCR block goes into reading order where it sits: before the first native line
    ///   that starts below its top and overlaps it horizontally (else the first line below it,
    ///   else the end).
    pub fn with_ocr(&self, ocr: &OcrPage) -> TextPage {
        let native_words: Vec<Rect> = self.words.iter().filter(|w| readable_word(&self.chars[w.chars.clone()])).map(|w| w.bbox).collect();
        let glyphs: Vec<Rect> = self.chars.iter().filter(|c| usable(c)).map(|c| c.quad.bbox()).collect();
        let lines: Vec<OcrLine> = ocr
            .lines
            .iter()
            .map(|l| OcrLine {
                words: l
                    .words
                    .iter()
                    .filter(|w| !w.text.trim().is_empty())
                    .filter(|w| {
                        let b = w.quad.bbox();
                        let c = b.center();
                        !native_words.iter().any(|n| iou(n, &b) > 0.5) && !glyphs.iter().any(|g| g.contains(c))
                    })
                    .cloned()
                    .collect(),
                ..l.clone()
            })
            .filter(|l| !l.words.is_empty())
            .collect();
        if lines.is_empty() {
            return self.clone();
        }
        // Where each block goes: an index into the native lines (len = after the last).
        let mut blocks: Vec<(u32, Rect, usize)> = Vec::new();
        for l in &lines {
            match blocks.iter_mut().find(|(b, ..)| *b == l.block) {
                Some((_, r, _)) => *r = r.union(&l.bbox()),
                None => blocks.push((l.block, l.bbox(), 0)),
            }
        }
        for (_, r, at) in &mut blocks {
            // Prefer a line in the same column; else any line below; else the end.
            *at = self
                .lines
                .iter()
                .position(|n| n.bbox.y0 >= r.y0 - 1.0 && n.bbox.x0 < r.x1 && n.bbox.x1 > r.x0)
                .or_else(|| self.lines.iter().position(|n| n.bbox.y0 >= r.y0 - 1.0))
                .unwrap_or(self.lines.len());
        }
        let anchor = |l: &OcrLine| blocks.iter().find(|(b, ..)| *b == l.block).map_or(self.lines.len(), |b| b.2);
        let mut tp = TextPage::empty(self.page, self.size);
        tp.styles = self.styles.clone();
        for i in 0..=self.lines.len() {
            for l in lines.iter().filter(|l| anchor(l) == i) {
                tp.push_ocr_line(l);
            }
            if let Some(n) = self.lines.get(i) {
                tp.push_line_from(self, n);
            }
        }
        tp.source = if self.chars.is_empty() { TextSource::Ocr } else { TextSource::Mixed };
        tp.truncated = self.truncated;
        tp
    }

    fn push_line_from(&mut self, src: &TextPage, line: &TextLine) {
        let (c0, w0) = (self.chars.len(), self.words.len());
        self.chars.extend_from_slice(&src.chars[line.chars.clone()]);
        let shift = c0 as isize - line.chars.start as isize;
        let at = |i: usize| (i as isize + shift) as usize;
        self.words.extend(src.words[line.words.clone()].iter().map(|w| TextWord { chars: at(w.chars.start)..at(w.chars.end), bbox: w.bbox }));
        self.lines.push(TextLine { chars: c0..self.chars.len(), words: w0..self.words.len(), ..line.clone() });
    }

    fn push_ocr_line(&mut self, l: &OcrLine) {
        let (c0, w0) = (self.chars.len(), self.words.len());
        let mut bbox = Rect::EMPTY;
        let mut prev: Option<&OcrWord> = None;
        for w in &l.words {
            let size = {
                let [tl, _, _, bl] = w.quad.points;
                ((tl.x - bl.x).powi(2) + (tl.y - bl.y).powi(2)).sqrt().max(1.0) / 1.1
            };
            if let Some(p) = prev
                && needs_space(&p.text, &w.text)
            {
                let [_, ptr, pbr, _] = p.quad.points;
                let [wtl, _, _, wbl] = w.quad.points;
                self.chars.push(TextChar { c: ' ', quad: Quad { points: [ptr, wtl, wbl, pbr] }, size, synthetic: true, style: 0 });
            }
            let chars: Vec<char> = w.text.chars().filter(|c| !c.is_whitespace()).collect();
            let start = self.chars.len();
            for (c, q) in chars.iter().zip(split(&w.quad, chars.len())) {
                self.chars.push(TextChar { c: *c, quad: q, size, synthetic: false, style: 0 });
            }
            let wb = w.quad.bbox();
            bbox = bbox.union(&wb);
            self.words.push(TextWord { chars: start..self.chars.len(), bbox: wb });
            prev = Some(w);
        }
        self.lines.push(TextLine { chars: c0..self.chars.len(), words: w0..self.words.len(), bbox, rtl: l.rtl, hyphenated: l.hyphenated, ocr: true });
    }
}
