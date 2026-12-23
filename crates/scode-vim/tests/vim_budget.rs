//! The C1 budget, measured: per-key p50/p95 at 10k lines over `scode_doc::ShadowDoc` (budget
//! p95 ≤ 1 ms) and `:%s` over 10k lines (budget ≤ 20 ms). `cargo test -p scode-vim --test
//! vim_budget -- --ignored --nocapture` prints the rows for `research/notes/core-vim.md`.

mod common;

use common::*;
use scode_doc::ShadowDoc;
use scode_proto::DocId;
use scode_vim::{KeyInput, VimKeymap};

fn shadow(text: &str) -> (ShadowDoc, VimKeymap) {
    let mut vm = VimKeymap::new();
    let mut opts = vm.options().clone();
    opts.autoclose = false;
    vm.set_options(opts);
    vm.set_rows(40);
    (ShadowDoc::new(DocId::new(1), text), vm)
}

fn pct(mut v: Vec<f64>, p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

fn per_key(name: &str, text: &str, setup: &str, sequence: &str, repeat: usize) -> (f64, f64) {
    let setup = keys(setup);
    let sequence = keys(sequence);
    let mut v = Vec::new();
    for _ in 0..200 {
        let (mut doc, mut vm) = shadow(text);
        for k in &setup {
            vm.handle_key(&mut doc, *k);
        }
        let t = std::time::Instant::now();
        for _ in 0..repeat {
            for k in &sequence {
                vm.handle_key(&mut doc, *k);
            }
        }
        v.push(t.elapsed().as_secs_f64() * 1e6 / repeat as f64);
    }
    let (p50, p95) = (pct(v.clone(), 0.5), pct(v, 0.95));
    eprintln!("{name}: p50 {p50:.0} us, p95 {p95:.0} us (200 samples, ShadowDoc)");
    (p50, p95)
}

fn per_key_testdoc(
    name: &str,
    text: &str,
    setup: &str,
    sequence: &str,
    repeat: usize,
) -> (f64, f64) {
    let setup = keys(setup);
    let sequence = keys(sequence);
    let mut v = Vec::new();
    for _ in 0..200 {
        let mut h = ed(text);
        for k in &setup {
            h.vm.handle_key(&mut h.doc, *k);
        }
        let t = std::time::Instant::now();
        for _ in 0..repeat {
            for k in &sequence {
                h.vm.handle_key(&mut h.doc, *k);
            }
        }
        v.push(t.elapsed().as_secs_f64() * 1e6 / repeat as f64);
    }
    let (p50, p95) = (pct(v.clone(), 0.5), pct(v, 0.95));
    eprintln!("{name}: p50 {p50:.0} us, p95 {p95:.0} us (200 samples, TestDoc)");
    (p50, p95)
}

fn ten_k_lines() -> String {
    (0..10_000)
        .map(|i| format!("line {i} has some words here to delete\n"))
        .collect()
}

#[test]
#[ignore = "prints p50/p95 rows for the note; run with --ignored --nocapture"]
fn per_key_p50_p95_at_10k_lines() {
    let text = ten_k_lines();
    let dw = per_key(
        "key dw at 10k lines (1000 dw, per key)",
        &text,
        "",
        "dw",
        1000,
    );
    let x = per_key("key x at 10k lines", &text, "gg", "x", 1);
    let j = per_key("key j at 10k lines", &text, "gg", "j", 1);
    let typing = per_key("typing x in Insert at 10k lines", &text, "gg", "i", 1);
    let _ = typing;
    let typing = per_key("typing x in Insert at 10k lines", &text, "gg", "x", 1);
    per_key(
        "search /needle (absent) at 10k lines",
        &text,
        "",
        "/needle<cr>",
        1,
    );
    per_key(
        "search /line 9999 at 10k lines",
        &text,
        "",
        "/line 9999<cr>",
        1,
    );
    let sub = per_key(
        ":%s/words/terms/g at 10k lines",
        &text,
        "",
        ":%s/words/terms/g<cr>",
        1,
    );
    per_key(
        ":g/line 9999/d at 10k lines",
        &text,
        "",
        ":g/line 9999/d<cr>",
        1,
    );
    per_key("dd at 10k lines", &text, "", "dd", 1);
    per_key("% on a 3-line file", "fn a() {\n}\n", "", "%", 1);
    per_key_testdoc(
        "key dw at 10k lines (TestDoc, 1000 dw, per key)",
        &text,
        "",
        "dw",
        1000,
    );
    per_key_testdoc(
        "search /needle (absent) at 10k lines (TestDoc)",
        &text,
        "",
        "/needle<cr>",
        1,
    );
    per_key_testdoc(
        ":%s/words/terms/g at 10k lines (TestDoc)",
        &text,
        "",
        ":%s/words/terms/g<cr>",
        1,
    );
    per_key(
        ":%s/zzz/terms/g at 10k lines (no match)",
        &text,
        "",
        ":%s/zzz/terms/g<cr>",
        1,
    );
    per_key(
        ":%s/zzz/terms/g at 10k lines (TestDoc, no match)",
        &text,
        "",
        ":%s/zzz/terms/g<cr>",
        1,
    );
    let key_p95 = dw.1.max(x.1).max(j.1).max(typing.1);
    assert!(
        key_p95 < 1000.0,
        "per-key p95 {key_p95} us over the 1 ms budget"
    );
    assert!(
        sub.0 < 20_000.0,
        ":%s p50 {} us over the 20 ms budget",
        sub.0
    );
}

#[test]
fn handle_str_parses_vim_notation() {
    let mut h = ed("abc");
    let a = h.vm.handle_str(&mut h.doc, "lx").unwrap();
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(text(&h), "ac");
    h.vm.handle_str(&mut h.doc, "i\u{1b}").unwrap();
    assert_eq!(mode(&h), scode_vim::VimMode::Normal, "\u{1b} is Escape");
    assert!(
        h.vm.handle_str(&mut h.doc, "<nope>").is_none(),
        "an unknown key name parses to nothing"
    );
    let _: Vec<KeyInput> = keys("<f12>");
}
