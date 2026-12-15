
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct CountingAllocator;

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static REALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static DEALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static BYTES_ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static BYTES_DEALLOCATED: AtomicUsize = AtomicUsize::new(0);
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);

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

fn record_realloc(old_size: usize, new_size: usize) {
    REALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
    if new_size > old_size {
        let delta = new_size - old_size;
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
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: `layout` is the layout the caller asked the global allocator for.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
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
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            record_realloc(layout.size(), new_size);
        }
        new_ptr
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AllocSnapshot {
    pub alloc_count: usize,
    pub realloc_count: usize,
    pub dealloc_count: usize,
    pub bytes_allocated: usize,
    pub bytes_deallocated: usize,
    pub live_bytes: usize,
    pub peak_live_bytes: usize,
}

impl AllocSnapshot {
    pub fn now() -> Self {
        Self {
            alloc_count: ALLOC_COUNT.load(Ordering::Relaxed),
            realloc_count: REALLOC_COUNT.load(Ordering::Relaxed),
            dealloc_count: DEALLOC_COUNT.load(Ordering::Relaxed),
            bytes_allocated: BYTES_ALLOCATED.load(Ordering::Relaxed),
            bytes_deallocated: BYTES_DEALLOCATED.load(Ordering::Relaxed),
            live_bytes: LIVE_BYTES.load(Ordering::Relaxed),
            peak_live_bytes: PEAK_LIVE_BYTES.load(Ordering::Relaxed),
        }
    }

    pub fn elapsed_since(&self) -> AllocDelta {
        AllocDelta::since(*self)
    }

    pub fn delta_until(&self, later: AllocSnapshot) -> AllocDelta {
        AllocDelta::between(*self, later)
    }
}

pub fn snapshot() -> AllocSnapshot {
    AllocSnapshot::now()
}

pub fn live_bytes() -> usize {
    LIVE_BYTES.load(Ordering::Relaxed)
}

pub fn reset_peak() {
    let live = LIVE_BYTES.load(Ordering::Relaxed);
    PEAK_LIVE_BYTES.store(live, Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AllocDelta {
    pub alloc_count: usize,
    pub realloc_count: usize,
    pub dealloc_count: usize,
    pub bytes_allocated: usize,
    pub bytes_deallocated: usize,
    pub net_bytes: i128,
    pub live_bytes_start: usize,
    pub live_bytes_end: usize,
    pub peak_live_bytes: usize,
}

impl AllocDelta {
    pub fn since(start: AllocSnapshot) -> Self {
        Self::between(start, AllocSnapshot::now())
    }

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
        }
    }

    pub fn allocs_per_op(&self, ops: usize) -> f64 {
        if ops == 0 {
            0.0
        } else {
            self.alloc_count as f64 / ops as f64
        }
    }

    pub fn bytes_per_op(&self, ops: usize) -> f64 {
        if ops == 0 {
            0.0
        } else {
            self.bytes_allocated as f64 / ops as f64
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AllocGuard {
    start: AllocSnapshot,
}

impl AllocGuard {
    pub fn start() -> Self {
        Self {
            start: AllocSnapshot::now(),
        }
    }

    pub fn start_snapshot(&self) -> AllocSnapshot {
        self.start
    }

    pub fn delta(&self) -> AllocDelta {
        AllocDelta::since(self.start)
    }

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
        }
    }

    #[test]
    fn delta_between_is_saturating_and_signed() {
        let start = snap(10, 2, 8, 1_000, 500, 500, 800);
        let end = snap(15, 4, 20, 1_300, 1_000, 300, 900);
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
        assert_eq!(d.allocs_per_op(5), 1.0);
        assert_eq!(d.bytes_per_op(5), 60.0);
        assert_eq!(d.bytes_per_op(0), 0.0);

        let backwards = AllocDelta::between(end, start);
        assert_eq!(backwards.alloc_count, 0);
        assert_eq!(backwards.bytes_allocated, 0);
        assert_eq!(backwards.net_bytes, 200);
    }

    #[test]
    fn snapshot_elapsed_and_guard_observe_live_allocation() {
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
        let s = snapshot();
        let s2 = AllocSnapshot::now();
        assert!(s2.alloc_count >= s.alloc_count, "{s:?} -> {s2:?}");
        assert!(s2.bytes_allocated >= s.bytes_allocated, "{s:?} -> {s2:?}");
        assert!(s2.dealloc_count >= s.dealloc_count, "{s:?} -> {s2:?}");
        assert!(s.bytes_allocated >= s.live_bytes, "{s:?}");
        let d = s.elapsed_since();
        assert_eq!(d.live_bytes_start, s.live_bytes);
        let d2 = s.delta_until(AllocSnapshot::now());
        assert!(d2.peak_live_bytes >= d2.live_bytes_end);
    }

    #[test]
    fn reset_peak_runs_and_peak_stays_plausible() {
        reset_peak();
        let s = AllocSnapshot::now();
        assert!(s.peak_live_bytes <= s.bytes_allocated + s.live_bytes);
    }
}
