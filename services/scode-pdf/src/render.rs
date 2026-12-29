//! `render`: one page or one tile as straight RGBA8, inline or in a sealed memfd.

use std::time::Instant;

use reader_core::Document;
use reader_core::geom::PixelRect;
use reader_core::render::{Bitmap, PageTheme, RenderRequest};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::child::Answer;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::memory::Guard;
use crate::open::page_param;
use crate::tiles::{PageSize, page_pixels};

/// Largest scale a render accepts (reader-core's own ceiling).
pub const MAX_SCALE: f64 = 64.0;
/// A tile's longest side.
pub const MAX_TILE_SIDE: u32 = 512;
/// Most pixel bytes one reply carries (the host's payload cap is 256 MiB; a whole page above
/// this is asked for as tiles). reader-core would render up to 1 GiB, which no reply can hold.
pub const MAX_RENDER_BYTES: u64 = 128 << 20;

/// `render` params.
#[derive(Deserialize, Debug)]
pub struct RenderParams {
    /// Page index (0-based).
    pub page: usize,
    /// Device pixels per point.
    pub scale: f64,
    /// The pixels to draw, in the page's device-pixel grid; `null` for the whole page.
    #[serde(default)]
    pub tile: Option<TileParams>,
    /// Answer through a sealed memfd instead of the inline payload.
    #[serde(default)]
    pub shm: bool,
}

/// `tile: { x, y, w, h }` in device pixels.
#[derive(Deserialize, Serialize, Debug, Clone, Copy)]
pub struct TileParams {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width (`1..=512`).
    pub w: u32,
    /// Height (`1..=512`).
    pub h: u32,
}

impl From<TileParams> for PixelRect {
    fn from(t: TileParams) -> Self {
        PixelRect::new(t.x, t.y, t.w, t.h)
    }
}

/// Parses and validates the scale before anything is rendered.
pub fn checked_scale(scale: f64) -> ScodeResult<f32> {
    if !scale.is_finite() || scale <= 0.0 || scale > MAX_SCALE {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("scale must be a finite number in (0, {MAX_SCALE}], got {scale}"),
        ));
    }
    Ok(scale as f32)
}

/// Clamps a tile to the page's pixel grid; a tile that starts outside the page is an error.
pub fn checked_tile(
    tile: TileParams,
    size: reader_core::Size,
    scale: f32,
) -> ScodeResult<PixelRect> {
    if tile.w == 0 || tile.h == 0 || tile.w > MAX_TILE_SIDE || tile.h > MAX_TILE_SIDE {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!(
                "tile must be 1..={MAX_TILE_SIDE} px a side, got {}x{}",
                tile.w, tile.h
            ),
        ));
    }
    let (fw, fh) = page_pixels(
        PageSize {
            w: size.w,
            h: size.h,
        },
        scale,
    );
    let region = PixelRect::from(tile);
    let clamped = RenderRequest {
        scale,
        region: Some(region),
        ..RenderRequest::page(0, scale)
    }
    .resolved_region(size);
    if clamped.w == 0 || clamped.h == 0 || tile.x >= fw || tile.y >= fh {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!(
                "tile {}x{} at ({}, {}) lies outside the page ({}x{} px)",
                tile.w, tile.h, tile.x, tile.y, fw, fh
            ),
        ));
    }
    Ok(clamped)
}

/// Renders `params` into a straight-RGBA8 bitmap and builds the reply.
pub fn render(
    doc: &Document,
    params: RenderParams,
    slot: u64,
    guard: Guard,
) -> ScodeResult<Answer> {
    let started = Instant::now();
    let page = page_param(&json!({ "page": params.page }), doc.page_count())?;
    let scale = checked_scale(params.scale)?;
    let size = doc.page_size(page).map_err(crate::service::reader_error)?;
    let tile = match params.tile {
        Some(tile) => Some(checked_tile(tile, size, scale)?),
        None => None,
    };
    let mut request = RenderRequest {
        theme: PageTheme::Original,
        background: PageTheme::Original.paper(),
        ..RenderRequest::page(page, scale)
    };
    if let Some(region) = tile {
        request = request.region(region);
    }
    let region = request.resolved_region(size);
    let bytes = u64::from(region.w) * u64::from(region.h) * 4;
    if bytes > MAX_RENDER_BYTES {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!(
                "a whole-page render of {}x{} px is {} MiB, over the {} MiB a reply carries; ask for tiles",
                region.w,
                region.h,
                bytes >> 20,
                MAX_RENDER_BYTES >> 20
            ),
        ));
    }
    let bitmap: Bitmap = guard.run(reader_core::memtag::Tag::Render, |token| {
        doc.render(&request, token)
    })?;
    let (w, h) = (bitmap.width, bitmap.height);
    let pixels = bitmap.data.len() as u64;
    if w == 0 || h == 0 || pixels != u64::from(w) * u64::from(h) * 4 {
        return Err(ScodeError::internal(format!(
            "render returned {w}x{h} with {pixels} bytes"
        )));
    }
    let result = json!({
        "page": page,
        "w": w,
        "h": h,
        "scale": params.scale,
        "tile": tile.map(|t| json!({ "x": t.x, "y": t.y, "w": t.w, "h": t.h })),
        "truncated": bitmap.truncated,
        "provisional": bitmap.provisional,
        "ms": json!(started.elapsed().as_secs_f64() * 1000.0),
    });
    if params.shm {
        scode_service::child::shm_answer(slot, result, w, h, bitmap.data)
    } else {
        let mut answer = Answer::inline(w, h, bitmap.data);
        answer.result = result;
        Ok(answer)
    }
}

/// Whether every pixel of a straight-RGBA8 buffer is opaque (the page background contract).
#[must_use]
pub fn fully_opaque(data: &[u8]) -> bool {
    data.as_chunks::<4>().0.iter().all(|px| px[3] == 255)
}

/// The reply's `scale` and `tile` as sent, for logs.
#[must_use]
pub fn describe(params: &RenderParams) -> Value {
    json!({ "page": params.page, "scale": params.scale, "tile": params.tile })
}
