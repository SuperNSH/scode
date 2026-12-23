use scode_proto::{ErrorCode, ScodeError, ScodeResult};

pub const HEADER_MAX: usize = 64 * 1024;
pub const DECODE_CAP: u64 = 512 << 20;
pub const TILE_MODE_PIXELS: u64 = 4_000_000;
pub const TILE: u32 = 512;
pub const MAX_EDGE_LIMIT: u32 = 4096;
pub const MAX_EDGE_DEFAULT: u32 = 2048;

#[must_use]
pub fn decoded_bytes(width: u32, height: u32) -> Option<u64> {
    u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(4))
}

#[must_use]
pub fn cap_error(what: &str) -> ScodeError {
    ScodeError::new(
        ErrorCode::Unsupported,
        format!("{what} exceeds 512 MiB decode cap"),
    )
    .with_detail(format!("decodeCap:{DECODE_CAP}"))
}

pub fn check_cap(width: u32, height: u32) -> ScodeResult<u64> {
    match decoded_bytes(width, height) {
        Some(bytes) if bytes <= DECODE_CAP => Ok(bytes),
        _ => Err(cap_error("image")),
    }
}

#[must_use]
pub fn png_limits() -> png::Limits {
    png::Limits {
        bytes: DECODE_CAP as usize,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Watchdog {
    cap: u64,
}

impl Watchdog {
    // why: `memtag::watched_high` is thread-local, so every decode must run on the thread that called `start`.
    #[must_use]
    pub fn start() -> Self {
        memtag::watch();
        Self { cap: DECODE_CAP }
    }

    #[must_use]
    pub fn high(&self) -> u64 {
        u64::try_from(memtag::watched_high()).unwrap_or(0)
    }

    pub fn check(&self) -> ScodeResult<()> {
        if self.high() > self.cap {
            Err(cap_error("live allocation"))
                .map_err(|e: ScodeError| e.with_detail(format!("watchedHigh:{}", self.high())))
        } else {
            Ok(())
        }
    }
}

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
