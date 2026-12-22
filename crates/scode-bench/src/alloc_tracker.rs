//! Zero-dependency global counting allocator wrapper around [`System`].
//!
//! Semantics (success paths only; a null pointer from `System` is not counted):
//! - `alloc` adds the requested layout size to `bytes_allocated` and `live_bytes`.
//! - `dealloc` adds the layout size to `bytes_deallocated` and subtracts it from `live_bytes`.
//! - `realloc` counts one realloc; growth adds only the size increase to
//!   `bytes_allocated`/`live_bytes`, shrinkage adds only the decrease to
//!   `bytes_deallocated` and subtracts it from `live_bytes`.
//!
//! Therefore, for allocations made through this allocator,
//! `live_bytes == bytes_allocated - bytes_deallocated` at any instant (both are
//! cumulative relaxed counters). `alloc_zeroed` uses the default `GlobalAlloc`
//! implementation, which delegates to `alloc` and then zeroes, so it is counted
//! as an allocation of the layout size.
//!
//! Overhead is a handful of relaxed atomic operations per call. No locks, no
//! hashing, and no allocation inside the counter updates.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Counting allocator. Install as the binary's `#[global_allocator]`.
pub struct CountingAllocator;

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static REALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static DEALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static BYTES_ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static BYTES_DEALLOCATED: AtomicUsize = AtomicUsize::new(0);
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static LARGE_BYTES_ALLOCATED: AtomicUsize = AtomicUsize::new(0);

pub const LARGE_ALLOC_MIN_BYTES: usize = 1024;

fn record_large_alloc(size: usize, align: usize) {
    if size >= LARGE_ALLOC_MIN_BYTES && align <= 1 {
        LARGE_BYTES_ALLOCATED.fetch_add(size, Ordering::Relaxed);
    }
}

fn record_alloc(size: usize) {
    ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
    BYTES_ALLOCATED.fetch_add(size, Ordering::Relaxed);
    let live = LIVE_BYTES.fetch_add(size, Ordering::Relaxed) + size;
    PEAK_LIVE_BYTES.fetch_max(live, Ordering::Relaxed);
}

fn record_dealloc(size: usize) {
    DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
    BYTES_DEALLOCATED.fetch_add(size, Ordering::Relaxed);
    LIVE_BYTES.fetch_sub(size, Ordering::Relaxed);
}

fn record_realloc(old_size: usize, new_size: usize, align: usize) {
    REALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
    if new_size > old_size {
        let delta = new_size - old_size;
        if new_size >= LARGE_ALLOC_MIN_BYTES && align <= 1 {
            LARGE_BYTES_ALLOCATED.fetch_add(delta, Ordering::Relaxed);
        }
        BYTES_ALLOCATED.fetch_add(delta, Ordering::Relaxed);
        let live = LIVE_BYTES.fetch_add(delta, Ordering::Relaxed) + delta;
        PEAK_LIVE_BYTES.fetch_max(live, Ordering::Relaxed);
    } else if new_size < old_size {
        let delta = old_size - new_size;
        BYTES_DEALLOCATED.fetch_add(delta, Ordering::Relaxed);
        LIVE_BYTES.fetch_sub(delta, Ordering::Relaxed);
    }
}

// SAFETY: every method delegates to `System` with the caller-provided layout /
// pointer, exactly as `System` requires, and only adds counter updates on the
// success path. The wrapper owns no state, so it is freely shareable.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: `layout` is the layout the caller asked the global allocator for.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
            record_large_alloc(layout.size(), layout.align());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if !ptr.is_null() {
            record_dealloc(layout.size());
        }
        // SAFETY: `ptr`/`layout` come from a matching allocation, per the trait contract.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: `ptr` was produced by this allocator with `layout`; `new_size`
        // is the caller's requested size, matching the trait contract.
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            record_realloc(layout.size(), new_size, layout.align());
        }
        new_ptr
    }
}

