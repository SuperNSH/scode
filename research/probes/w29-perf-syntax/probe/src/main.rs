mod alloc_tracker;
use alloc_tracker::{CountingAllocator, snapshot};
#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

use scode_proto::ByteRange;
use scode_syntax::{Document, Pack, Registry, input_edit, language_from_fn, token_kind_for_capture};
use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tree_sitter::{Parser, Query, QueryCursor, StreamingIterator};

struct SplitMix64 { state: u64 }
impl SplitMix64 {
    fn new(seed: u64) -> Self { Self { state: seed } }
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn next_usize(&mut self, bound: usize) -> usize {
        if bound == 0 { return 0; }
        let x = self.next_u64() as u128;
        ((x * bound as u128) >> 64) as usize
    }
}

fn floor_boundary(text: &str, mut off: usize) -> usize {
    off = off.min(text.len());
    while off > 0 && !text.is_char_boundary(off) { off -= 1; }
    off
}

fn rust_lines(line_count: usize) -> String {
    let mut out = String::with_capacity(line_count.saturating_mul(56));
    for i in 0..line_count {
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

fn rust_source(lines: usize) -> String {
    let mut out = String::with_capacity(lines * 40);
    let functions = lines / 6;
    for i in 0..functions {
        out.push_str(&format!("fn function_{i:04}() -> i32 {{\n    let value_{i} = {i};\n    let text = \"generated bench source {i}\";\n    // comment {i}\n    value_{i}\n}}\n"));
    }
    for _ in functions * 6..lines {
        out.push_str("// bench padding\n");
    }
    out
}

fn cpu_ticks() -> u64 {
    let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let Some(end) = s.rfind(')') else { return 0 };
    let rest: Vec<&str> = s[end + 1..].split_whitespace().collect();
    let utime: u64 = rest.get(11).and_then(|v| v.parse().ok()).unwrap_or(0);
    let stime: u64 = rest.get(12).and_then(|v| v.parse().ok()).unwrap_or(0);
    utime + stime
}

fn pct(sorted: &[u64], q: f64) -> f64 {
    if sorted.is_empty() { return 0.0; }
    let idx = ((sorted.len() as f64 * q) as usize).min(sorted.len() - 1);
    sorted[idx] as f64 / 1_000_000.0
}

fn report(name: &str, samples: &mut [u64], allocs: u64, bytes: u64, ticks: u64, n: usize) {
    samples.sort_unstable();
    let p50 = pct(samples, 0.50);
    let p95 = pct(samples, 0.95);
    let min = pct(samples, 0.0);
    let sum: u64 = samples.iter().sum();
    let mean = sum as f64 / (n.max(1) as f64) / 1_000_000.0;
    println!("RESULT {name} n={n} p50_ms={p50:.4} p95_ms={p95:.4} min_ms={min:.4} mean_ms={mean:.4} allocs_per_op={:.2} bytes_per_op={:.1} cpu_ms_per_op={:.4} cpu_ticks_per_op={:.3}",
        allocs as f64 / n.max(1) as f64, bytes as f64 / n.max(1) as f64,
        ticks as f64 * 10.0 / n.max(1) as f64, ticks as f64 / n.max(1) as f64);
}

fn measure<F: FnMut() -> u64>(name: &str, warm: usize, n: usize, mut f: F) {
    for _ in 0..warm { black_box(f()); }
    let mut samples = Vec::with_capacity(n);
    let mut allocs: u64 = 0;
    let mut bytes: u64 = 0;
    let t0 = cpu_ticks();
    let mut sum: u64 = 0;
    for _ in 0..n {
        let s0 = snapshot();
        let start = Instant::now();
        let v = f();
        let ns = start.elapsed().as_nanos() as u64;
        let d = s0.elapsed_since();
        allocs += d.alloc_count as u64;
        bytes += d.bytes_allocated as u64;
        sum = sum.wrapping_add(v);
        samples.push(ns);
    }
    black_box(sum);
    let ticks = cpu_ticks().saturating_sub(t0);
    report(name, &mut samples, allocs, bytes, ticks, n);
}

fn measure_prep<P: FnMut() -> T, T, F: FnMut(T) -> u64>(name: &str, warm: usize, n: usize, mut prep: P, mut timed: F) {
    for _ in 0..warm { let v = prep(); black_box(timed(v)); }
    let mut samples = Vec::with_capacity(n);
    let mut allocs: u64 = 0;
    let mut bytes: u64 = 0;
    let t0 = cpu_ticks();
    let mut sum: u64 = 0;
    for _ in 0..n {
        let v = prep();
        let s0 = snapshot();
        let start = Instant::now();
        let out = timed(v);
        let ns = start.elapsed().as_nanos() as u64;
        let d = s0.elapsed_since();
        allocs += d.alloc_count as u64;
        bytes += d.bytes_allocated as u64;
        sum = sum.wrapping_add(out);
        samples.push(ns);
    }
    black_box(sum);
    let ticks = cpu_ticks().saturating_sub(t0);
    report(name, &mut samples, allocs, bytes, ticks, n);
}

const REMOVALS: &[&str] = &[
    "\"(\" @punctuation.bracket\n",
    "\")\" @punctuation.bracket\n",
    "\"[\" @punctuation.bracket\n",
    "\"]\" @punctuation.bracket\n",
    "\"{\" @punctuation.bracket\n",
    "\"}\" @punctuation.bracket\n",
    "(type_arguments\n  \"<\" @punctuation.bracket\n  \">\" @punctuation.bracket)\n",
    "(type_parameters\n  \"<\" @punctuation.bracket\n  \">\" @punctuation.bracket)\n",
    "\"::\" @punctuation.delimiter\n",
    "\":\" @punctuation.delimiter\n",
    "\".\" @punctuation.delimiter\n",
    "\",\" @punctuation.delimiter\n",
    "\";\" @punctuation.delimiter\n",
    "\"*\" @operator\n",
    "\"&\" @operator\n",
    "\"'\" @operator\n",
];

fn pruned_query(src: &str) -> String {
    let mut s = src.to_string();
    for pat in REMOVALS {
        assert!(s.contains(pat), "prune pattern missing: {pat:?}");
        s = s.replace(pat, "");
    }
    s
}

fn nopred_query(src: &str) -> String {
    src.lines().map(|l| {
        if let Some(idx) = l.find("(#match?") {
            format!("{})", l[..idx].trim_end())
        } else { l.to_string() }
    }).collect::<Vec<_>>().join("\n")
}

fn registry_with_rust_spec(mutate: impl Fn(&mut scode_syntax::PackSpec)) -> (Registry, scode_syntax::LanguageId) {
    let mut specs = scode_languages::builtin_packs().unwrap();
    let rust = specs.iter_mut().find(|s| s.id == "rust").unwrap();
    mutate(rust);
    let mut reg = Registry::new();
    for spec in specs {
        let (pack, _) = Pack::compile(spec).unwrap();
        reg.register(pack).unwrap();
    }
    let id = reg.by_name("rust").unwrap();
    (reg, id)
}

fn full_tokens(doc: &Document) -> Vec<scode_syntax::EditorToken> {
    doc.highlight(ByteRange { start: 0, end: doc.len_bytes() }, Duration::from_secs(60)).tokens
}

fn clip_merge(tokens: &[scode_syntax::EditorToken], lo: u32, hi: u32) -> Vec<scode_syntax::EditorToken> {
    let mut v: Vec<_> = tokens.iter().filter_map(|t| {
        let start = t.range.start.max(lo);
        let end = t.range.end.min(hi);
        (start < end).then_some(scode_syntax::EditorToken { range: ByteRange::from_unordered(start, end), kind: t.kind })
    }).collect();
    v.sort_by(|a, b| a.range.start.cmp(&b.range.start).then_with(|| b.range.end.cmp(&a.range.end)));
    let mut out: Vec<scode_syntax::EditorToken> = Vec::with_capacity(v.len());
    for mut token in v {
        let mut action = 0u8;
        if let Some(last) = out.last_mut() {
            if token.range.start < last.range.end { token.range.start = last.range.end; }
            if token.range.start >= token.range.end { action = 2; }
            else if last.kind == token.kind && last.range.end == token.range.start { last.range.end = token.range.end; action = 1; }
        }
        if action == 0 { out.push(token); }
    }
    out
}

fn main() {
    let load0 = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!("LOAD_START {load0}");
    let dense = rust_lines(1000);
    let sparse = rust_source(1000);
    println!("FIXTURE dense_rust_lines_1000 bytes={} sparse_rust_source_1000 bytes={}", dense.len(), sparse.len());

    let specs = scode_languages::builtin_packs().unwrap();
    let rust_spec = specs.iter().find(|s| s.id == "rust").unwrap().clone();
    let json_spec = specs.iter().find(|s| s.id == "json").unwrap().clone();
    let grammar = rust_spec.grammar.clone();
    let hl = rust_spec.highlights_query.clone();
    let folds_src = rust_spec.folds_query.clone().unwrap();
    let brackets_src = rust_spec.brackets_query.clone().unwrap();
    let pruned = pruned_query(&hl);
    let nopred = nopred_query(&hl);
    println!("QUERY rust_highlights bytes={} folds bytes={} brackets bytes={} pruned bytes={} nopred bytes={} json_highlights bytes={}",
        hl.len(), folds_src.len(), brackets_src.len(), pruned.len(), nopred.len(), json_spec.highlights_query.len());

    {
        let t = Instant::now();
        let q = Query::new(&grammar, &hl).unwrap();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        println!("COLD first_query_new_highlights_ms={ms:.4} patterns={}", q.pattern_count());
        black_box(q.pattern_count());
    }

    let q_full = Query::new(&grammar, &hl).unwrap();
    let q_pruned = Query::new(&grammar, &pruned).unwrap();
    let q_nopred = Query::new(&grammar, &nopred).unwrap();
    let q_folds = Query::new(&grammar, &folds_src).unwrap();
    let q_brackets = Query::new(&grammar, &brackets_src).unwrap();
    let json_grammar = json_spec.grammar.clone();
    let q_json = Query::new(&json_grammar, &json_spec.highlights_query).unwrap();
    println!("STATS patterns full={} pruned={} nopred={} folds={} brackets={} json_hl={}",
        q_full.pattern_count(), q_pruned.pattern_count(), q_nopred.pattern_count(), q_folds.pattern_count(), q_brackets.pattern_count(), q_json.pattern_count());
    for name in q_full.capture_names() {
        let kind = token_kind_for_capture(name);
        println!("CAPTURE {name} -> {}", kind.map(|k| k.name()).unwrap_or("NONE"));
    }

    let mut registry = Registry::new();
    scode_languages::register_all(&mut registry).unwrap();
    let rust_id = registry.by_name("rust").unwrap();

    // Equivalence checks (untimed)
    {
        let a = Document::open(&registry, rust_id, &dense).unwrap();
        let ta = full_tokens(&a);
        let (reg_p, id_p) = registry_with_rust_spec(|s| { s.highlights_query = pruned_query(&s.highlights_query); });
        let b = Document::open(&reg_p, id_p, &dense).unwrap();
        let tb = full_tokens(&b);
        println!("EQUIV pruned_tokens_equal_dense {} full_count={} pruned_count={}", ta == tb, ta.len(), tb.len());
        let a2 = Document::open(&registry, rust_id, &sparse).unwrap();
        let b2 = Document::open(&reg_p, id_p, &sparse).unwrap();
        println!("EQUIV pruned_tokens_equal_sparse {} full_count={} pruned_count={}", full_tokens(&a2) == full_tokens(&b2), full_tokens(&a2).len(), full_tokens(&b2).len());
        let (reg_l, id_l) = registry_with_rust_spec(|s| { s.folds_query = None; s.brackets_query = None; });
        let c = Document::open(&reg_l, id_l, &dense).unwrap();
        println!("EQUIV lazy_hlonly_tokens_equal_dense {}", full_tokens(&c) == ta);
        let (reg_n, id_n) = registry_with_rust_spec(|s| { s.highlights_query = nopred_query(&s.highlights_query); });
        let d = Document::open(&reg_n, id_n, &dense).unwrap();
        let td = full_tokens(&d);
        println!("EQUIV nopredicates_tokens_equal_dense {} (expected false; cost-only variant) nopred_count={} full_count={}", td == ta, td.len(), ta.len());
    }
    {
        let mut check = |label: &str, base: &str, pos: usize, ins: &str| {
            let pos = floor_boundary(base, pos);
            let mut nt = base.to_string();
            nt.insert_str(pos, ins);
            let edit = input_edit(base, ByteRange { start: pos as u32, end: pos as u32 }, ins).unwrap();
            let mut doc = Document::open(&registry, rust_id, base).unwrap();
            doc.edited(&[edit]);
            doc.reparse(&nt).unwrap();
            let fresh = Document::open(&registry, rust_id, &nt).unwrap();
            println!("EQUIV sexp_incremental_eq_fresh {label} {} has_error={} changed_tokens_eq={}", doc.sexp() == fresh.sexp(), doc.has_error(), full_tokens(&doc) == full_tokens(&fresh));
        };
        check("pos0_insert_x", &dense, 0, "x");
        check("pos50_insert_x", &dense, dense.len() / 2, "x");
        check("pos99_insert_x", &dense, dense.len() * 99 / 100, "x");
        check("unterminated_block_comment", &dense, 10, "/*");
        check("unterminated_string", &dense, 20, "\"abc");
    }
    {
        let pos = dense.len() / 2;
        let pos = floor_boundary(&dense, pos);
        let mut nt = dense.clone();
        nt.insert(pos, 'x');
        let edit = input_edit(&dense, ByteRange { start: pos as u32, end: pos as u32 }, "x").unwrap();
        let mut doc = Document::open(&registry, rust_id, &dense).unwrap();
        doc.edited(&[edit]);
        doc.reparse(&nt).unwrap();
        let full = full_tokens(&doc);
        let block_start = (pos / 4096 * 4096) as u32;
        let block_end = ((pos / 4096 + 1) * 4096).min(nt.len()) as u32;
        let blk = doc.highlight(ByteRange { start: block_start, end: block_end }, Duration::from_secs(60));
        let expected = clip_merge(&full, block_start, block_end);
        println!("EQUIV block_highlight_eq_clipped_full {} block_tokens={} expected={} complete={}", blk.tokens == expected, blk.tokens.len(), expected.len(), blk.complete);
    }
    println!("STATS parallel_pattern_counts_check full={} folds={} brackets={} (see reg_parallel atoms checksums)", q_full.pattern_count(), q_folds.pattern_count(), q_brackets.pattern_count());

    // Oracles
    measure("oracle_to_vec_dense55k", 3, 200, || { let v = dense.as_bytes().to_vec(); black_box(&v); (v[0] as u64) + (v[v.len() / 2] as u64) + (v[v.len() - 1] as u64) });
    measure("oracle_memchr_count_newlines_dense55k", 3, 200, || memchr::memchr_iter(b'\n', dense.as_bytes()).count() as u64);
    measure("oracle_to_vec_highlights3.6k", 3, 500, || hl.as_bytes().to_vec().len() as u64);
    measure("oracle_arc_from_dense55k", 3, 200, || Arc::<str>::from(dense.as_str()).len() as u64);

    // Register atoms
    measure("reg_builtin_packs_full", 3, 100, || {
        let v = scode_languages::builtin_packs().unwrap();
        v.iter().map(|s| s.highlights_query.len() as u64).sum()
    });
    measure("reg_spec_clone_rust", 3, 200, || {
        let s = rust_spec.clone();
        s.highlights_query.len() as u64 + s.id.len() as u64
    });
    measure("reg_language_from_fn_rust", 3, 200, || language_from_fn(tree_sitter_rust::LANGUAGE).abi_version() as u64);
    measure("reg_query_new_empty", 3, 200, || {
        match Query::new(&grammar, "") { Ok(q) => q.pattern_count() as u64, Err(e) => 1000 + e.row as u64 }
    });
    measure("reg_hc_new_highlights", 3, 30, || {
        let c = tree_sitter_highlight::HighlightConfiguration::new(grammar.clone(), "rust", &hl, "", "").unwrap();
        c.query.pattern_count() as u64 + c.query.capture_names().len() as u64
    });
    measure("reg_query_new_highlights_direct", 3, 30, || {
        let q = Query::new(&grammar, &hl).unwrap();
        q.pattern_count() as u64 + q.capture_names().len() as u64
    });
    measure("reg_query_new_highlights_pruned", 3, 30, || {
        let q = Query::new(&grammar, &pruned).unwrap();
        q.pattern_count() as u64 + q.capture_names().len() as u64
    });
    measure("reg_query_new_highlights_nopredicates", 3, 30, || {
        let q = Query::new(&grammar, &nopred).unwrap();
        q.pattern_count() as u64
    });
    measure("reg_query_new_folds", 3, 30, || Query::new(&grammar, &folds_src).unwrap().pattern_count() as u64);
    measure("reg_query_new_brackets", 3, 30, || Query::new(&grammar, &brackets_src).unwrap().pattern_count() as u64);
    measure("reg_query_new_json_highlights", 3, 30, || Query::new(&json_grammar, &json_spec.highlights_query).unwrap().pattern_count() as u64);
    measure("reg_capture_kinds_map", 3, 200, || {
        q_full.capture_names().iter().map(|n| token_kind_for_capture(*n).map(|k| k.name().len()).unwrap_or(0)).sum::<usize>() as u64
    });
    measure_prep("reg_pack_compile_full", 3, 30, || rust_spec.clone(), |spec| {
        let (pack, w) = Pack::compile(spec).unwrap();
        pack.highlights.pattern_count() as u64 + w.len() as u64
    });
    measure_prep("reg_pack_compile_lazy_hlonly", 3, 30, || {
        let mut s = rust_spec.clone(); s.folds_query = None; s.brackets_query = None; s
    }, |spec| {
        let (pack, w) = Pack::compile(spec).unwrap();
        pack.highlights.pattern_count() as u64 + w.len() as u64
    });
    measure_prep("reg_pack_compile_pruned_full", 3, 30, || {
        let mut s = rust_spec.clone(); s.highlights_query = pruned.clone(); s
    }, |spec| {
        let (pack, w) = Pack::compile(spec).unwrap();
        pack.highlights.pattern_count() as u64 + w.len() as u64
    });
    measure_prep("reg_pack_compile_pruned_lazy", 3, 30, || {
        let mut s = rust_spec.clone(); s.highlights_query = pruned.clone(); s.folds_query = None; s.brackets_query = None; s
    }, |spec| {
        let (pack, w) = Pack::compile(spec).unwrap();
        pack.highlights.pattern_count() as u64 + w.len() as u64
    });
    measure_prep("reg_register_only_full", 3, 30, || {
        Pack::compile(rust_spec.clone()).unwrap().0
    }, |pack| {
        let mut r = Registry::new();
        let w = r.register(pack).unwrap();
        r.len() as u64 + w.len() as u64
    });
    measure("reg_register_all_both_packs", 3, 30, || {
        let mut r = Registry::new();
        let w = scode_languages::register_all(&mut r).unwrap();
        r.len() as u64 + w.len() as u64
    });
    measure("reg_parallel_3queries_full", 3, 30, || {
        std::thread::scope(|s| {
            let jobs: Vec<(tree_sitter::Language, String)> = vec![
                (grammar.clone(), hl.clone()),
                (grammar.clone(), folds_src.clone()),
                (grammar.clone(), brackets_src.clone()),
            ];
            let handles: Vec<_> = jobs.into_iter().map(|(g, src)| s.spawn(move || Query::new(&g, &src).unwrap().pattern_count())).collect();
            handles.into_iter().map(|h| h.join().unwrap()).sum::<usize>() as u64
        })
    });
    measure("reg_parallel_3queries_pruned", 3, 30, || {
        std::thread::scope(|s| {
            let jobs: Vec<(tree_sitter::Language, String)> = vec![
                (grammar.clone(), pruned.clone()),
                (grammar.clone(), folds_src.clone()),
                (grammar.clone(), brackets_src.clone()),
            ];
            let handles: Vec<_> = jobs.into_iter().map(|(g, src)| s.spawn(move || Query::new(&g, &src).unwrap().pattern_count())).collect();
            handles.into_iter().map(|h| h.join().unwrap()).sum::<usize>() as u64
        })
    });
    measure("reg_parallel_all5_queries_bothpacks", 3, 30, || {
        std::thread::scope(|s| {
            let jhl = json_spec.highlights_query.clone();
            let jfolds = json_spec.folds_query.clone().unwrap();
            let handles: Vec<_> = vec![
                (grammar.clone(), hl.clone()), (grammar.clone(), folds_src.clone()), (grammar.clone(), brackets_src.clone()),
                (json_grammar.clone(), jhl), (json_grammar.clone(), jfolds),
            ].into_iter().map(|(g, src)| s.spawn(move || Query::new(&g, &src).unwrap().pattern_count())).collect();
            handles.into_iter().map(|h| h.join().unwrap()).sum::<usize>() as u64
        })
    });
    measure("reg_query_bypass_hc_direct_plus_capturekinds", 3, 30, || {
        let q = Query::new(&grammar, &hl).unwrap();
        let n = q.capture_names().iter().map(|nm| token_kind_for_capture(*nm).map(|k| k.name().len()).unwrap_or(0)).sum::<usize>();
        q.pattern_count() as u64 + n as u64
    });

    // Reparse prep helpers
    let mut rng_positions: Vec<usize> = Vec::new();
    {
        let mut rng = SplitMix64::new(42);
        for _ in 0..320 { rng_positions.push(floor_boundary(&dense, rng.next_usize(dense.len().max(1)))); }
    }
    let mk_edit_doc = |text: &str, pos: usize, reg: &Registry, id: scode_syntax::LanguageId| -> (Document, String, scode_syntax::InputEdit) {
        let doc = Document::open(reg, id, text).unwrap();
        let mut nt = text.to_string();
        nt.insert(pos, 'x');
        let edit = input_edit(text, ByteRange { start: pos as u32, end: pos as u32 }, "x").unwrap();
        (doc, nt, edit)
    };

    {
        let mut rng = SplitMix64::new(42);
        let mut rows: Vec<(u32, bool, f64)> = Vec::new();
        for _ in 0..320 {
            let pos = floor_boundary(&dense, rng.next_usize(dense.len().max(1)));
            let (mut doc, nt, edit) = mk_edit_doc(&dense, pos, &registry, rust_id);
            let t = Instant::now();
            doc.edited(&[edit]);
            doc.reparse(&nt).unwrap();
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            rows.push(((pos * 100 / dense.len().max(1)) as u32, doc.has_error(), ms));
        }
        for q in [0u32, 25, 50, 75] {
            for err in [false, true] {
                let mut v: Vec<f64> = rows.iter().filter(|(p, e, _)| *p >= q && *p < q + 25 && *e == err).map(|r| r.2).collect();
                if v.is_empty() { continue; }
                v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let n = v.len();
                let mean = v.iter().sum::<f64>() / n as f64;
                let slow = v.iter().filter(|x| **x > 4.0).count();
                println!("DIAG quartile={q} has_error={err} n={n} p50_ms={:.4} mean_ms={mean:.4} max_ms={:.4} slow_gt4ms={slow}", v[n / 2], v[n - 1]);
            }
        }
        let slow_err = rows.iter().filter(|r| r.2 > 4.0 && r.1).count();
        let slow_ok = rows.iter().filter(|r| r.2 > 4.0 && !r.1).count();
        println!("DIAG slow_gt4ms total={} with_error={} without_error={} of {} positions", slow_err + slow_ok, slow_err, slow_ok, rows.len());
        {
            let pos = dense.find("\npub fn process_record").unwrap() + 1;
            let mut nt = dense.clone();
            nt.insert_str(pos, "/*");
            let edit = input_edit(&dense, ByteRange { start: pos as u32, end: pos as u32 }, "/*").unwrap();
            let mut doc = Document::open(&registry, rust_id, &dense).unwrap();
            doc.edited(&[edit]);
            doc.reparse(&nt).unwrap();
            let fresh = Document::open(&registry, rust_id, &nt).unwrap();
            println!("EQUIV proper_unterminated_comment_sexp_eq {} has_error={}", doc.sexp() == fresh.sexp(), doc.has_error());
        }
    }
    {
        let mut run_diag = |name: &str, mut f: Box<dyn FnMut() -> (u64, u64) + '_>| {
            let mut samples: Vec<u64> = Vec::new();
            let mut sum: u64 = 0;
            for _ in 0..3 { let (ns, c) = f(); sum = sum.wrapping_add(c + ns); }
            for _ in 0..30 { let (ns, c) = f(); sum = sum.wrapping_add(c); samples.push(ns); }
            black_box(sum);
            samples.sort_unstable();
            println!("DIAG2 {name} n=30 p50_ms={:.4} min_ms={:.4} mean_ms={:.4}", samples[15] as f64 / 1e6, samples[0] as f64 / 1e6, samples.iter().sum::<u64>() as f64 / 30.0 / 1e6);
        };
        run_diag("edited_clean_pos50", Box::new(|| {
            let pos = floor_boundary(&dense, dense.len() / 2);
            let (mut doc, _nt, edit) = mk_edit_doc(&dense, pos, &registry, rust_id);
            let t = Instant::now();
            doc.edited(&[edit]);
            (t.elapsed().as_nanos() as u64, doc.pending_edit_count() as u64)
        }));
        run_diag("reparse_clean_pos50_edited_plus_reparse", Box::new(|| {
            let pos = floor_boundary(&dense, dense.len() / 2);
            let (mut doc, nt, edit) = mk_edit_doc(&dense, pos, &registry, rust_id);
            let t = Instant::now();
            doc.edited(&[edit]);
            let ch = doc.reparse(&nt).unwrap();
            (t.elapsed().as_nanos() as u64, ch.len() as u64)
        }));
        run_diag("reparse_error_pos0_edited_plus_reparse", Box::new(|| {
            let (mut doc, nt, edit) = mk_edit_doc(&dense, 0, &registry, rust_id);
            let t = Instant::now();
            doc.edited(&[edit]);
            let ch = doc.reparse(&nt).unwrap();
            (t.elapsed().as_nanos() as u64, ch.len() as u64 + if doc.has_error() { 100 } else { 0 })
        }));
        run_diag("hl_full_clean", Box::new(|| {
            let doc = Document::open(&registry, rust_id, &dense).unwrap();
            let t = Instant::now();
            let b = doc.highlight(ByteRange { start: 0, end: doc.len_bytes() }, Duration::from_secs(60));
            (t.elapsed().as_nanos() as u64, b.tokens.len() as u64)
        }));
        run_diag("folds_full_dense", Box::new(|| {
            let doc = Document::open(&registry, rust_id, &dense).unwrap();
            let t = Instant::now();
            let n = doc.folds().unwrap().len();
            (t.elapsed().as_nanos() as u64, n as u64)
        }));
        run_diag("brackets_cached_first_brace", Box::new(|| {
            let doc = Document::open(&registry, rust_id, &dense).unwrap();
            let off = dense.find('{').unwrap() as u32;
            let _ = doc.brackets_at(off).unwrap();
            let t = Instant::now();
            let r = doc.brackets_at(off).unwrap();
            (t.elapsed().as_nanos() as u64, r.map(|p| p.1.start as u64).unwrap_or(0))
        }));
        run_diag("doc_drop_dense", Box::new(|| {
            let doc = Document::open(&registry, rust_id, &dense).unwrap();
            let t = Instant::now();
            drop(doc);
            (t.elapsed().as_nanos() as u64, 1)
        }));
        {
            let pos = floor_boundary(&dense, dense.len() / 2);
            let (_d, _nt, edit) = mk_edit_doc(&dense, pos, &registry, rust_id);
            let mut doc = _d;
            doc.edited(&[edit]);
            let t = Instant::now();
            for _ in 0..100 { doc.edited(&[edit]); }
            let per = t.elapsed().as_secs_f64() * 1000.0 / 100.0;
            println!("DIAG2 edited_repeat_same_doc_per_call_ms={per:.4} pending={}", doc.pending_edit_count());
        }
    }
    {
        let mut run_diag3 = |name: &str, mut f: Box<dyn FnMut() -> (u64, u64) + '_>| {
            let mut samples: Vec<u64> = Vec::new();
            let mut sum: u64 = 0;
            for _ in 0..3 { let (ns, c) = f(); sum = sum.wrapping_add(c + ns); }
            for _ in 0..30 { let (ns, c) = f(); sum = sum.wrapping_add(c); samples.push(ns); }
            black_box(sum);
            samples.sort_unstable();
            println!("DIAG3 {name} n=30 p50_ms={:.4} min_ms={:.4} mean_ms={:.4}", samples[15] as f64 / 1e6, samples[0] as f64 / 1e6, samples.iter().sum::<u64>() as f64 / 30.0 / 1e6);
        };
        run_diag3("seeded_parse_pos50", Box::new(|| {
            let mut p = Parser::new(); p.set_language(&grammar).unwrap();
            let mut old = p.parse(&dense, None).unwrap();
            let pos = floor_boundary(&dense, dense.len() / 2);
            let edit = input_edit(&dense, ByteRange { start: pos as u32, end: pos as u32 }, "x").unwrap();
            old.edit(&edit);
            let mut nt = dense.clone(); nt.insert(pos, 'x');
            let t = Instant::now();
            let tree = p.parse(&nt, Some(&old)).unwrap();
            (t.elapsed().as_nanos() as u64, tree.root_node().child_count() as u64)
        }));
        run_diag3("seeded_parse_pos0_error", Box::new(|| {
            let mut p = Parser::new(); p.set_language(&grammar).unwrap();
            let mut old = p.parse(&dense, None).unwrap();
            let edit = input_edit(&dense, ByteRange { start: 0, end: 0 }, "x").unwrap();
            old.edit(&edit);
            let mut nt = dense.clone(); nt.insert(0, 'x');
            let t = Instant::now();
            let tree = p.parse(&nt, Some(&old)).unwrap();
            (t.elapsed().as_nanos() as u64, if tree.root_node().has_error() { 100 } else { 0 })
        }));
        run_diag3("changed_ranges_seeded_pos50", Box::new(|| {
            let mut p = Parser::new(); p.set_language(&grammar).unwrap();
            let mut old = p.parse(&dense, None).unwrap();
            let pos = floor_boundary(&dense, dense.len() / 2);
            let edit = input_edit(&dense, ByteRange { start: pos as u32, end: pos as u32 }, "x").unwrap();
            old.edit(&edit);
            let mut nt = dense.clone(); nt.insert(pos, 'x');
            let new = p.parse(&nt, Some(&old)).unwrap();
            let t = Instant::now();
            let n = old.changed_ranges(&new).count();
            (t.elapsed().as_nanos() as u64, n as u64)
        }));
        run_diag3("changed_ranges_unshared_pos50", Box::new(|| {
            let mut p = Parser::new(); p.set_language(&grammar).unwrap();
            let mut old = p.parse(&dense, None).unwrap();
            let pos = floor_boundary(&dense, dense.len() / 2);
            let edit = input_edit(&dense, ByteRange { start: pos as u32, end: pos as u32 }, "x").unwrap();
            old.edit(&edit);
            let mut nt = dense.clone(); nt.insert(pos, 'x');
            let new = p.parse(&nt, None).unwrap();
            let t = Instant::now();
            let n = old.changed_ranges(&new).count();
            (t.elapsed().as_nanos() as u64, n as u64)
        }));
        run_diag3("fresh_parse_pos50_text", Box::new(|| {
            let mut p = Parser::new(); p.set_language(&grammar).unwrap();
            let pos = floor_boundary(&dense, dense.len() / 2);
            let mut nt = dense.clone(); nt.insert(pos, 'x');
            let t = Instant::now();
            let tree = p.parse(&nt, None).unwrap();
            (t.elapsed().as_nanos() as u64, tree.root_node().child_count() as u64)
        }));
    }
    measure("reparse_input_edit_mid", 3, 200, || {
        let pos = dense.len() / 2;
        input_edit(&dense, ByteRange { start: pos as u32, end: pos as u32 }, "x").unwrap().new_end_byte as u64
    });
    measure("reparse_input_edit_end", 3, 200, || {
        let pos = dense.len() as u32;
        input_edit(&dense, ByteRange { start: pos, end: pos }, "x").unwrap().new_end_byte as u64
    });
    measure("reparse_parser_new_setlang", 3, 200, || {
        let mut p = Parser::new();
        p.set_language(&grammar).unwrap();
        grammar.abi_version() as u64
    });
    measure("reparse_querycursor_new", 3, 1000, || {
        let c = QueryCursor::new();
        black_box(&c);
        1
    });
    measure_prep("reparse_open_full_dense", 3, 60, || (), |_| {
        let d = Document::open(&registry, rust_id, &dense).unwrap();
        d.parse_count() + d.len_bytes() as u64
    });
    measure_prep("reparse_edited_only", 3, 60, || {
        let pos = dense.len() / 2;
        let (doc, _nt, edit) = mk_edit_doc(&dense, floor_boundary(&dense, pos), &registry, rust_id);
        (doc, edit)
    }, |(mut doc, edit)| {
        doc.edited(&[edit]);
        doc.pending_edit_count() as u64
    });
    measure_prep("reparse_only_seeded_after_edited_prep", 3, 60, || {
        let pos = dense.len() / 2;
        let (mut doc, nt, edit) = mk_edit_doc(&dense, floor_boundary(&dense, pos), &registry, rust_id);
        doc.edited(&[edit]);
        (doc, nt)
    }, |(mut doc, nt)| {
        let ch = doc.reparse(&nt).unwrap();
        ch.len() as u64 + doc.parse_count()
    });
    {
        let positions = std::sync::Arc::new(rng_positions.clone());
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let reg = &registry;
        measure_prep("reparse_edited_plus_reparse_harness_dense", 3, 120, || {
            let n = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let pos = positions[n % positions.len()];
            mk_edit_doc(&dense, pos, reg, rust_id)
        }, |(mut doc, nt, edit)| {
            doc.edited(&[edit]);
            let ch = doc.reparse(&nt).unwrap();
            ch.len() as u64 + doc.parse_count()
        });
    }
    measure_prep("reparse_fresh_no_pending", 3, 60, || {
        let pos = dense.len() / 2;
        let pos = floor_boundary(&dense, pos);
        let mut nt = dense.clone();
        nt.insert(pos, 'x');
        (Document::open(&registry, rust_id, &dense).unwrap(), nt)
    }, |(mut doc, nt)| {
        let ch = doc.reparse(&nt).unwrap();
        ch.len() as u64 + doc.parse_count()
    });
    measure_prep("reparse_error_redo_unterminated_comment", 3, 30, || {
        let pos = dense.find("\npub fn process_record").unwrap() + 1;
        let mut nt = dense.clone();
        nt.insert_str(pos, "/*");
        let edit = input_edit(&dense, ByteRange { start: pos as u32, end: pos as u32 }, "/*").unwrap();
        (Document::open(&registry, rust_id, &dense).unwrap(), nt, edit)
    }, |(mut doc, nt, edit)| {
        doc.edited(&[edit]);
        let ch = doc.reparse(&nt).unwrap();
        ch.len() as u64 + (if doc.has_error() { 100 } else { 0 })
    });
    for (label, frac) in [("pos0", 0usize), ("pos25", 25usize), ("pos50", 50usize), ("pos75", 75usize), ("pos99", 99usize)] {
        let pos = floor_boundary(&dense, dense.len() * frac / 100);
        measure_prep(&format!("reparse_stratum_{label}"), 3, 40, || mk_edit_doc(&dense, pos, &registry, rust_id), |(mut doc, nt, edit)| {
            doc.edited(&[edit]);
            doc.reparse(&nt).unwrap().len() as u64
        });
    }
    {
        let p_str = dense.find("\"ready\"").unwrap() + 2;
        let p_com = dense.find("// NOTE").unwrap() + 3;
        let p_id = dense.find("process_record").unwrap() + 3;
        for (label, pos) in [("in_string", p_str), ("in_comment", p_com), ("in_identifier", p_id)] {
            measure_prep(&format!("reparse_{label}"), 3, 40, || mk_edit_doc(&dense, pos, &registry, rust_id), |(mut doc, nt, edit)| {
                doc.edited(&[edit]);
                doc.reparse(&nt).unwrap().len() as u64
            });
        }
    }
    {
        let mut rng = SplitMix64::new(42);
        let positions: Vec<usize> = (0..320).map(|_| floor_boundary(&sparse, rng.next_usize(sparse.len().max(1)))).collect();
        let positions = std::sync::Arc::new(positions);
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        measure_prep("reparse_edited_plus_reparse_sparse", 3, 120, || {
            let n = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let pos = positions[n % positions.len()];
            mk_edit_doc(&sparse, pos, &registry, rust_id)
        }, |(mut doc, nt, edit)| {
            doc.edited(&[edit]);
            doc.reparse(&nt).unwrap().len() as u64
        });
    }
    // Raw tree-sitter atoms
    {
        let mut parser = Parser::new();
        parser.set_language(&grammar).unwrap();
        let nt = {
            let mut s = dense.clone();
            let p = floor_boundary(&dense, dense.len() / 2);
            s.insert(p, 'x');
            s
        };
        measure("reparse_fresh_parse_reused_parser", 3, 60, || {
            let tree = parser.parse(&nt, None).unwrap();
            tree.root_node().child_count() as u64
        });
        let chunks: Vec<&[u8]> = nt.as_bytes().chunks(4096).collect();
        measure("reparse_fresh_parse_with_chunks4k", 3, 60, || {
            let mut cb = |offset: usize, _point: tree_sitter::Point| -> &[u8] {
                if offset >= nt.len() { return &[]; }
                let idx = (offset / 4096).min(chunks.len() - 1);
                &chunks[idx][offset - idx * 4096..]
            };
            let tree = parser.parse_with_options(&mut cb, None, None).unwrap();
            tree.root_node().child_count() as u64
        });
    }
    measure_prep("reparse_incremental_parse_raw", 3, 60, || {
        let mut p = Parser::new();
        p.set_language(&grammar).unwrap();
        let mut tree = p.parse(&dense, None).unwrap();
        let pos = floor_boundary(&dense, dense.len() / 2);
        let edit = input_edit(&dense, ByteRange { start: pos as u32, end: pos as u32 }, "x").unwrap();
        tree.edit(&edit);
        let mut nt = dense.clone();
        nt.insert(pos, 'x');
        (p, tree, nt)
    }, |(mut p, old, nt)| {
        let tree = p.parse(&nt, Some(&old)).unwrap();
        tree.root_node().child_count() as u64
    });
    measure_prep("reparse_changed_ranges_raw", 3, 200, || {
        let mut p = Parser::new();
        p.set_language(&grammar).unwrap();
        let mut old = p.parse(&dense, None).unwrap();
        let pos = floor_boundary(&dense, dense.len() / 2);
        let edit = input_edit(&dense, ByteRange { start: pos as u32, end: pos as u32 }, "x").unwrap();
        old.edit(&edit);
        let mut nt = dense.clone();
        nt.insert(pos, 'x');
        let new = p.parse(&nt, None).unwrap();
        (old, new)
    }, |(old, new)| old.changed_ranges(&new).count() as u64);

    measure_prep("reparse_changed_ranges_seeded", 3, 200, || {
        let mut p = Parser::new();
        p.set_language(&grammar).unwrap();
        let mut old = p.parse(&dense, None).unwrap();
        let pos = floor_boundary(&dense, dense.len() / 2);
        let edit = input_edit(&dense, ByteRange { start: pos as u32, end: pos as u32 }, "x").unwrap();
        old.edit(&edit);
        let mut nt = dense.clone();
        nt.insert(pos, 'x');
        let new = p.parse(&nt, Some(&old)).unwrap();
        (old, new)
    }, |(old, new)| old.changed_ranges(&new).count() as u64);
    measure_prep("folds_single_pass_raw_noguard", 3, 30, || {
        let mut p = Parser::new();
        p.set_language(&grammar).unwrap();
        let tree = p.parse(&dense, None).unwrap();
        (p, tree)
    }, |(p, tree)| {
        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(&q_folds, tree.root_node(), dense.as_bytes());
        let mut n = 0u64;
        while let Some(m) = matches.next() {
            for c in m.captures() {
                if q_folds.capture_names().get(c.index as usize).is_some_and(|name| *name == "fold") { n += 1; }
            }
        }
        std::mem::forget(tree);
        std::mem::forget(p);
        n
    });
    // Highlight / folds / brackets after reparse
    measure_prep("hl_full_clean_dense", 3, 30, || Document::open(&registry, rust_id, &dense).unwrap(), |doc| {
        let b = doc.highlight(ByteRange { start: 0, end: doc.len_bytes() }, Duration::from_secs(60));
        b.tokens.len() as u64 + b.complete as u64
    });
    measure_prep("hl_full_after_reparse_dense", 3, 30, || {
        let pos = floor_boundary(&dense, dense.len() / 2);
        let (mut doc, nt, edit) = mk_edit_doc(&dense, pos, &registry, rust_id);
        doc.edited(&[edit]);
        doc.reparse(&nt).unwrap();
        (doc, pos)
    }, |(doc, _pos)| {
        let b = doc.highlight(ByteRange { start: 0, end: doc.len_bytes() }, Duration::from_secs(60));
        b.tokens.len() as u64
    });
    measure_prep("hl_changed_block4k_after_reparse", 3, 60, || {
        let pos = floor_boundary(&dense, dense.len() / 2);
        let (mut doc, nt, edit) = mk_edit_doc(&dense, pos, &registry, rust_id);
        doc.edited(&[edit]);
        doc.reparse(&nt).unwrap();
        let bs = (pos / 4096 * 4096) as u32;
        let be = ((pos / 4096 + 1) * 4096).min(nt.len()) as u32;
        (doc, ByteRange { start: bs, end: be })
    }, |(doc, range)| {
        let b = doc.highlight(range, Duration::from_secs(60));
        b.tokens.len() as u64
    });
    measure_prep("hl_viewport4k_after_reparse", 3, 60, || {
        let pos = floor_boundary(&dense, dense.len() / 2);
        let (mut doc, nt, edit) = mk_edit_doc(&dense, pos, &registry, rust_id);
        doc.edited(&[edit]);
        doc.reparse(&nt).unwrap();
        let bs = (pos / 4096 * 4096) as u32;
        let be = (bs + 4096).min(nt.len() as u32);
        (doc, ByteRange { start: bs, end: be })
    }, |(doc, range)| {
        let b = doc.highlight(range, Duration::from_secs(60));
        b.tokens.len() as u64
    });
    measure_prep("folds_full_dense", 3, 30, || Document::open(&registry, rust_id, &dense).unwrap(), |doc| {
        doc.folds().unwrap().len() as u64
    });
    measure_prep("folds_full_sparse", 3, 30, || Document::open(&registry, rust_id, &sparse).unwrap(), |doc| {
        doc.folds().unwrap().len() as u64
    });
    measure_prep("folds_in_4k_dense", 3, 60, || Document::open(&registry, rust_id, &dense).unwrap(), |doc| {
        doc.folds_in(ByteRange { start: 0, end: 4000 }).unwrap().len() as u64
    });
    {
        let off = dense.find('{').unwrap() as u32;
        measure_prep("brackets_at_first_brace_cold", 3, 30, || Document::open(&registry, rust_id, &dense).unwrap(), |doc| {
            doc.brackets_at(off).unwrap().map(|p| p.1.start as u64).unwrap_or(0)
        });
        measure_prep("brackets_at_cached", 3, 60, || {
            let doc = Document::open(&registry, rust_id, &dense).unwrap();
            let _ = doc.brackets_at(off).unwrap();
            doc
        }, |doc| {
            doc.brackets_at(off).unwrap().map(|p| p.1.start as u64).unwrap_or(0)
        });
    }
    {
        let (reg_n, id_n) = registry_with_rust_spec(|s| { s.highlights_query = nopred_query(&s.highlights_query); });
        measure_prep("hl_full_nopredicates_COSTONLY", 3, 30, || Document::open(&reg_n, id_n, &dense).unwrap(), |doc| {
            let b = doc.highlight(ByteRange { start: 0, end: doc.len_bytes() }, Duration::from_secs(60));
            b.tokens.len() as u64
        });
        let (reg_p, id_p) = registry_with_rust_spec(|s| { s.highlights_query = pruned_query(&s.highlights_query); });
        measure_prep("hl_full_pruned_dense", 3, 30, || Document::open(&reg_p, id_p, &dense).unwrap(), |doc| {
            let b = doc.highlight(ByteRange { start: 0, end: doc.len_bytes() }, Duration::from_secs(60));
            b.tokens.len() as u64
        });
    }

    let load1 = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!("LOAD_END {load1}");
    println!("CHECKSUM_DONE");
}