//! `cargo bench -p scode-vim`: the C1 per-key budget at 10k lines over `scode_doc::ShadowDoc`
//! (the real binding) — per-key p95 ≤ 1 ms, `:%s` over 10k lines ≤ 20 ms. p50/p95 are
//! printed by `tests/vim_budget.rs` (`cargo test -p scode-vim --test vim_budget -- --ignored
//! --nocapture`), which times the keys alone, never the document setup.

use divan::Bencher;
use scode_doc::ShadowDoc;
use scode_proto::DocId;
use scode_vim::{KeyInput, VimKeymap, VimMode};

fn doc(text: &str) -> ShadowDoc {
    ShadowDoc::new(DocId::new(1), text)
}

fn vm() -> VimKeymap {
    let mut vm = VimKeymap::new();
    let mut opts = vm.options().clone();
    opts.autoclose = false;
    vm.set_options(opts);
    vm.set_rows(40);
    vm
}

fn keys(s: &str) -> Vec<KeyInput> {
    scode_vim::key::parse_keys(s).unwrap()
}

fn feed(doc: &mut ShadowDoc, vm: &mut VimKeymap, keys: &[KeyInput]) {
    for k in keys {
        vm.handle_key(doc, *k);
    }
}

fn ten_k_lines() -> String {
    (0..10_000)
        .map(|i| format!("line {i} has some words here to delete\n"))
        .collect()
}

#[divan::bench]
fn key_1000dw_10k_lines(bencher: Bencher) {
    bencher.with_inputs(ten_k_lines).bench_values(|text| {
        let mut doc = doc(&text);
        let mut vm = vm();
        let dw = keys("dw");
        for _ in 0..1000 {
            feed(&mut doc, &mut vm, &dw);
        }
    });
}

#[divan::bench]
fn search_needle_10k_lines(bencher: Bencher) {
    bencher.with_inputs(ten_k_lines).bench_values(|text| {
        let mut doc = doc(&text);
        let mut vm = vm();
        feed(&mut doc, &mut vm, &keys("/needle<cr>"));
    });
}

#[divan::bench]
fn substitute_all_10k_lines(bencher: Bencher) {
    bencher.with_inputs(ten_k_lines).bench_values(|text| {
        let mut doc = doc(&text);
        let mut vm = vm();
        feed(&mut doc, &mut vm, &keys(":%s/words/terms/g<cr>"));
    });
}

#[divan::bench]
fn dot_repeat_100x_1k_lines(bencher: Bencher) {
    bencher
        .with_inputs(|| {
            (0..1_000)
                .map(|i| format!("line {i} has some words here\n"))
                .collect::<String>()
        })
        .bench_values(|text| {
            let mut doc = doc(&text);
            let mut vm = vm();
            feed(&mut doc, &mut vm, &keys("ciwX<esc>"));
            let jd = keys("j.");
            for _ in 0..100 {
                feed(&mut doc, &mut vm, &jd);
            }
        });
}

#[divan::bench]
fn insert_typing_1000_chars_10k_lines(bencher: Bencher) {
    bencher.with_inputs(ten_k_lines).bench_values(|text| {
        let mut doc = doc(&text);
        let mut vm = vm();
        feed(&mut doc, &mut vm, &keys("i"));
        let x = keys("x");
        for _ in 0..1000 {
            feed(&mut doc, &mut vm, &x);
        }
        assert_eq!(vm.mode(), VimMode::Insert);
    });
}

fn main() {
    divan::main();
}
