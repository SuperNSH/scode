//! The `scode-img` binary: sandbox → `memtag` → `scode_service::child::run` → dispatch (see `scode_img` for the core).
//!
//! `scode-img --sandbox [policy.json]` is the only production form (the supervisor passes the
//! host policy). Without `--sandbox` the binary exits 2 before touching byte 0, and so does a
//! malformed policy; `--no-sandbox` is an explicit test-only opt-out.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
use std::process::ExitCode;

use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::child::{self, Answer, Dispatch};
use scode_service::ipc::{Op, Request};
use scode_service::{LinuxSandbox, PlatformSandbox, SandboxPolicy};
use serde_json::{Value, json};

use scode_img::decode::{self, Decoded};
use scode_img::header::{self, Info};
use scode_img::memory;
use scode_img::tiles::{self, Rect, Scale};

#[global_allocator]
static ALLOC: memtag::Counting = memtag::Counting;

const EXIT_SANDBOX: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let policy = match policy_of(&args) {
        Ok(policy) => policy,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "scode-img: {error}");
            return ExitCode::from(EXIT_SANDBOX);
        }
    };
    if let Some(policy) = &policy
        && let Err(error) = LinuxSandbox.apply(policy)
    {
        let _ = writeln!(std::io::stderr(), "scode-img: {error}");
        return ExitCode::from(EXIT_SANDBOX);
    }
    let file = match child::document() {
        Ok(file) => file,
        Err(error) => {
            eprintln!("scode-img: fd 0 is not a document: {error}");
            return ExitCode::from(child::EXIT_SOCKET);
        }
    };
    child::run(ImgService::new(file))
}

/// `None` only for the explicit `--no-sandbox` opt-out; `--sandbox` without a JSON policy is
/// the empty-rules policy; a policy that does not parse is an error.
fn policy_of(args: &[OsString]) -> ScodeResult<Option<SandboxPolicy>> {
    match child::sandbox_choice(args)? {
        None => Ok(None),
        Some(policy) => {
            let mut policy: SandboxPolicy = match policy {
                None => SandboxPolicy::default(),
                Some(json) => serde_json::from_str(&json).map_err(|error| {
                    ScodeError::new(ErrorCode::Parse, format!("sandbox policy json: {error}"))
                })?,
            };
            policy.font_dirs = Vec::new();
            Ok(Some(policy))
        }
    }
}

struct ImgService {
    file: File,
    info: Option<Info>,
    decoded: Option<Decoded>,
    next_slot: u64,
}

impl ImgService {
    fn new(file: File) -> Self {
        Self {
            file,
            info: None,
            decoded: None,
            next_slot: 0,
        }
    }

    fn info(&self) -> ScodeResult<&Info> {
        self.info.as_ref().ok_or_else(no_document)
    }

    fn open(&mut self) -> ScodeResult<Answer> {
        self.decoded = None;
        self.info = None;
        let bytes = self
            .file
            .metadata()
            .map_err(|error| ScodeError::new(ErrorCode::Io, format!("fstat fd 0: {error}")))?
            .len();
        let head = header::read_head(&self.file)?;
        let info = header::inspect(&head, bytes)?;
        let mut supported = info.format.decodable();
        let mut reason = info.format.undecodable_reason().map(str::to_owned);
        if supported && info.width.is_none() {
            supported = false;
            reason = Some("dimensions not within the first 64 KiB".to_owned());
        }
        let result = json!({
            "width": info.oriented_size().map(|size| size.0),
            "height": info.oriented_size().map(|size| size.1),
            "format": info.format.name(),
            "bytes": info.bytes,
            "orientation": info.orientation,
            "decodedBytes": info.decoded_bytes(),
            "tileMode": info.tile_mode,
            "decodeCap": memory::DECODE_CAP,
            "supported": supported,
            "reason": reason,
        });
        self.info = Some(info);
        Ok(Answer::from(result))
    }

    fn close(&mut self) -> ScodeResult<Answer> {
        self.decoded = None;
        self.info = None;
        Ok(Answer::from(json!({ "closed": true })))
    }

    fn status(&self) -> Answer {
        let (threads, threads_measured) = thread_count();
        Answer::from(json!({
            "memtag": memory::memtag_report(),
            "decoded": self.decoded.is_some(),
            "decodedBytes": self.decoded.as_ref().map(|d| d.rgba.as_raw().len()),
            "threads": threads,
            "threadsMeasured": threads_measured,
        }))
    }

