use scode_doc::DocCoords;
use scode_lsp::features::convert_diagnostics;
use scode_lsp::positions::PositionEncoding;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

struct Counting;

#[global_allocator]
static GLOBAL: Counting = Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        new_ptr
    }
}

fn snapshot() -> usize {
    ALLOC_COUNT.load(Ordering::SeqCst)
}

#[test]
fn w31b_x11_convert_diagnostics_allocations() {
    let text = "x\n".repeat(5000);
    let coords = DocCoords::new(&text);
    let mut diagnostics = Vec::with_capacity(5000);
    for i in 0..5000u32 {
        diagnostics.push(lsp_types::Diagnostic {
            range: lsp_types::Range {
                start: lsp_types::Position {
                    line: i,
                    character: 0,
                },
                end: lsp_types::Position {
                    line: i,
                    character: 1,
                },
            },
            severity: Some(lsp_types::DiagnosticSeverity::WARNING),
            code: Some(lsp_types::NumberOrString::String(format!("E{i:04}"))),
            code_description: None,
            source: Some("rust-analyzer".to_string()),
            message: format!("diagnostic message number {i} with some text"),
            related_information: None,
            tags: None,
            data: None,
        });
    }
    let params = lsp_types::PublishDiagnosticsParams {
        uri: lsp_types::Url::parse("file:///x.rs").expect("uri"),
        diagnostics,
        version: Some(1),
    };
    let before = snapshot();
    let out = convert_diagnostics(params, Some(&coords), PositionEncoding::Utf16);
    let allocated = snapshot().saturating_sub(before);
    assert_eq!(out.len(), 5000, "w31b X11 guard: all diagnostics kept");
    assert_eq!(
        out[0].message.as_ref(),
        "diagnostic message number 0 with some text"
    );
    assert_eq!(out[0].source.as_deref(), Some("rust-analyzer"));
    assert_eq!(out[0].code.as_deref(), Some("E0000"));
    assert_eq!(out[4999].code.as_deref(), Some("E4999"));
    assert_eq!(out[0].severity, 2);
    eprintln!("w31b_x11_allocs={allocated}");
    assert!(
        allocated <= 12000,
        "w31b X11 regression: allocs per 5k diagnostics convert: {allocated} (bound 12000; pre-fix String clones into Box<str> ~20004)"
    );
    std::hint::black_box(out);
}
