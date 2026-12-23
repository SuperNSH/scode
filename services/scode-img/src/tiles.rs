use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::memory::TILE;

/// Tile scale: `1`, `0.5` or `0.25` (device pixel snapping is the host's job).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scale {
    /// Native.
    #[serde(rename = "1")]
    S1,
    /// Half.
    #[serde(rename = "0.5")]
    Half,
    /// Quarter.
    #[serde(rename = "0.25")]
    Quarter,
}

impl Scale {
    /// Source pixels per device pixel (1, 2, 4).
    #[must_use]
    pub const fn factor(self) -> u32 {
        match self {
            Self::S1 => 1,
            Self::Half => 2,
            Self::Quarter => 4,
        }
    }

    /// Parses the `scale` field of a `tile` request (default `1`).
    pub fn parse(params: &Value) -> ScodeResult<Self> {
        let Some(value) = params.get("scale") else {
            return Ok(Self::S1);
        };
        if let Some(number) = value.as_f64() {
            return match number {
                1.0 => Ok(Self::S1),
                0.5 => Ok(Self::Half),
                0.25 => Ok(Self::Quarter),
                _ => Err(Self::bad(value)),
            };
        }
        if let Some(text) = value.as_str() {
            return match text {
                "1" => Ok(Self::S1),
                "0.5" => Ok(Self::Half),
                "0.25" => Ok(Self::Quarter),
                _ => Err(Self::bad(value)),
            };
        }
        Err(Self::bad(value))
    }

    fn bad(value: &Value) -> ScodeError {
        ScodeError::new(
            ErrorCode::Parse,
            format!("scale must be 1, 0.5 or 0.25, not {value}"),
        )
    }
}

/// A device-pixel rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    /// Left edge (device pixels).
    pub x: u32,
    /// Top edge (device pixels).
    pub y: u32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

/// A planned tile (device pixels, snapped to the 512 grid, clipped at the image edges).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tile {
    /// Left edge (device pixels).
    pub x: u32,
    /// Top edge (device pixels).
    pub y: u32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

/// Device extent of a `width × height` image at `scale` (`floor(w/k)`, `floor(h/k)`).
#[must_use]
pub fn device_extent(width: u32, height: u32, scale: Scale) -> (u32, u32) {
    (width / scale.factor(), height / scale.factor())
}

/// Tiles of the 512 grid inside the image and intersecting `viewport` (every tile when `None`), row-major.
#[must_use]
pub fn plan_tiles(width: u32, height: u32, scale: Scale, viewport: Option<Rect>) -> Vec<Tile> {
    let (dw, dh) = device_extent(width, height, scale);
    let mut tiles = Vec::new();
    let mut y = 0;
    while y < dh {
        let mut x = 0;
        while x < dw {
            let tile = Tile {
                x,
                y,
                w: (dw - x).min(TILE),
                h: (dh - y).min(TILE),
            };
            if viewport.is_none_or(|v| intersects(v, tile)) {
                tiles.push(tile);
            }
            x += TILE;
        }
        y += TILE;
    }
    tiles
}

fn intersects(v: Rect, t: Tile) -> bool {
    v.x < t.x + t.w && t.x < v.x + v.w && v.y < t.y + t.h && t.y < v.y + v.h
}

