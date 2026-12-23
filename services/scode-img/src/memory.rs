use scode_proto::{ErrorCode, ScodeError, ScodeResult};

/// Largest header read from fd 0.
pub const HEADER_MAX: usize = 64 * 1024;
/// Decoded RGBA8 ceiling in bytes.
pub const DECODE_CAP: u64 = 512 << 20;
/// Pixel count above which `tileMode` is set.
pub const TILE_MODE_PIXELS: u64 = 4_000_000;
/// Side of a tile in device pixels.
pub const TILE: u32 = 512;
/// Largest overview long edge the host may ask for.
pub const MAX_EDGE_LIMIT: u32 = 4096;
/// Default overview long edge.
pub const MAX_EDGE_DEFAULT: u32 = 2048;

/// `w * h * 4` in checked u64 math.
#[must_use]
pub fn decoded_bytes(width: u32, height: u32) -> Option<u64> {
    u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(4))
}

/// The `E_UNSUPPORTED` for anything over `DECODE_CAP`.
#[must_use]
pub fn cap_error(what: &str) -> ScodeError {
    ScodeError::new(
        ErrorCode::Unsupported,
        format!("{what} exceeds 512 MiB decode cap"),
    )
    .with_detail(format!("decodeCap:{DECODE_CAP}"))
}

/// `w * h * 4` when within `DECODE_CAP`, else the cap error.
pub fn check_cap(width: u32, height: u32) -> ScodeResult<u64> {
    match decoded_bytes(width, height) {
        Some(bytes) if bytes <= DECODE_CAP => Ok(bytes),
        _ => Err(cap_error("image")),
    }
}

/// `png::Limits` for the streaming path.
#[must_use]
pub fn png_limits() -> png::Limits {
    png::Limits {
        bytes: DECODE_CAP as usize,
    }
}

/// Live allocation watchdog over `memtag`'s thread-local counter.
#[derive(Clone, Copy, Debug)]
pub struct Watchdog {
    cap: u64,
}

impl Watchdog {
    // why: `memtag::watched_high` is thread-local, so every decode must run on the thread that called `start`.
    /// Starts watching this thread's net allocations.
    #[must_use]
    pub fn start() -> Self {
        memtag::watch();
        Self { cap: DECODE_CAP }
    }

    /// Highest net bytes this thread has held since `start`.
    #[must_use]
    pub fn high(&self) -> u64 {
        u64::try_from(memtag::watched_high()).unwrap_or(0)
    }

    /// `E_UNSUPPORTED` once `high` is past the cap.
    pub fn check(&self) -> ScodeResult<()> {
        if self.high() > self.cap {
            Err(cap_error("live allocation"))
                .map_err(|e: ScodeError| e.with_detail(format!("watchedHigh:{}", self.high())))
        } else {
            Ok(())
        }
    }
}

/// `memtag`'s formatted live/peak report.
#[must_use]
pub fn memtag_report() -> String {
    memtag::report()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_arithmetic_is_checked() {
        assert_eq!(decoded_bytes(10_000, 10_000), Some(400_000_000));
        assert_eq!(decoded_bytes(u32::MAX, u32::MAX), None);
        assert!(check_cap(10_000, 10_000).is_ok());
        let error = check_cap(20_000, 20_000).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "image exceeds 512 MiB decode cap");
        assert_eq!(decoded_bytes(20_000, 20_000), Some(1_600_000_000));
        assert_eq!(DECODE_CAP, 536_870_912);
    }

    #[test]
    fn watchdog_tracks_net_allocation() {
        let watchdog = Watchdog::start();
        let held = vec![0u8; 8 << 20];
        watchdog.check().unwrap();
        drop(held);
        assert!(watchdog.high() >= 8 << 20);
    }
}