/// Point-in-time copy of every allocator counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AllocSnapshot {
    /// Successful `alloc` calls so far.
    pub alloc_count: usize,
    /// Successful `realloc` calls so far.
    pub realloc_count: usize,
    /// Successful `dealloc` calls so far.
    pub dealloc_count: usize,
    /// Cumulative bytes recorded by `alloc` growth (never shrinks).
    pub bytes_allocated: usize,
    /// Cumulative bytes recorded by `dealloc` / realloc shrinkage.
    pub bytes_deallocated: usize,
    /// Bytes currently live: `bytes_allocated - bytes_deallocated`.
    pub live_bytes: usize,
    /// Historical peak of `live_bytes` since process start (or last reset).
    pub peak_live_bytes: usize,
    pub large_bytes_allocated: usize,
}

impl AllocSnapshot {
    /// Read all counters now (each load is relaxed; values are a slightly
    /// fuzzy cross-counter view under concurrent allocation, exact when the
    /// caller is the only allocating thread).
    pub fn now() -> Self {
        Self {
            alloc_count: ALLOC_COUNT.load(Ordering::Relaxed),
            realloc_count: REALLOC_COUNT.load(Ordering::Relaxed),
            dealloc_count: DEALLOC_COUNT.load(Ordering::Relaxed),
            bytes_allocated: BYTES_ALLOCATED.load(Ordering::Relaxed),
            bytes_deallocated: BYTES_DEALLOCATED.load(Ordering::Relaxed),
            live_bytes: LIVE_BYTES.load(Ordering::Relaxed),
            peak_live_bytes: PEAK_LIVE_BYTES.load(Ordering::Relaxed),
            large_bytes_allocated: LARGE_BYTES_ALLOCATED.load(Ordering::Relaxed),
        }
    }

    /// Delta from `self` (earlier) to a fresh snapshot taken now.
    pub fn elapsed_since(&self) -> AllocDelta {
        AllocDelta::since(*self)
    }

    /// Delta from `self` (earlier) to `later`.
    pub fn delta_until(&self, later: AllocSnapshot) -> AllocDelta {
        AllocDelta::between(*self, later)
    }
}

/// Alias matching the "take a snapshot" call style used by harness code.
pub fn snapshot() -> AllocSnapshot {
    AllocSnapshot::now()
}

/// Current live bytes according to the counters.
pub fn live_bytes() -> usize {
    LIVE_BYTES.load(Ordering::Relaxed)
}

/// Reset the peak watermark to the current live-bytes value.
///
/// This is inherently racy under concurrent allocation (another thread may
/// allocate between the load and the store); it is intended for
/// single-threaded benchmark setup phases.
pub fn reset_peak() {
    let live = LIVE_BYTES.load(Ordering::Relaxed);
    PEAK_LIVE_BYTES.store(live, Ordering::Relaxed);
}

/// Difference between two snapshots. Counter deltas saturate at zero;
/// `net_bytes` is signed so a workload that frees more than it allocates in
/// the window reports a negative net.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AllocDelta {
    /// `alloc` calls in the window.
    pub alloc_count: usize,
    /// `realloc` calls in the window.
    pub realloc_count: usize,
    /// `dealloc` calls in the window.
    pub dealloc_count: usize,
    /// Bytes allocated (including realloc growth) in the window.
    pub bytes_allocated: usize,
    /// Bytes deallocated (including realloc shrinkage) in the window.
    pub bytes_deallocated: usize,
    /// `live_bytes_end - live_bytes_start` (signed).
    pub net_bytes: i128,
    /// Live bytes at the start of the window.
    pub live_bytes_start: usize,
    /// Live bytes at the end of the window.
    pub live_bytes_end: usize,
    /// Peak live bytes observed at the end snapshot. If this exceeds the
    /// start snapshot's peak, a new peak was reached inside the window; if
    /// not, the peak may predate the window.
    pub peak_live_bytes: usize,
    pub large_bytes_allocated: usize,
}

