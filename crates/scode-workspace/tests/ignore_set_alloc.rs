use scode_workspace::IgnoreSet;
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

struct CountingAllocator;

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every method delegates to System with the caller-provided layout.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: layout is the layout the caller asked the global allocator for.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: ptr and layout come from a matching allocation.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: ptr was produced by this allocator with layout.
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

#[test]
fn ignore_set_pattern_pass_allocates_nothing_per_path() {
    let ignore = IgnoreSet::new(&[
        "*_module_*.rs".to_string(),
        "pkg99/*".to_string(),
        "*.tmp".to_string(),
    ]);
    let mut paths: Vec<PathBuf> = Vec::with_capacity(101_101);
    for i in 0..101_101usize {
        if i % 1000 == 0 {
            paths.push(PathBuf::from(format!(
                "/ws/pkg{}/mod{}/f{i}.tmp",
                i % 100,
                (i / 100) % 10
            )));
        } else {
            paths.push(PathBuf::from(format!(
                "/ws/pkg{}/mod{}/main_module_{}.rs",
                i % 100,
                (i / 100) % 10,
                i % 100
            )));
        }
    }
    let expected = paths.iter().filter(|p| ignore.is_ignored(p)).count();
    assert!(expected > 0);
    let before = ALLOC_COUNT.load(Ordering::Relaxed);
    let mut hits = 0usize;
    for path in &paths {
        hits += usize::from(ignore.is_ignored(path));
    }
    std::hint::black_box(hits);
    let allocs = ALLOC_COUNT.load(Ordering::Relaxed) - before;
    assert_eq!(hits, expected);
    assert_eq!(
        allocs, 0,
        "allocations per 101101-path pass: {allocs} (hits={hits})"
    );
}
