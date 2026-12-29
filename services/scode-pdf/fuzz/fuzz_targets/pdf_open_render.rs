//! `pdf_open_render`: arbitrary bytes → `open` + `render` page 1 at scale 1.0 + `text_page`,
//! under the service's budgets. The seeds in `tests/fixtures/fuzz` (`tests/seeds.rs`) are the
//! regression gate; this target is for a cargo-fuzz corpus run (command in `fuzz/Cargo.toml`).

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use reader_core::memtag;
use scode_pdf::memory::{self, Guard};
use scode_pdf::open::OpenParams;
use scode_pdf::render::RenderParams;
use scode_pdf::text::TextParams;
use scode_service::child::CancelHook;

#[global_allocator]
static ALLOC: memtag::Counting = memtag::Counting;

fn main() {
    memory::install_budgets();
    libfuzzer_sys::fuzz_target!(|data: &[u8]| {
        let guard = Guard::new(CancelHook::default(), 0);
        let path = std::env::temp_dir().join(format!("scode-pdf-fuzz-{}.pdf", std::process::id()));
        if std::fs::write(&path, data).is_err() {
            return;
        }
        let file = std::fs::File::open(&path).ok();
        let _ = std::fs::remove_file(&path);
        let Ok(file) = file else { return };
        let Ok(opened) = scode_pdf::open::open(file, OpenParams::default(), guard.clone()) else {
            return;
        };
        let Some(doc) = opened.document else { return };
        if doc.page_count() == 0 {
            return;
        }
        let _ = scode_pdf::render::render(
            &doc,
            RenderParams {
                page: 0,
                scale: 1.0,
                tile: None,
                shm: false,
            },
            0,
            guard.clone(),
        );
        let _ = scode_pdf::text::text(
            &doc,
            TextParams {
                page: 0,
                offset: None,
                layout: false,
            },
            guard.clone(),
        );
    });
}
