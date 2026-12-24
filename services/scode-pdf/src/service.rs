//! The dispatch: one document, answered by the worker thread; `cancel` by the main thread.

use reader_core::Document;
use reader_core::memtag::Tag;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::child::{Answer, CancelHook, Dispatch};
use scode_service::ipc::{Op, Request};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::export::{self, ExportSession};
use crate::memory::Guard;
use crate::open::{self, OutlineParams};
use crate::render::{self, RenderParams};
use crate::search::{self, SearchSession};
use crate::text::{self, SelectParams, TextParams};

/// The service's state. Never caches pixels: a render's bitmap goes into its reply and nowhere else.
#[derive(Default)]
pub struct PdfService {
    /// Cancel registry of the child loop, handed over before the first request.
    pub hook: CancelHook,
    /// The open document.
    pub doc: Option<Document>,
    /// Next sealed-memfd slot number.
    pub slot: u64,
    /// The last search, for `find { cursor }`.
    pub search: Option<SearchSession>,
    /// The last export, for `export { cursor }`.
    pub export: Option<ExportSession>,
    /// The generation of the last request seen.
    pub generation: u32,
}

impl PdfService {
    /// A service with nothing open.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The open document (a cheap clone of its handle).
    fn document(&self) -> ScodeResult<Document> {
        self.doc
            .clone()
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "no document is open"))
    }

    fn open(&mut self, params: open::OpenParams, guard: Guard) -> ScodeResult<Answer> {
        let file = scode_service::child::document()?;
        let opened = open::open(file, params, guard)?;
        self.doc = opened.document;
        self.search = None;
        self.export = None;
        Ok(Answer::from(opened.result))
    }

    fn close(&mut self) -> ScodeResult<Answer> {
        self.doc = None;
        self.search = None;
        self.export = None;
        crate::memory::release_caches();
        Ok(Answer::from(json!({ "closed": true })))
    }

    fn render(&mut self, params: RenderParams, guard: Guard) -> ScodeResult<Answer> {
        let slot = self.slot;
        self.slot += 1;
        let doc = self.document()?;
        render::render(&doc, params, slot, guard)
    }
}

impl Dispatch for PdfService {
    fn set_cancel_hook(&mut self, hook: CancelHook) {
        self.hook = hook;
    }

    fn call(&mut self, request: &Request) -> ScodeResult<Answer> {
        self.generation = request.generation;
        let _tag = reader_core::memtag::scope(Tag::Other);
        let params = &request.params;
        let guard = Guard::new(self.hook.clone(), request.generation, self.doc.clone());
        match &request.op {
            Op::Open => self.open(parse("open", params)?, guard),
            Op::Close => self.close(),
            Op::Render => self.render(parse("render", params)?, guard),
            Op::Text => {
                let p: TextParams = parse("text", params)?;
                let _tag = reader_core::memtag::scope(Tag::Text);
                text::text(&self.document()?, p, guard).map(Answer::from)
            }
            Op::Find => {
                let p: search::FindParams = parse("find", params)?;
                let doc = self.document()?;
                search::find(&doc, p, &mut self.search, guard).map(Answer::from)
            }
            Op::Outline => {
                let p: OutlineParams = parse("outline", params)?;
                let doc = self.document()?;
                Ok(Answer::from(open::outline_page(
                    &doc.outline(),
                    p.offset.unwrap_or(0),
                    p.limit.unwrap_or(open::OUTLINE_PAGE),
                )))
            }
            Op::Export => {
                let p: export::ExportParams = parse("export", params)?;
                let doc = self.document()?;
                export::export(&doc, p, &mut self.export, guard).map(Answer::from)
            }
            Op::Status => Ok(Answer::from(crate::memory::status(
                self.doc.as_ref().map(Document::page_count),
                self.generation,
            ))),
            Op::Custom(name) if name == "select" => {
                let p: SelectParams = parse("select", params)?;
                let _tag = reader_core::memtag::scope(Tag::Text);
                text::select(&self.document()?, p, guard).map(Answer::from)
            }
            Op::Custom(name) => Err(ScodeError::new(
                ErrorCode::Parse,
                format!("unknown operation {name:?}"),
            )),
            Op::Cancel | Op::List | Op::Extract => Err(ScodeError::new(
                ErrorCode::Unsupported,
                format!("{:?} is not a scode-pdf operation", request.op),
            )),
        }
    }
}

fn parse<T: DeserializeOwned>(op: &str, params: &Value) -> ScodeResult<T> {
    serde_json::from_value::<T>(params.clone())
        .map_err(|error| ScodeError::new(ErrorCode::Parse, format!("{op} params: {error}")))
}

/// Maps a reader-core error onto the wire: `Cancelled` stays `E_CANCELLED`, I/O is `E_IO`,
/// `Encrypted` (a password missing or wrong) is `E_PERMISSION`, everything else is `E_PARSE`
/// carrying the engine's code and message.
pub fn reader_error(error: reader_core::Error) -> ScodeError {
    let detail = format!("{}: {}", error.code(), error.message);
    match error.kind {
        reader_core::ErrorKind::Cancelled => {
            ScodeError::new(ErrorCode::Cancelled, error.message).with_detail(detail)
        }
        reader_core::ErrorKind::Io => {
            ScodeError::new(ErrorCode::Io, error.message).with_detail(detail)
        }
        reader_core::ErrorKind::Unsupported => {
            ScodeError::new(ErrorCode::Unsupported, error.message).with_detail(detail)
        }
        reader_core::ErrorKind::Encrypted => {
            ScodeError::new(ErrorCode::Permission, error.message).with_detail(detail)
        }
        _ => ScodeError::new(ErrorCode::Parse, error.message).with_detail(detail),
    }
}

/// Page sizes as `[{ w, h }]` in points.
#[must_use]
pub fn page_sizes(sizes: &[reader_core::Size]) -> Vec<Value> {
    sizes
        .iter()
        .map(|s| json!({ "w": s.w, "h": s.h }))
        .collect()
}