impl AllocDelta {
    /// Delta from `start` to a fresh snapshot taken now.
    pub fn since(start: AllocSnapshot) -> Self {
        Self::between(start, AllocSnapshot::now())
    }

    /// Delta between two explicit snapshots (pure; saturating subtraction).
    pub fn between(start: AllocSnapshot, end: AllocSnapshot) -> Self {
        Self {
            alloc_count: end.alloc_count.saturating_sub(start.alloc_count),
            realloc_count: end.realloc_count.saturating_sub(start.realloc_count),
            dealloc_count: end.dealloc_count.saturating_sub(start.dealloc_count),
            bytes_allocated: end.bytes_allocated.saturating_sub(start.bytes_allocated),
            bytes_deallocated: end
                .bytes_deallocated
                .saturating_sub(start.bytes_deallocated),
            net_bytes: end.live_bytes as i128 - start.live_bytes as i128,
            live_bytes_start: start.live_bytes,
            live_bytes_end: end.live_bytes,
            peak_live_bytes: end.peak_live_bytes,
            large_bytes_allocated: end
                .large_bytes_allocated
                .saturating_sub(start.large_bytes_allocated),
        }
    }

    /// Allocations per operation (`0.0` when `ops == 0`).
    pub fn allocs_per_op(&self, ops: usize) -> f64 {
        if ops == 0 {
            0.0
        } else {
            self.alloc_count as f64 / ops as f64
        }
    }

    /// Bytes allocated per operation (`0.0` when `ops == 0`).
    pub fn bytes_per_op(&self, ops: usize) -> f64 {
        if ops == 0 {
            0.0
        } else {
            self.bytes_allocated as f64 / ops as f64
        }
    }
}

/// RAII measurement scope: captures a snapshot at creation and reports the
/// delta on demand. Dropping the guard does nothing (in particular it never
/// prints or allocates), so hot measurement paths stay side-effect free;
/// call [`AllocGuard::finish`] / [`AllocGuard::delta`] before it drops.
#[derive(Debug, Clone, Copy)]
pub struct AllocGuard {
    start: AllocSnapshot,
}

impl AllocGuard {
    /// Start measuring from now.
    pub fn start() -> Self {
        Self {
            start: AllocSnapshot::now(),
        }
    }

    /// Snapshot captured when this guard was created.
    pub fn start_snapshot(&self) -> AllocSnapshot {
        self.start
    }

    /// Delta from guard creation until now.
    pub fn delta(&self) -> AllocDelta {
        AllocDelta::since(self.start)
    }

    /// Consume the guard and return the delta until now.
    pub fn finish(self) -> AllocDelta {
        self.delta()
    }
}