    fn decode(&mut self, params: &Value) -> ScodeResult<Answer> {
        let info = self.info()?.clone();
        if let Some(reason) = info.format.undecodable_reason() {
            return Err(unsupported(format!("{}: {reason}", info.format.name())));
        }
        let (width, height) = info
            .oriented_size()
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "dimensions unknown"))?;
        let max_edge = max_edge(params)?;
        let full_bytes =
            memory::decoded_bytes(width, height).ok_or_else(|| memory::cap_error("image"))?;
        let (factor, exact) = if full_bytes <= memory::DECODE_CAP {
            (1, None)
        } else if info.format.streams() {
            let long = width.max(height);
            let factor = long.div_ceil(max_edge).max(2);
            let scale = f64::from(max_edge) / f64::from(long);
            let fit = (
                ((f64::from(width) * scale).round() as u32).max(1),
                ((f64::from(height) * scale).round() as u32).max(1),
            );
            (factor, Some(fit))
        } else {
            return Err(memory::cap_error("image"));
        };
        self.ensure_decoded(factor)?;
        let decoded = self
            .decoded
            .as_ref()
            .ok_or_else(|| ScodeError::internal("decode missing"))?;
        let image = if decoded.factor == 1 {
            decode::fit_to_edge(&decoded.rgba, max_edge)
        } else {
            let reduced_long = decoded.rgba.width().max(decoded.rgba.height());
            match exact {
                Some((tw, th)) if tw.max(th) != reduced_long => image::imageops::resize(
                    &decoded.rgba,
                    tw,
                    th,
                    image::imageops::FilterType::Triangle,
                ),
                _ => decoded.rgba.clone(),
            }
        };
        let (w, h) = image.dimensions();
        let result = json!({
            "width": w,
            "height": h,
            "sourceWidth": width,
            "sourceHeight": height,
            "maxEdge": max_edge,
            "scale": if factor == 1 { 1.0 } else { 1.0 / f64::from(factor) },
            "reduced": factor > 1,
        });
        self.pixels(shm(params), result, image)
    }

    fn tile(&mut self, params: &Value) -> ScodeResult<Answer> {
        let info = self.info()?.clone();
        if let Some(reason) = info.format.undecodable_reason() {
            return Err(unsupported(format!("{}: {reason}", info.format.name())));
        }
        let (width, height) = info
            .oriented_size()
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "dimensions unknown"))?;
        let scale = Scale::parse(params)?;
        let request = tile_rect(params)?;
        let Some(rect) = tiles::clip_to_image(width, height, scale, request) else {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!(
                    "tile outside image: {}x{} at {},{}",
                    request.w, request.h, request.x, request.y
                ),
            ));
        };
        let factor = scale.factor();
        self.ensure_decoded(factor)?;
        let decoded = self
            .decoded
            .as_ref()
            .ok_or_else(|| ScodeError::internal("decode missing"))?;
        let tile = decode::crop_tile(decoded, rect.x, rect.y, rect.w, rect.h, factor).ok_or_else(
            || {
                ScodeError::new(
                    ErrorCode::Parse,
                    format!(
                        "tile outside image: {},{} {}x{}",
                        rect.x, rect.y, rect.w, rect.h
                    ),
                )
            },
        )?;
        let (scaled_width, scaled_height) = tiles::device_extent(width, height, scale);
        let result = json!({
            "x": rect.x,
            "y": rect.y,
            "w": rect.w,
            "h": rect.h,
            "scale": scale,
            "scaledWidth": scaled_width,
            "scaledHeight": scaled_height,
        });
        self.pixels(shm(params), result, tile)
    }

    fn plan(&self, params: &Value) -> ScodeResult<Answer> {
        let info = self.info()?;
        let (width, height) = info
            .oriented_size()
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "dimensions unknown"))?;
        let scale = Scale::parse(params)?;
        let viewport = match params.get("viewport") {
            None | Some(Value::Null) => None,
            Some(value) => Some(serde_json::from_value::<Rect>(value.clone()).map_err(
                |error| ScodeError::new(ErrorCode::Parse, format!("viewport: {error}")),
            )?),
        };
        let plan = tiles::plan(width, height, scale, viewport);
        let (scaled_width, scaled_height) = tiles::device_extent(width, height, scale);
        Ok(Answer::from(json!({
            "tiles": plan.tiles,
            "truncated": plan.truncated,
            "scale": scale,
            "scaledWidth": scaled_width,
            "scaledHeight": scaled_height,
        })))
    }

    fn ensure_decoded(&mut self, factor: u32) -> ScodeResult<()> {
        let info = self.info()?.clone();
        let (width, height) = info
            .oriented_size()
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "dimensions unknown"))?;
        let full_fits =
            memory::decoded_bytes(width, height).is_some_and(|bytes| bytes <= memory::DECODE_CAP);
        let want = if full_fits { 1 } else { factor };
        if self.decoded.as_ref().is_some_and(|d| d.factor == want) {
            return Ok(());
        }
        let decoded = if full_fits {
            decode::full(&self.file, &info)?
        } else if decode::reduced_possible(&info, want) {
            decode::stream_png_reduced(&self.file, &info, want)?
        } else {
            return Err(memory::cap_error("image"));
        };
        self.decoded = Some(decoded);
        Ok(())
    }

    fn pixels(&mut self, shm: bool, result: Value, image: image::RgbaImage) -> ScodeResult<Answer> {
        let (w, h) = image.dimensions();
        let bytes = image.into_raw();
        if shm {
            self.next_slot += 1;
            child::shm_answer(self.next_slot, result, w, h, bytes)
        } else {
            Ok(Answer {
                result,
                pixels: Some(scode_service::ipc::PixelSource::Inline(
                    scode_service::ipc::PixelHeader { w, h },
                )),
                payload: bytes,
                fds: Vec::new(),
            })
        }
    }
}