/// Clips a requested tile rectangle to the device extent; `None` when nothing is left.
#[must_use]
pub fn clip_to_image(width: u32, height: u32, scale: Scale, request: Rect) -> Option<Rect> {
    let (dw, dh) = device_extent(width, height, scale);
    let x1 = request.x.saturating_add(request.w).min(dw);
    let y1 = request.y.saturating_add(request.h).min(dh);
    let x0 = request.x.min(dw);
    let y0 = request.y.min(dh);
    (x1 > x0 && y1 > y0).then(|| Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(tiles: &[Tile]) -> u64 {
        tiles
            .iter()
            .map(|t| u64::from(t.w) * u64::from(t.h))
            .sum::<u64>()
    }

    #[test]
    fn full_plan_has_zero_overscan_and_clipped_edges() {
        let tiles = plan_tiles(6000, 4000, Scale::S1, None);
        assert_eq!(tiles.len(), 12 * 8);
        assert_eq!(area(&tiles), 6000 * 4000);
        assert_eq!(
            tiles[0],
            Tile {
                x: 0,
                y: 0,
                w: 512,
                h: 512
            }
        );
        assert_eq!(
            tiles[11],
            Tile {
                x: 5632,
                y: 0,
                w: 368,
                h: 512
            }
        );
        assert_eq!(
            tiles[95],
            Tile {
                x: 5632,
                y: 3584,
                w: 368,
                h: 416
            }
        );
        for t in &tiles {
            assert!(t.x + t.w <= 6000 && t.y + t.h <= 4000);
            assert!(t.w <= TILE && t.h <= TILE);
        }
    }

    #[test]
    fn reduced_scales_use_the_device_extent() {
        let half = plan_tiles(6000, 4000, Scale::Half, None);
        assert_eq!(half.len(), 6 * 4);
        assert_eq!(area(&half), 3000 * 2000);
        let quarter = plan_tiles(1001, 513, Scale::Quarter, None);
        assert_eq!(device_extent(1001, 513, Scale::Quarter), (250, 128));
        assert_eq!(
            quarter,
            vec![Tile {
                x: 0,
                y: 0,
                w: 250,
                h: 128
            }]
        );
        assert!(plan_tiles(3, 3, Scale::Quarter, None).is_empty());
    }

    #[test]
    fn viewport_selects_only_intersecting_tiles() {
        let viewport = Rect {
            x: 500,
            y: 1000,
            w: 1024,
            h: 1024,
        };
        let tiles = plan_tiles(6000, 4000, Scale::S1, Some(viewport));
        assert_eq!(tiles.len(), 9);
        let row = |y: u32| {
            tiles
                .iter()
                .filter(|t| t.y == y)
                .map(|t| t.x)
                .collect::<Vec<_>>()
        };
        assert_eq!(row(0), Vec::<u32>::new());
        assert_eq!(row(512), vec![0, 512, 1024]);
        assert_eq!(row(1024), vec![0, 512, 1024]);
        assert_eq!(row(1536), vec![0, 512, 1024]);
        assert_eq!(row(2048), Vec::<u32>::new());
        assert!(tiles.iter().all(|t| intersects(viewport, *t)));
    }

    #[test]
    fn clipping_a_request() {
        let full = Rect {
            x: 5632,
            y: 3584,
            w: 512,
            h: 512,
        };
        assert_eq!(
            clip_to_image(6000, 4000, Scale::S1, full),
            Some(Rect {
                x: 5632,
                y: 3584,
                w: 368,
                h: 416
            })
        );
        let outside = Rect {
            x: 6000,
            y: 0,
            w: 512,
            h: 512,
        };
        assert_eq!(clip_to_image(6000, 4000, Scale::S1, outside), None);
        let far = Rect {
            x: u32::MAX - 1,
            y: 7,
            w: 500,
            h: 500,
        };
        assert_eq!(clip_to_image(6000, 4000, Scale::S1, far), None);
    }

    #[test]
    fn scale_parsing() {
        assert_eq!(Scale::parse(&serde_json::json!({})).unwrap(), Scale::S1);
        assert_eq!(
            Scale::parse(&serde_json::json!({"scale": 0.5})).unwrap(),
            Scale::Half
        );
        assert_eq!(
            Scale::parse(&serde_json::json!({"scale": "0.25"})).unwrap(),
            Scale::Quarter
        );
        assert!(Scale::parse(&serde_json::json!({"scale": 0.3})).is_err());
        assert!(Scale::parse(&serde_json::json!({"scale": 2})).is_err());
    }
}
