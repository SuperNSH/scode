//! Whole-page or tiles: which one the host asks for, and the tile plan for a viewport.
//!
//! Rule (`docs/ARCHITECTURE-EXTENSIONS.md` §5.3): a page whose whole-page bitmap at `scale` is
//! at most [`WHOLE_PAGE_MAX_PX`] pixels renders in one piece; a larger one is asked for as
//! [`TILE`]×[`TILE`] device-pixel tiles covering strictly the visible viewport. The plan is
//! pure arithmetic, so it is unit-tested here; the service never caches a tile.

use reader_core::geom::PixelRect;

/// Edge of a tile in device pixels.
pub const TILE: u32 = 512;
/// Largest whole-page bitmap (in pixels) the host asks for in one render.
pub const WHOLE_PAGE_MAX_PX: u64 = 2_000_000;

/// A page's size in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageSize {
    /// Width in points.
    pub w: f32,
    /// Height in points.
    pub h: f32,
}

/// The whole-page bitmap's pixel size at `scale` (`ceil(w·scale)` × `ceil(h·scale)`), at least 1×1.
#[must_use]
pub fn page_pixels(size: PageSize, scale: f32) -> (u32, u32) {
    let dim = |points: f32| -> u32 {
        if points.is_finite() && points > 0.0 && scale.is_finite() && scale > 0.0 {
            ((points * scale).ceil().max(1.0) as u64).min(u64::from(u32::MAX)) as u32
        } else {
            0
        }
    };
    (dim(size.w), dim(size.h))
}

/// Whether the host should ask for the whole page in one render.
#[must_use]
pub fn whole_page_fits(size: PageSize, scale: f32) -> bool {
    let (w, h) = page_pixels(size, scale);
    u64::from(w) * u64::from(h) <= WHOLE_PAGE_MAX_PX
}

/// Tiles covering exactly `viewport` (page device pixels at `scale`): a [`TILE`]-aligned grid
/// clipped to the viewport and to the page, so there is 0 % overscan and no tile outside the
/// page. Empty for a viewport outside the page or an empty one.
#[must_use]
pub fn plan_tiles(size: PageSize, scale: f32, viewport: PixelRect) -> Vec<PixelRect> {
    let (fw, fh) = page_pixels(size, scale);
    let (vx, vy) = (viewport.x.min(fw), viewport.y.min(fh));
    let vw = viewport.w.min(fw - vx);
    let vh = viewport.h.min(fh - vy);
    if vw == 0 || vh == 0 {
        return Vec::new();
    }
    let x_end = vx + vw;
    let y_end = vy + vh;
    let mut out = Vec::new();
    let mut y = vy / TILE * TILE;
    while y < y_end {
        let mut x = vx / TILE * TILE;
        while x < x_end {
            let tx = x.max(vx);
            let ty = y.max(vy);
            let tw = (x + TILE).min(x_end) - tx;
            let th = (y + TILE).min(y_end) - ty;
            out.push(PixelRect::new(tx, ty, tw, th));
            x += TILE;
        }
        y += TILE;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LETTER: PageSize = PageSize { w: 612.0, h: 792.0 };

    fn tile(x: u32, y: u32, w: u32, h: u32) -> PixelRect {
        PixelRect::new(x, y, w, h)
    }

    #[test]
    fn letter_at_1x_is_one_whole_page() {
        assert_eq!(page_pixels(LETTER, 1.0), (612, 792));
        assert!(whole_page_fits(LETTER, 1.0));
        assert!(whole_page_fits(LETTER, 2.0), "1,938,816 px");
        assert_eq!(page_pixels(LETTER, 3.0), (1836, 2376));
        assert!(!whole_page_fits(LETTER, 3.0), "4,360,416 px");
    }

    #[test]
    fn a_1024x768_viewport_at_3x_is_exactly_2x2_tiles() {
        let tiles = plan_tiles(LETTER, 3.0, tile(0, 0, 1024, 768));
        assert_eq!(
            tiles,
            vec![
                tile(0, 0, 512, 512),
                tile(512, 0, 512, 512),
                tile(0, 512, 512, 256),
                tile(512, 512, 512, 256)
            ]
        );
    }

    #[test]
    fn tiles_are_snapped_clipped_to_the_viewport_and_never_leave_the_page() {
        let tiles = plan_tiles(LETTER, 3.0, tile(100, 2_300, 3_000, 3_000));
        assert_eq!(
            tiles,
            vec![
                tile(100, 2_300, 412, 76),
                tile(512, 2_300, 512, 76),
                tile(1_024, 2_300, 512, 76),
                tile(1_536, 2_300, 300, 76)
            ],
            "four columns: the grid's, clipped left to the viewport and right to the page (1836 px)"
        );
        for t in &tiles {
            assert!(t.w <= TILE && t.h <= TILE);
            assert!(t.x + t.w <= 1_836 && t.y + t.h <= 2_376);
        }
    }

    #[test]
    fn the_plan_covers_exactly_the_viewport_inside_the_page() {
        let viewport = tile(300, 300, 2_000, 2_000);
        let tiles = plan_tiles(LETTER, 3.0, viewport);
        let covered: u64 = tiles.iter().map(|t| u64::from(t.w) * u64::from(t.h)).sum();
        let (vx, vy) = (300u64, 300u64);
        let vw = 2_000u64.min(1_836 - vx);
        let vh = 2_000u64.min(2_376 - vy);
        assert_eq!(covered, vw * vh, "0 % overscan, no gap");
        for t in &tiles {
            assert!(u64::from(t.x) >= vx && u64::from(t.y) >= vy);
            assert!(u64::from(t.x + t.w) <= vx + vw && u64::from(t.y + t.h) <= vy + vh);
        }
    }

    #[test]
    fn a_viewport_outside_the_page_plans_nothing() {
        assert!(plan_tiles(LETTER, 1.0, tile(700, 0, 100, 100)).is_empty());
        assert!(plan_tiles(LETTER, 1.0, tile(0, 0, 0, 100)).is_empty());
        assert!(plan_tiles(PageSize { w: 0.0, h: -1.0 }, 1.0, tile(0, 0, 10, 10)).is_empty());
    }
}