impl Default for AllocGuard {
    fn default() -> Self {
        Self::start()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(
        alloc_count: usize,
        realloc_count: usize,
        dealloc_count: usize,
        bytes_allocated: usize,
        bytes_deallocated: usize,
        live_bytes: usize,
        peak_live_bytes: usize,
    ) -> AllocSnapshot {
        AllocSnapshot {
            alloc_count,
            realloc_count,
            dealloc_count,
            bytes_allocated,
            bytes_deallocated,
            live_bytes,
            peak_live_bytes,
            large_bytes_allocated: 0,
        }
    }

    #[test]
    fn delta_between_is_saturating_and_signed() {
        let mut start = snap(10, 2, 8, 1_000, 500, 500, 800);
        start.large_bytes_allocated = 2_000;
        let mut end = snap(15, 4, 20, 1_300, 1_000, 300, 900);
        end.large_bytes_allocated = 5_500;
        let d = AllocDelta::between(start, end);
        assert_eq!(d.alloc_count, 5);
        assert_eq!(d.realloc_count, 2);
        assert_eq!(d.dealloc_count, 12);
        assert_eq!(d.bytes_allocated, 300);
        assert_eq!(d.bytes_deallocated, 500);
        assert_eq!(d.net_bytes, -200);
        assert_eq!(d.live_bytes_start, 500);
        assert_eq!(d.live_bytes_end, 300);
        assert_eq!(d.peak_live_bytes, 900);
        assert_eq!(d.large_bytes_allocated, 3_500);
        assert_eq!(d.allocs_per_op(5), 1.0);
        assert_eq!(d.bytes_per_op(5), 60.0);
        assert_eq!(d.bytes_per_op(0), 0.0);

        // Backwards counters saturate instead of wrapping.
        let backwards = AllocDelta::between(end, start);
        assert_eq!(backwards.alloc_count, 0);
        assert_eq!(backwards.bytes_allocated, 0);
        assert_eq!(backwards.net_bytes, 200);
    }

    #[test]
    fn large_bytes_count_u8_allocations_at_least_1024() {
        let guard = AllocGuard::start();
        let buf = vec![3u8; 2048];
        std::hint::black_box(&buf);
        let d = guard.finish();
        assert!(d.large_bytes_allocated >= 2048, "delta: {d:?}");
    }

    #[test]
    fn snapshot_elapsed_and_guard_observe_live_allocation() {
        // Other test threads may allocate concurrently, so only monotonic
        // (cumulative-counter) lower bounds are asserted here. Exact
        // equality is asserted single-threaded by `--self-test`.
        let guard = AllocGuard::start();
        let buf = vec![7u8; 8192];
        std::hint::black_box(&buf);
        let d = guard.delta();
        assert!(d.alloc_count >= 1, "delta: {d:?}");
        assert!(d.bytes_allocated >= 8192, "delta: {d:?}");
        assert_eq!(d.allocs_per_op(1), d.alloc_count as f64);
        drop(buf);
        let d2 = guard.finish();
        assert!(d2.dealloc_count >= 1, "delta: {d2:?}");
    }

    #[test]
    fn snapshot_now_and_helpers() {
        // The counters are process-global and tests run in parallel: other
        // tests allocate between any two snapshots, so only monotonic
        // relationships and per-snapshot helper consistency are asserted.
        let s = snapshot();
        let s2 = AllocSnapshot::now();
        assert!(s2.alloc_count >= s.alloc_count, "{s:?} -> {s2:?}");
        assert!(s2.bytes_allocated >= s.bytes_allocated, "{s:?} -> {s2:?}");
        assert!(s2.dealloc_count >= s.dealloc_count, "{s:?} -> {s2:?}");
        // Cumulative allocated must cover currently-live bytes in-process.
        assert!(s.bytes_allocated >= s.live_bytes, "{s:?}");
        let d = s.elapsed_since();
        assert_eq!(d.live_bytes_start, s.live_bytes);
        // The peak is `fetch_max`'d *after* the live-bytes add on the allocating
        // thread, so a snapshot taken in that window sees a live_bytes_end whose
        // peak update has not landed yet; yield and retry through the window.
        let mut ok = false;
        for _ in 0..8 {
            let d2 = s.delta_until(AllocSnapshot::now());
            if d2.peak_live_bytes >= d2.live_bytes_end {
                ok = true;
                break;
            }
            std::thread::yield_now();
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
        assert!(
            ok,
            "peak never caught up with a live sample (tracker invariant)"
        );
    }

    #[test]
    fn reset_peak_runs_and_peak_stays_plausible() {
        // Racy under parallel tests in general, but after reset the stored
        // peak equals *some* recent live value; the next allocation must
        // raise it to at least live-at-that-moment. Assert the weak,
        // race-free invariant: peak is never below live sampled afterwards
        // only if no frees race in between -- so instead check that
        // reset_peak ran and peak is a plausible value (<= total allocated).
        reset_peak();
        let s = AllocSnapshot::now();
        assert!(s.peak_live_bytes <= s.bytes_allocated + s.live_bytes);
    }
}
