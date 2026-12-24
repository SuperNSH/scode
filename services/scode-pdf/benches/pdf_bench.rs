//! Service-path benchmarks (divan, `cargo bench`): what one request costs inside `scode-pdf`
//! on a 300-page Letter document with a heading and 30 paragraphs a page.
//!
//! `cargo bench` prints divan's medians; before that, `main` times 40 runs of each and prints
//! p50/p95 to stderr, the numbers quoted in `research/notes/core-pdf.md`.

use std::time::{Duration, Instant};

use reader_core::memtag;
use scode_pdf::memory::{self, Guard};
use scode_pdf::open::OpenParams;
use scode_pdf::render::RenderParams;
use scode_pdf::search::FindParams;
use scode_pdf::text::TextParams;
use scode_service::child::CancelHook;

#[global_allocator]
static ALLOC: memtag::Counting = memtag::Counting;

fn guard() -> Guard {
    Guard::new(CancelHook::default(), 0, None)
}

fn document(pages: usize, paragraphs: usize) -> reader_core::Document {
    let bytes = scode_pdf::pdfgen::make_pdf(pages, paragraphs);
    let path = std::env::temp_dir().join(format!(
        "scode-pdf-bench-{pages}-{paragraphs}-{}.pdf",
        std::process::id()
    ));
    std::fs::write(&path, &bytes).expect("write bench pdf");
    let file = std::fs::File::open(&path).expect("open bench pdf");
    let _ = std::fs::remove_file(&path);
    scode_pdf::open::open(file, OpenParams::default(), guard())
        .expect("open")
        .document
        .expect("document")
}

fn open_300_pages() -> reader_core::Document {
    document(300, 30)
}

fn render_letter_1x(doc: &reader_core::Document) -> usize {
    let answer = scode_pdf::render::render(
        doc,
        RenderParams {
            page: 1,
            scale: 1.0,
            tile: None,
            shm: false,
        },
        0,
        guard(),
    )
    .expect("render");
    answer.payload.len()
}

fn render_tile_512_3x(doc: &reader_core::Document) -> usize {
    let answer = scode_pdf::render::render(
        doc,
        RenderParams {
            page: 1,
            scale: 3.0,
            tile: Some(scode_pdf::render::TileParams {
                x: 512,
                y: 512,
                w: 512,
                h: 512,
            }),
            shm: false,
        },
        0,
        guard(),
    )
    .expect("render");
    answer.payload.len()
}

fn text_page(doc: &reader_core::Document) -> usize {
    scode_pdf::text::text(
        doc,
        TextParams {
            page: 2,
            offset: None,
            layout: false,
        },
        guard(),
    )
    .expect("text")
    .to_string()
    .len()
}

fn find_300_pages(doc: &reader_core::Document) -> usize {
    let mut session = None;
    let result = scode_pdf::search::find(
        doc,
        FindParams {
            query: Some("paragraph 3".into()),
            case: false,
            regex: false,
            max: None,
            cursor: None,
        },
        &mut session,
        guard(),
    )
    .expect("find");
    result["total"].as_u64().unwrap() as usize
}

#[divan::bench]
fn open_300_pages_bench() {
    open_300_pages();
}

#[divan::bench]
fn render_letter_1x_bench() {
    black_box(render_letter_1x(&open_300_pages()));
}

#[divan::bench]
fn render_tile_512_3x_bench() {
    black_box(render_tile_512_3x(&open_300_pages()));
}

#[divan::bench]
fn text_page_bench() {
    black_box(text_page(&open_300_pages()));
}

#[divan::bench]
fn find_300_pages_bench() {
    black_box(find_300_pages(&open_300_pages()));
}

fn black_box<T>(value: T) -> T {
    std::hint::black_box(value)
}

fn percentiles(mut samples: Vec<Duration>) -> (Duration, Duration) {
    samples.sort();
    (
        samples[samples.len() / 2],
        samples[(samples.len() * 95).div_ceil(100).saturating_sub(1)],
    )
}

/// 40 timed runs of each operation on its own document, as the service would serve them.
fn survey(runs: usize) {
    memory::install_budgets();
    type Op = Box<dyn Fn(&reader_core::Document) -> Duration>;
    let rows: [(&str, Op); 5] = [
        (
            "open_300_pages",
            Box::new(|_| {
                let started = Instant::now();
                let _ = open_300_pages();
                started.elapsed()
            }),
        ),
        (
            "render_letter_1x",
            Box::new(|doc| {
                let started = Instant::now();
                let _ = render_letter_1x(doc);
                started.elapsed()
            }),
        ),
        (
            "render_tile_512_3x",
            Box::new(|doc| {
                let started = Instant::now();
                let _ = render_tile_512_3x(doc);
                started.elapsed()
            }),
        ),
        (
            "text_page",
            Box::new(|doc| {
                let started = Instant::now();
                let _ = text_page(doc);
                started.elapsed()
            }),
        ),
        (
            "find_300_pages",
            Box::new(|doc| {
                let started = Instant::now();
                let _ = find_300_pages(doc);
                started.elapsed()
            }),
        ),
    ];
    for (name, op) in rows {
        let doc = open_300_pages();
        op(&doc);
        let samples: Vec<Duration> = (0..runs)
            .map(|_| {
                let doc = if name == "open_300_pages" {
                    open_300_pages()
                } else {
                    doc.clone()
                };
                op(&doc)
            })
            .collect();
        let (p50, p95) = percentiles(samples);
        eprintln!(
            "BENCH {name}: p50 {} µs, p95 {} µs ({runs} runs); {}",
            p50.as_micros(),
            p95.as_micros(),
            memtag::report()
        );
    }
}

fn main() {
    const RUNS: usize = 40;
    survey(RUNS);
    divan::main();
}
