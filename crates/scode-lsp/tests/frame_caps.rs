//! Frame-cap evidence in a dedicated binary: a counting global
//! allocator proves the 70 MiB oversized claim allocates nothing
//! proportional (transport rejects before reading the body).

use scode_lsp::transport::{CappedLspReader, TransportError, encode_frame};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::io::BufReader;

static MAX_SINGLE: AtomicUsize = AtomicUsize::new(0);
static TRACK: AtomicBool = AtomicBool::new(false);
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Counting;
#[global_allocator]
static GLOBAL: Counting = Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if TRACK.load(Ordering::SeqCst) && layout.size() > 0 {
            MAX_SINGLE.fetch_max(layout.size(), Ordering::SeqCst);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if TRACK.load(Ordering::SeqCst) {
            MAX_SINGLE.fetch_max(new_size, Ordering::SeqCst);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[test]
fn oversized_claim_allocates_nothing_proportional() {
    let _serial = SERIAL.lock().unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // Header only: the claimed 70 MiB body is never sent.
    let data = b"Content-Length: 73400320\r\n\r\n{\"jsonrpc\":";
    MAX_SINGLE.store(0, Ordering::SeqCst);
    TRACK.store(true, Ordering::SeqCst);
    let err = rt.block_on(async {
        let mut reader = CappedLspReader::new(BufReader::new(std::io::Cursor::new(data.to_vec())));
        let r = reader.next_frame().await;
        (r, reader.body().len())
    });
    TRACK.store(false, Ordering::SeqCst);
    assert_eq!(
        err.0.unwrap_err(),
        TransportError::OversizedFrame {
            claimed: 73_400_320
        }
    );
    assert_eq!(err.1, 0, "no body bytes may be materialised");
    let max = MAX_SINGLE.load(Ordering::SeqCst);
    assert!(
        max < 1024 * 1024,
        "single allocation {max} bytes while rejecting a 70 MiB claim"
    );
    eprintln!("oversized max_single_alloc={max}");
}

#[test]
fn huge_header_line_allocates_nothing_proportional() {
    let _serial = SERIAL.lock().unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut data = vec![b'x'; 4 * 1024 * 1024];
    data.extend_from_slice(b"\r\nContent-Length: 2\r\n\r\n{}");
    MAX_SINGLE.store(0, Ordering::SeqCst);
    TRACK.store(true, Ordering::SeqCst);
    let r = rt.block_on(async {
        let mut reader = CappedLspReader::new(BufReader::new(std::io::Cursor::new(data)));
        reader.next_frame().await
    });
    TRACK.store(false, Ordering::SeqCst);
    assert!(
        matches!(&r, Err(TransportError::Malformed(_))),
        "oversized header line must be Malformed, got {r:?}"
    );
    let max = MAX_SINGLE.load(Ordering::SeqCst);
    assert!(
        max < 1024 * 1024,
        "header line rejection allocated {max} bytes single (cap is {} bytes)",
        scode_lsp::transport::MAX_HEADER_LINE_BYTES
    );
}

#[test]
fn frame_at_cap_boundary_reads() {
    let _serial = SERIAL.lock().unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let payload = vec![b'x'; 1024 * 1024];
    let mut framed = Vec::new();
    encode_frame(&payload, &mut framed);
    let got = rt.block_on(async {
        let mut reader = CappedLspReader::new(BufReader::new(std::io::Cursor::new(framed)));
        reader.next_frame().await.map(|_| reader.body().len())
    });
    assert_eq!(got.unwrap(), payload.len());
}