impl Dispatch for ImgService {
    fn call(&mut self, request: &Request) -> ScodeResult<Answer> {
        match &request.op {
            Op::Open => self.open(),
            Op::Close => self.close(),
            Op::Status => Ok(self.status()),
            // why: `Op` has no `decode`/`tile` variants on this branch and `crates/scode-service` is owned by WS2, so they travel as custom names.
            Op::Custom(name) => match name.as_str() {
                "decode" => self.decode(&request.params),
                "tile" => self.tile(&request.params),
                "tiles" => self.plan(&request.params),
                other => Err(unsupported(format!("unknown op {other:?}"))),
            },
            other => Err(unsupported(format!(
                "op {other:?} is not an image operation"
            ))),
        }
    }
}

fn no_document() -> ScodeError {
    ScodeError::new(ErrorCode::Parse, "no document open")
}

fn unsupported(message: impl Into<String>) -> ScodeError {
    ScodeError::new(ErrorCode::Unsupported, message)
}

fn max_edge(params: &Value) -> ScodeResult<u32> {
    match params.get("maxEdge") {
        None => Ok(memory::MAX_EDGE_DEFAULT),
        Some(value) => value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| (1..=memory::MAX_EDGE_LIMIT).contains(n))
            .ok_or_else(|| {
                ScodeError::new(
                    ErrorCode::Parse,
                    format!(
                        "maxEdge must be 1..={} pixels, not {value}",
                        memory::MAX_EDGE_LIMIT
                    ),
                )
            }),
    }
}

fn shm(params: &Value) -> bool {
    params.get("shm").and_then(Value::as_bool).unwrap_or(false)
}

fn tile_rect(params: &Value) -> ScodeResult<Rect> {
    let number = |key: &str, default: u32, max: u32| -> ScodeResult<u32> {
        match params.get(key) {
            None => Ok(default),
            Some(value) => value
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n <= max)
                .ok_or_else(|| {
                    ScodeError::new(
                        ErrorCode::Parse,
                        format!("{key} must be 0..={max}, not {value}"),
                    )
                }),
        }
    };
    Ok(Rect {
        x: number("x", 0, u32::MAX)?,
        y: number("y", 0, u32::MAX)?,
        w: number("w", memory::TILE, memory::TILE)?.max(1),
        h: number("h", memory::TILE, memory::TILE)?.max(1),
    })
}

// why: the empty Landlock ruleset denies `/proc/self/status`, so the count is only measurable unsandboxed.
fn thread_count() -> (u32, bool) {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return (1, false);
    };
    let threads = status
        .lines()
        .find_map(|line| line.strip_prefix("Threads:"))
        .and_then(|rest| rest.trim().parse().ok());
    match threads {
        Some(threads) => (threads, true),
        None => (1, false),
    }
}
