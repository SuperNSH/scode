//! W70 probe: cost of single-char edits on clean vs error documents (the typing path).
#![allow(missing_docs)]
use scode_languages::builtin_packs;
use scode_proto::ByteRange;
use scode_syntax::{input_edit, Document, Registry};
use std::time::Instant;

fn rust_lines(n: usize) -> String {
    let mut out = String::with_capacity(n * 56);
    for i in 0..n {
        let line = match i % 12 {
            0 => format!("//! Fixture module {i}: generated deterministic Rust source for benchmarks."),
            1 => "use std::collections::{BTreeMap, HashMap, HashSet};".to_string(),
            2 => format!("/// Public record type {i} used by the synthetic benchmark corpus."),
            3 => "#[derive(Debug, Clone, PartialEq, Eq, Hash)]".to_string(),
            4 => format!("pub struct FixtureRecord{i} {{ id: u64, label: String, score: f64 }}"),
            5 => format!("impl FixtureRecord{i} {{ pub fn new(id: u64) -> Self {{ Self {{ id, label: String::new(), score: 0.0 }} }} }}"),
            6 => format!("pub fn process_record_{i}(input: &str) -> usize {{ input.len() }}"),
            7 => "    match input.trim() { \"\" => 0, \"ready\" => 1, _ => input.len(), }".to_string(),
            8 => format!("// NOTE(fixture): deterministic line {i} intentionally repeats patterns."),
            9 => format!("pub const FIXTURE_{i}: u64 = {};", (i as u64).wrapping_mul(31)),
            10 => String::new(),
            _ => format!("    let checksum_{i} = ({i} as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);"),
        };
        out.push_str(&line);
        out.push('\n');
    }
    out
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 11
    }
}

fn registry() -> (Registry, scode_syntax::LanguageId) {
    let spec = builtin_packs().unwrap().into_iter().find(|s| s.id == "rust").unwrap();
    let (pack, _) = scode_syntax::Pack::compile(spec).unwrap();
    let mut r = Registry::new();
    r.register(pack).unwrap();
    let id = r.by_name("rust").unwrap();
    (r, id)
}

fn pct(v: &mut Vec<u128>, p: f64) -> u128 {
    v.sort_unstable();
    v[((v.len() as f64 - 1.0) * p) as usize]
}

/// One document, many sequential single-char inserts at random positions (real typing).
fn typing(text: &str, label: &str, edits: usize, seed: u64) {
    let (reg, rust) = registry();
    let mut rng = Rng(seed);
    let mut cur = text.to_string();
    let mut doc = Document::open(&reg, rust, &cur).unwrap();
    let mut clean = Vec::new();
    let mut dirty = Vec::new();
    let mut n_clean = 0usize;
    let mut n_dirty = 0usize;
    let mut full_parses_clean = 0;
    for _ in 0..edits {
        let mut pos = (rng.next() % cur.len() as u64) as usize;
        while !cur.is_char_boundary(pos) { pos += 1; }
        let had_err = doc.has_error();
        cur.insert(pos, 'x');
        let edit = input_edit(&doc_text(&doc), ByteRange { start: pos as u32, end: pos as u32 }, "x").unwrap();
        doc.edited(std::slice::from_ref(&edit));
        let t0 = Instant::now();
        let changed = doc.reparse(&cur).unwrap();
        let ns = t0.elapsed().as_nanos();
        let _ = changed.len();
        let has_err = doc.has_error();
        if has_err { dirty.push(ns); n_dirty += 1; } else { clean.push(ns); n_clean += 1; }
        if had_err { full_parses_clean += 1; }
        // revert half of the edits so the document does not drift into garbage
        if rng.next() % 2 == 0 && cur.as_bytes()[pos] == b'x' {
            let rm = input_edit(&doc_text(&doc), ByteRange { start: pos as u32, end: pos as u32 + 1 }, "").unwrap();
            doc.edited(std::slice::from_ref(&rm));
            cur.remove(pos);
            doc.reparse(&cur).unwrap();
        }
    }
    println!("{label}: edits={edits} error-tree-after={n_dirty} ({:.0}%) clean-after={n_clean} prev-had-error={full_parses_clean}", 100.0 * n_dirty as f64 / edits as f64);
    if !clean.is_empty() { println!("  result clean : p50={:.3} ms p95={:.3} ms max={:.3} ms", pct(&mut clean, 0.5) as f64 / 1e6, pct(&mut clean, 0.95) as f64 / 1e6, *clean.last().unwrap() as f64 / 1e6); }
    if !dirty.is_empty() { println!("  result error : p50={:.3} ms p95={:.3} ms max={:.3} ms", pct(&mut dirty, 0.5) as f64 / 1e6, pct(&mut dirty, 0.95) as f64 / 1e6, *dirty.last().unwrap() as f64 / 1e6); }
}

fn doc_text(doc: &Document) -> &str {
    doc.source()
}

fn fresh_parse_cost(text: &str, label: &str) {
    let (reg, rust) = registry();
    let mut v = Vec::new();
    for _ in 0..20 {
        let t0 = Instant::now();
        let d = Document::open(&reg, rust, text).unwrap();
        v.push(t0.elapsed().as_nanos());
        std::hint::black_box(&d);
    }
    println!("{label}: full fresh parse p50={:.3} ms min={:.3} ms", pct(&mut v, 0.5) as f64 / 1e6, pct(&mut v, 0.0) as f64 / 1e6);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let edits: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(300);
    for lines in [1_000usize, 10_000, 50_000] {
        let clean = rust_lines(lines);
        let mut broken = clean.clone();
        // one unterminated string early in the file: the state a user is in while typing
        let at = broken.find("input: &str").map(|p| p + 14).unwrap_or(0);
        broken.insert(at, '"');
        println!("== {lines} lines ({} KB)", clean.len() / 1024);
        fresh_parse_cost(&clean, "  fresh parse clean");
        typing(&clean, "  clean doc typing", edits, 42);
        typing(&broken, "  error doc typing (one unterminated string)", edits, 42);
    }
}
