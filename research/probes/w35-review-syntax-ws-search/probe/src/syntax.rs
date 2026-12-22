use scode_syntax::{
    ByteRange, Document, EditorToken, Pack, PackAspect, PackSpec, Registry, input_edit,
};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

fn registry() -> (Registry, scode_syntax::LanguageId) {
    let mut reg = Registry::new();
    let warnings = scode_languages::register_all(&mut reg).expect("register_all");
    assert!(warnings.is_empty(), "builtin warnings {warnings:?}");
    let rust = reg.by_name("rust").expect("rust pack");
    (reg, rust)
}

fn full_tokens(doc: &Document, len: u32) -> Vec<EditorToken> {
    let batch = doc.highlight(
        ByteRange { start: 0, end: len },
        Duration::from_secs(60),
    );
    assert!(batch.complete, "full highlight incomplete");
    batch.tokens
}

fn clip_merge(tokens: &[EditorToken], lo: u32, hi: u32) -> Vec<EditorToken> {
    let mut v: Vec<EditorToken> = tokens
        .iter()
        .filter_map(|t| {
            let start = t.range.start.max(lo);
            let end = t.range.end.min(hi);
            (start < end).then_some(EditorToken {
                range: ByteRange::from_unordered(start, end),
                kind: t.kind,
            })
        })
        .collect();
    v.sort_by(|a, b| {
        a.range
            .start
            .cmp(&b.range.start)
            .then_with(|| b.range.end.cmp(&a.range.end))
    });
    let mut out: Vec<EditorToken> = Vec::with_capacity(v.len());
    for mut token in v {
        let mut action = 0u8;
        if let Some(last) = out.last_mut() {
            if token.range.start < last.range.end {
                token.range.start = last.range.end;
            }
            if token.range.start >= token.range.end {
                action = 2;
            } else if last.kind == token.kind && last.range.end == token.range.start {
                last.range.end = token.range.end;
                action = 1;
            }
        }
        if action == 0 {
            out.push(token);
        }
    }
    out
}

struct Cases {
    failures: usize,
}

impl Cases {
    fn check(&mut self, name: &str, ok: bool, detail: String) {
        if ok {
            println!("PASS {name} {detail}");
        } else {
            self.failures += 1;
            println!("FAIL {name} {detail}");
        }
    }
    fn observe(&mut self, name: &str, detail: String) {
        println!("OBSERVE {name} {detail}");
    }
}

