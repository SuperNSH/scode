use scode_syntax::{ByteRange, Document, input_edit};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

thread_local! {
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    static THRESHOLD: Cell<usize> = const { Cell::new(usize::MAX) };
    static FULL_COPIES: Cell<usize> = const { Cell::new(0) };
}

struct CountingAllocator;

fn record_size(size: usize) {
    if size >= THRESHOLD.with(|threshold| threshold.get()) {
        FULL_COPIES.with(|counter| counter.set(counter.get() + 1));
    }
}

// SAFETY: delegates every method to System with the caller-provided layout/pointer and only counts sizes.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null()
            && MEASURING
                .try_with(|measuring| measuring.get())
                .unwrap_or(false)
        {
            record_size(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null()
            && new_size > layout.size()
            && MEASURING
                .try_with(|measuring| measuring.get())
                .unwrap_or(false)
        {
            record_size(new_size - layout.size());
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL_ALLOCATOR: CountingAllocator = CountingAllocator;

fn measure<R>(threshold: usize, op: impl FnOnce() -> R) -> (R, usize) {
    FULL_COPIES.with(|counter| counter.set(0));
    THRESHOLD.with(|value| value.set(threshold));
    MEASURING.with(|measuring| measuring.set(true));
    let result = op();
    MEASURING.with(|measuring| measuring.set(false));
    let copies = FULL_COPIES.with(|counter| counter.get());
    FULL_COPIES.with(|counter| counter.set(0));
    THRESHOLD.with(|value| value.set(usize::MAX));
    (result, copies)
}

fn fixture() -> String {
    let mut out = String::with_capacity(96 * 1024);
    for i in 0..1024usize {
        out.push_str(&format!(
            "//! fixture line {i} generated for shared-reparse allocation checks\nfn f{i}(input: &str) -> usize {{ input.len() + {i} }}\n"
        ));
    }
    out
}

fn registry() -> (scode_syntax::Registry, scode_syntax::LanguageId) {
    let mut registry = scode_syntax::Registry::new();
    let warnings = scode_languages::register_all(&mut registry).expect("register builtin packs");
    assert!(warnings.is_empty(), "builtin warnings: {warnings:?}");
    let rust = registry.by_name("rust").expect("rust pack");
    (registry, rust)
}

#[test]
fn w70_reparse_shared_makes_zero_full_text_copies() {
    let (registry, rust) = registry();
    let base = fixture();
    let template: Arc<str> = Arc::from(base.as_str());
    let handle = Arc::clone(&template);
    let (opened, open_copies) = measure(template.len(), || {
        Document::open_shared(&registry, rust, handle)
    });
    let mut doc = opened.expect("open_shared");
    assert_eq!(open_copies, 0, "open_shared must not copy the full text");
    assert_eq!(
        doc.source().as_ptr(),
        template.as_ptr(),
        "open_shared must keep the supplied Arc handle"
    );
    let pos = base.find("//! fixture line").expect("comment marker") + 8;
    let mut current = base.clone();
    for revision in 0..8usize {
        let edit = input_edit(
            &current,
            ByteRange {
                start: pos as u32,
                end: pos as u32,
            },
            "x",
        )
        .expect("input_edit");
        doc.edited(std::slice::from_ref(&edit));
        current.insert(pos, 'x');
        let new_text: Arc<str> = Arc::from(current.as_str());
        let threshold = new_text.len();
        let handle = Arc::clone(&new_text);
        let (reparsed, copies) = measure(threshold, || doc.reparse_shared(handle));
        reparsed.expect("reparse_shared");
        assert_eq!(
            copies, 0,
            "reparse_shared copied the full text on revision {revision}"
        );
        assert_eq!(
            doc.source().as_ptr(),
            new_text.as_ptr(),
            "reparse_shared must keep the supplied Arc handle on revision {revision}"
        );
        assert_eq!(doc.source(), current.as_str());
    }
    let revert = input_edit(
        &current,
        ByteRange {
            start: pos as u32,
            end: (pos + 8) as u32,
        },
        "",
    )
    .expect("revert edit");
    doc.edited(std::slice::from_ref(&revert));
    let (reparsed, copies) = measure(base.len(), || doc.reparse(base.as_str()));
    reparsed.expect("reparse from &str");
    assert!(
        copies >= 1,
        "reparse(&str) must allocate one full-text copy (sensitivity check)"
    );
    assert_eq!(doc.source(), base.as_str());
}