pub fn edges() -> i32 {
    let (reg, rust) = registry();
    let mut cases = Cases { failures: 0 };
    let mut source = String::new();
    source.push_str("fn main() {\n");
    source.push_str("    let caf\u{e9}value = \"h\u{e9}llo \u{1f980}world\"; // caf\u{e9} comment \u{1f980}\n");
    source.push_str("    let other_value = caf\u{e9}value + 42;\n");
    source.push_str("}\n");
    source.push_str("fn helper() -> i32 { 7 }\n");
    let long_ident = "a".repeat(9000);
    source.push_str(&format!("fn long() {{ let {long_ident} = 1; }}\n"));
    let len = source.len() as u32;
    let doc = Document::open(&reg, rust, &source).expect("open");
    let full = full_tokens(&doc, len);
    cases.observe("full", format!("tokens={} len={len}", full.len()));
    let e_acute = source.find('\u{e9}').expect("e acute") as u32;
    let crab = source.find('\u{1f980}').expect("crab") as u32;
    let token = full.iter().find(|t| t.range.end > t.range.start + 4).copied().expect("long token");
    let ranges: Vec<(&str, u32, u32)> = vec![
        ("empty-mid", 20, 20),
        ("empty-zero", 0, 0),
        ("start-inside-e-acute", e_acute + 1, e_acute + 12),
        ("end-inside-e-acute", e_acute - 2, e_acute + 1),
        ("start-inside-crab", crab + 1, crab + 20),
        ("start-inside-crab2", crab + 2, crab + 20),
        ("start-inside-crab3", crab + 3, crab + 20),
        ("mid-token-start", token.range.start + 1, token.range.end),
        ("mid-token-end", token.range.start, token.range.end - 1),
        ("inside-token-only", token.range.start + 1, token.range.end - 1),
        ("block-boundary-cross", 4090, 8300),
        ("block-boundary-exact", 4096, 8192),
        ("past-eof", len - 5, u32::MAX),
        ("start-past-eof", len + 100, len + 200),
        ("reversed", 500, 100),
        ("whole", 0, len),
    ];
    for (name, lo, hi) in ranges {
        let batch = doc.highlight(
            ByteRange { start: lo, end: hi },
            Duration::from_secs(60),
        );
        let eff_lo = lo.min(len);
        let eff_hi = hi.min(len).max(eff_lo);
        let snapped_lo = { let mut p = eff_lo; while (p as usize) < source.len() && !source.is_char_boundary(p as usize) { p -= 1; } p };
        let snapped_hi = { let mut p = eff_hi; while (p as usize) < source.len() && !source.is_char_boundary(p as usize) { p += 1; } p };
        let expected = if eff_lo == eff_hi { clip_merge(&full, eff_lo, eff_hi) } else { clip_merge(&full, snapped_lo, snapped_hi) };
        let ok = batch.tokens == expected && batch.complete;
        let mid_char = (eff_lo < len && !source.is_char_boundary(eff_lo as usize))
            || (eff_hi < len && !source.is_char_boundary(eff_hi as usize));
        cases.check(
            name,
            ok,
            format!(
                "lo={lo} hi={hi} eff=({eff_lo},{eff_hi}) complete={} next={} tokens={} expected={} mid_char_boundary={mid_char}",
                batch.complete,
                batch.next_from,
                batch.tokens.len(),
                expected.len()
            ),
        );
        if !ok {
            cases.observe(
                name,
                format!("got={:?} expected={:?}", batch.tokens, expected),
            );
        }
        if mid_char && !batch.tokens.is_empty() {
            let first = batch.tokens[0];
            cases.observe(
                name,
                format!(
                    "first-token start={} char_boundary={}",
                    first.range.start,
                    source.is_char_boundary(first.range.start as usize)
                ),
            );
        }
    }
    let zero = doc.highlight(
        ByteRange { start: 0, end: len },
        Duration::ZERO,
    );
    cases.observe(
        "zero-budget-full",
        format!(
            "complete={} next_from={} tokens={} full_tokens={}",
            zero.complete,
            zero.next_from,
            zero.tokens.len(),
            full.len()
        ),
    );
    let tiny = doc.highlight(
        ByteRange { start: 0, end: 40 },
        Duration::ZERO,
    );
    cases.observe(
        "zero-budget-40",
        format!(
            "complete={} next_from={} tokens={}",
            tiny.complete,
            tiny.next_from,
            tiny.tokens.len()
        ),
    );
    println!("syntax-edges failures={}", cases.failures);
    if cases.failures == 0 { 0 } else { 1 }
}

fn broken_spec(mut spec: PackSpec, id: &str) -> PackSpec {
    spec.id = id.to_string();
    spec.extensions = vec!["brokentest".to_string()];
    spec.filenames = Vec::new();
    spec.line_comment = Some("/".repeat(2));
    spec.block_comment = None;
    spec.highlights_query = "(function_item (identifier) @function)".to_string();
    spec.folds_query = Some("(function_item @fold".to_string());
    spec.brackets_query = Some("(((".to_string());
    spec.lsp_recipe = None;
    spec
}

pub fn lazy() -> i32 {
    let mut cases = Cases { failures: 0 };
    let packs = scode_languages::builtin_packs().expect("builtin packs");
    let grammar = packs[0].clone();
    let (pack, warnings) = Pack::compile(broken_spec(grammar.clone(), "broken-test")).expect("compile broken");
    cases.check("compile-warnings-empty", warnings.is_empty(), format!("warnings={warnings:?}"));
    cases.check("folds-none", pack.folds().is_none(), String::new());
    cases.check("brackets-none", pack.brackets().is_none(), String::new());
    let drained = pack.drain_warnings();
    let aspects: HashSet<PackAspect> = drained.iter().map(|w| w.aspect).collect();
    cases.check(
        "drain-aspects",
        aspects.contains(&PackAspect::Folds) && aspects.contains(&PackAspect::Brackets) && drained.len() == 2,
        format!("drained={drained:?}"),
    );
    cases.check("drain-once", pack.drain_warnings().is_empty(), String::new());
    let shared = Arc::new(Pack::compile(broken_spec(grammar.clone(), "broken-concurrent")).expect("compile concurrent").0);
    let barrier = Arc::new(std::sync::Barrier::new(16));
    let mut handles = Vec::new();
    for i in 0..16 {
        let shared = Arc::clone(&shared);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            if i % 2 == 0 {
                let _ = shared.folds();
                let _ = shared.brackets();
            } else {
                let _ = shared.brackets();
                let _ = shared.folds();
            }
        }));
    }
    for h in handles {
        h.join().expect("worker");
    }
    let drained = shared.drain_warnings();
    cases.check(
        "concurrent-drain-exactly-two",
        drained.len() == 2,
        format!("drained={} {drained:?}", drained.len()),
    );
    let mut bad = broken_spec(grammar.clone(), "bad-highlights");
    bad.highlights_query = "(((".to_string();
    bad.folds_query = None;
    bad.brackets_query = None;
    match Pack::compile(bad) {
        Ok(_) => cases.check("broken-highlights-refused", false, "compiled ok".to_string()),
        Err(e) => cases.check("broken-highlights-refused", e.code.as_str() == "E_PARSE", format!("code={} msg={}", e.code.as_str(), e.message)),
    }
    let mut empty_folds = broken_spec(grammar.clone(), "empty-folds");
    empty_folds.folds_query = Some(String::new());
    empty_folds.brackets_query = None;
    let (pack2, _w) = Pack::compile(empty_folds).expect("compile empty folds");
    let drained2 = pack2.drain_warnings();
    cases.check(
        "no-first-use-no-warning",
        drained2.is_empty(),
        format!("before_use={drained2:?}"),
    );
    let is_none = pack2.folds().is_none();
    let drained3 = pack2.drain_warnings();
    cases.check(
        "empty-folds-query-warns-on-first-use",
        is_none && drained3.len() == 1 && drained3[0].message.contains("no patterns"),
        format!("none={is_none} drained={drained3:?}"),
    );
    let mut reg2 = Registry::new();
    let (pack3, _w) = Pack::compile(broken_spec(grammar.clone(), "broken-test")).expect("compile broken 3");
    reg2.register(pack3).expect("register");
    let lang = reg2.by_name("broken-test").expect("id");
    let source = "fn f() { let x = (1); }\n";
    let doc = Document::open(&reg2, lang, source).expect("open broken");
    cases.check("late-open-folds-empty", doc.folds().expect("folds").is_empty(), String::new());
    let open = source.find("(1)").expect("paren") as u32;
    let pair = doc.brackets_at(open).expect("brackets");
    cases.check("late-open-brackets-scanner-fallback", pair.is_some(), format!("pair={pair:?}"));
    let (reg, rust) = registry();
    let base = "fn main() { let value = 1; }\n";
    let at = base.find("value").expect("value") as u32;
    let mut model = base.to_string();
    model.insert(at as usize, 'x');
    let edit = input_edit(base, ByteRange { start: at, end: at }, "x").expect("edit");
    let mut skipped = Document::open(&reg, rust, base).expect("open skipped");
    skipped.edited(&[edit]);
    skipped.reparse_skip_changed_ranges(&model).expect("skip reparse");
    let mut requested = Document::open(&reg, rust, base).expect("open requested");
    requested.edited(&[edit]);
    let changed = requested.reparse(&model).expect("requested reparse");
    cases.check(
        "skip-eq-requested-clean",
        skipped.sexp() == requested.sexp()
            && skipped.parse_count() == requested.parse_count()
            && full_tokens(&skipped, model.len() as u32) == full_tokens(&requested, model.len() as u32)
            && !changed.is_empty(),
        format!("changed={changed:?} skip_pc={} req_pc={}", skipped.parse_count(), requested.parse_count()),
    );
    let mut model2 = base.to_string();
    model2.insert(10, '/');
    let edit2 = input_edit(base, ByteRange { start: 10, end: 10 }, "/").expect("edit2");
    let mut skipped2 = Document::open(&reg, rust, base).expect("open2");
    skipped2.edited(&[edit2]);
    skipped2.reparse_skip_changed_ranges(&model2).expect("skip2");
    let mut requested2 = Document::open(&reg, rust, base).expect("open2r");
    requested2.edited(&[edit2]);
    let _changed2 = requested2.reparse(&model2).expect("req2");
    cases.check(
        "skip-eq-requested-error",
        skipped2.sexp() == requested2.sexp() && skipped2.has_error() == requested2.has_error(),
        format!("has_error={} sexp_eq={}", skipped2.has_error(), skipped2.sexp() == requested2.sexp()),
    );
    println!("syntax-lazy failures={}", cases.failures);
    if cases.failures == 0 { 0 } else { 1 }
}