mod alloc_tracker;
use alloc_tracker::{AllocGuard, CountingAllocator};
#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

use scode_doc::{DocCoords, apply_edits_to_string};
use scode_lsp::client::{Client, ClientConfig, WorkspaceTrust};
use scode_lsp::features::{
    DiagnosticOut, convert_diagnostics, parse_publish_diagnostics,
    parse_publish_diagnostics_envelope, path_to_file_uri, uri_to_path,
};
use scode_lsp::positions::{PositionEncoding, batch_byte_to_lsp_positions, line_col_to_lsp};
use scode_lsp::router::{Recipes, Router};
use scode_lsp::server::{DiagnosticsStore, ServerState};
use scode_lsp::sync::DocumentSync;
use scode_lsp::transport::{CappedLspReader, encode_frame};
use scode_proto::{ChangeOrigin, DocDelta, DocId, EditList, Revision, TextEdit};
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Notify;

fn pct(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() { return 0.0; }
    let i = ((sorted.len() as f64 - 1.0) * q).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

fn report(name: &str, mut durs: Vec<Duration>, allocs_per_op: f64, bytes_per_op: f64) {
    durs.sort();
    let us: Vec<f64> = durs.iter().map(|d| d.as_secs_f64() * 1e6).collect();
    println!(
        "RESULT {name} p50_us={:.1} p95_us={:.1} min_us={:.1} n={} allocs_per_op={allocs_per_op:.2} bytes_per_op={bytes_per_op:.1}",
        pct(&us, 0.50), pct(&us, 0.95), pct(&us, 0.0), durs.len()
    );
}

fn bench<F: FnMut() -> usize>(name: &str, iters: usize, f: F) {
    bench_alloc(name, iters, f, true);
}

fn bench_noalloc<F: FnMut() -> usize>(name: &str, iters: usize, f: F) {
    bench_alloc(name, iters, f, false);
}

fn bench_alloc<F: FnMut() -> usize>(name: &str, iters: usize, mut f: F, measure_allocs: bool) {
    for _ in 0..3 { std::hint::black_box(f()); }
    let mut durs = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t = Instant::now();
        let r = f();
        durs.push(t.elapsed());
        std::hint::black_box(r);
    }
    let (mut a, mut b) = (0.0f64, 0.0f64);
    if measure_allocs && iters >= 20 {
        let reps = 20usize;
        let guard = AllocGuard::start();
        for _ in 0..reps { std::hint::black_box(f()); }
        let d = guard.delta();
        a = d.alloc_count as f64 / reps as f64;
        b = d.bytes_allocated as f64 / reps as f64;
    }
    report(name, durs, a, b);
}

fn text_lines(total_bytes: usize) -> String {
    let line = "line 01234 some ordinary content here\n";
    let mut s = String::with_capacity(total_bytes + line.len());
    while s.len() < total_bytes { s.push_str(line); }
    s.truncate(total_bytes);
    while !s.is_char_boundary(s.len()) { s.pop(); }
    if !s.ends_with('\n') { s.push('\n'); }
    s
}

fn unicode_text() -> String {
    let mut s = String::new();
    for i in 0..2000 {
        s.push_str(&format!("fn f{i}(x) {{ let s = \"café 🦀 {:?} {i}\"; }}\n", "ß"));
        s.push_str("    // ordinary ascii line here\n");
        s.push_str("    let yé = \u{1f980}\u{1f980} + ß;\n");
    }
    s
}

fn diag_params_json(n: usize) -> Vec<u8> {
    let mut s = String::from("{\"uri\":\"file:///fixture.rs\",\"version\":3,\"diagnostics\":[");
    for i in 0..n {
        if i > 0 { s.push(','); }
        s.push_str(&format!("{{\"range\":{{\"start\":{{\"line\":{i},\"character\":0}},\"end\":{{\"line\":{i},\"character\":4}}}},\"severity\":2,\"message\":\"warning number {i} with some text\",\"source\":\"bench\"}}"));
    }
    s.push_str("]}");
    s.into_bytes()
}

fn diag_envelope_json(n: usize) -> Vec<u8> {
    let params = diag_params_json(n);
    let mut s = String::from("{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":");
    s.push_str(std::str::from_utf8(&params).unwrap());
    s.push('}');
    s.into_bytes()
}

fn completion_envelope_json(n: usize) -> Vec<u8> {
    let mut s = String::from("{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":[");
    for i in 0..n {
        if i > 0 { s.push(','); }
        s.push_str(&format!("{{\"label\":\"item_name_{i}\",\"kind\":6,\"detail\":\"fn item_name_{i}(args) -> Out\",\"insertText\":\"item_name_{i}\"}}"));
    }
    s.push_str("]}");
    s.into_bytes()
}

fn float_payload() -> Vec<u8> {
    let v: Vec<f64> = (0..100_000u32).map(|i| i as f64 * 0.137 + 0.5).collect();
    serde_json::to_vec(&v).unwrap()
}

fn int_payload() -> Vec<u8> {
    let v: Vec<u32> = (0..100_000u32).collect();
    serde_json::to_vec(&v).unwrap()
}

fn convert_completion_current(
    resp: &lsp_types::CompletionResponse,
) -> Vec<(Box<str>, Option<u32>)> {
    let items: &[lsp_types::CompletionItem] = match resp {
        lsp_types::CompletionResponse::Array(a) => a,
        lsp_types::CompletionResponse::List(l) => &l.items,
    };
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        let kind = it.kind.map(|k| match serde_json::to_value(k) {
            Ok(serde_json::Value::Number(n)) => match n.as_u64() {
                Some(v) => v as u32,
                None => 0,
            },
            _ => 0,
        });
        out.push((it.label.clone().into_boxed_str(), kind));
    }
    out
}

fn kind_match(k: lsp_types::CompletionItemKind) -> u32 {
    use lsp_types::CompletionItemKind as K;
    match k {
        K::TEXT => 1, K::METHOD => 2, K::FUNCTION => 3, K::CONSTRUCTOR => 4,
        K::FIELD => 5, K::VARIABLE => 6, K::CLASS => 7, K::INTERFACE => 8,
        K::MODULE => 9, K::PROPERTY => 10, K::UNIT => 11, K::VALUE => 12,
        K::ENUM => 13, K::KEYWORD => 14, K::SNIPPET => 15, K::COLOR => 16,
        K::FILE => 17, K::REFERENCE => 18, K::FOLDER => 19, K::ENUM_MEMBER => 20,
        K::CONSTANT => 21, K::STRUCT => 22, K::EVENT => 23, K::OPERATOR => 24,
        K::TYPE_PARAMETER => 25, _ => 0,
    }
}

fn convert_completion_matchkind(
    resp: &lsp_types::CompletionResponse,
) -> Vec<(Box<str>, Option<u32>)> {
    let items: &[lsp_types::CompletionItem] = match resp {
        lsp_types::CompletionResponse::Array(a) => a,
        lsp_types::CompletionResponse::List(l) => &l.items,
    };
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        out.push((
            it.label.clone().into_boxed_str(),
            it.kind.map(kind_match),
        ));
    }
    out
}

#[derive(Default)]
struct FxHasher {
    hash: u64,
}

impl FxHasher {
    fn add(&mut self, w: u64) {
        self.hash = (self.hash.rotate_left(5) ^ w).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for FxHasher {
    fn finish(&self) -> u64 { self.hash }
    fn write(&mut self, bytes: &[u8]) {
        for c in bytes.chunks(8) {
            let mut buf = [0u8; 8];
            buf[..c.len()].copy_from_slice(c);
            self.add(u64::from_le_bytes(buf));
        }
    }
    fn write_u64(&mut self, n: u64) { self.add(n); }
    fn write_i64(&mut self, n: i64) { self.add(n as u64); }
    fn write_usize(&mut self, n: usize) { self.add(n as u64); }
}

fn voluntary_switches() -> u64 {
    let mut total: u64 = 0;
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else { return 0 };
    for t in tasks.flatten() {
        let Ok(s) = std::fs::read_to_string(t.path().join("status")) else { continue };
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
                total += rest.trim().parse::<u64>().unwrap_or(0);
            }
        }
    }
    total
}

async fn poll_replica_current(notify: &Arc<Notify>, secs: u64) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut polls = 0u64;
    loop {
        let notified = notify.notified();
        tokio::pin!(notified);
        let _ = notified.as_mut().enable();
        if Instant::now() >= deadline { return polls; }
        let _ = tokio::time::timeout(Duration::from_millis(25), notified).await;
        polls += 1;
    }
}

async fn poll_replica_fixed(notify: &Arc<Notify>, secs: u64) -> u64 {
    let notified = notify.notified();
    tokio::pin!(notified);
    let _ = notified.as_mut().enable();
    match tokio::time::timeout(Duration::from_secs(secs), notified).await {
        Ok(()) => 1,
        Err(_) => 0,
    }
}

fn main() {
    if std::env::var_os("SCODE_MOCK_LSP").is_some() {
        scode_lsp::mock_server::maybe_run_mock_server();
        return;
    }
    let args: Vec<String> = std::env::args().collect();
    println!("SECTION start");
    section_positions_and_didchange();
    section_framing();
    section_json();
    section_routing();
    section_idle_blocking();
    if !args.iter().any(|a| a == "--skip-idle-client") {
        section_idle_real_client();
    }
    println!("SECTION done");
}

fn section_positions_and_didchange() {
    println!("SECTION positions_didchange");
    let text5k = text_lines(190_000);
    let text1mb = text_lines(1_000_000);
    let text1line = "x".repeat(1_000_000);
    let uni = unicode_text();

    bench_noalloc("oracle_memcpy_190k", 50, || text5k.clone().len());
    let coords5k = DocCoords::new(&text5k);
    let coords1 = DocCoords::new(&text1mb);
    bench("coords_new_190k", 30, || { let c = DocCoords::new(&text5k); c.len_lines() + c.len_utf16() as usize });
    bench("coords_new_1mb_lines", 30, || { let c = DocCoords::new(&text1mb); c.len_lines() + c.len_utf16() as usize });
    bench("coords_new_1mb_1line", 30, || { let c = DocCoords::new(&text1line); c.len_lines() + c.len_utf16() as usize });
    bench("oracle_clone_string_1mb", 30, || text1mb.len() + text1mb.clone().len() - 1_000_000);

    let edits0 = vec![TextEdit::insert(0, "y")];
    bench("apply_edits_insert0_1mb_lines", 30, || apply_edits_to_string(&text1mb, &edits0).map(|s| s.len()).unwrap_or(0));
    let end_off = text1mb.chars().count() as u32;
    let edits_end = vec![TextEdit::insert(end_off, "y")];
    bench("apply_edits_insert_end_1mb_lines", 30, || apply_edits_to_string(&text1mb, &edits_end).map(|s| s.len()).unwrap_or(0));

    let coords1line = Arc::new(DocCoords::new(&text1line));
    bench("rope_proposal_edit_insert_end_1mb_1line", 30, || {
        let mut r = coords1line.rope().clone();
        r.insert(1_000_000, "y");
        let c = DocCoords::from_rope(r);
        c.len_utf16() as usize
    });
    let coords1arc = Arc::new(DocCoords::new(&text1mb));
    bench("rope_proposal_edit_insert_end_1mb_lines", 30, || {
        let mut r = coords1arc.rope().clone();
        r.insert(text1mb.len(), "y");
        let c = DocCoords::from_rope(r);
        c.len_utf16() as usize
    });
    {
        let mut r = coords1arc.rope().clone();
        r.insert(text1mb.len(), "y");
        let got = r.to_string();
        let want = apply_edits_to_string(&text1mb, &edits_end).unwrap();
        assert_eq!(got, want, "rope proposal text mismatch");
    }

    let sync = DocumentSync::new(Default::default());
    let doc = DocId::new(7);
    sync.did_open(doc, "file:///big.rs", "rust", &text1mb).unwrap();
    let mut rev: u64 = 0;
    let mut len: u32 = text1mb.chars().count() as u32;
    bench_noalloc("didchange_current_1mb_lines_insert0_utf16sync", 30, || {
        let mut edits = EditList::new();
        edits.push(TextEdit::insert(0, "y"));
        let delta = DocDelta::new(doc, Revision::new(rev), Revision::new(rev + 1), ChangeOrigin::UserTyping, edits, len + 1);
        sync.did_change(&delta).unwrap();
        rev += 1; len += 1;
        rev as usize
    });

    let sync2 = DocumentSync::new(Default::default());
    let doc2 = DocId::new(9);
    sync2.did_open(doc2, "file:///big2.rs", "rust", &text5k).unwrap();
    let mut rev2: u64 = 0;
    let mut len2: u32 = text5k.chars().count() as u32;
    bench_noalloc("didchange_current_190k_insert0", 50, || {
        let mut edits = EditList::new();
        edits.push(TextEdit::insert(0, "y"));
        let delta = DocDelta::new(doc2, Revision::new(rev2), Revision::new(rev2 + 1), ChangeOrigin::UserTyping, edits, len2 + 1);
        sync2.did_change(&delta).unwrap();
        rev2 += 1; len2 += 1;
        rev2 as usize
    });

    for (label, text) in [("ascii", text_lines(190_000)), ("unicode", uni.clone())] {
        let coords = DocCoords::new(&text);
        let total16 = coords.len_utf16();
        let mid = total16 / 2;
        let (s, e) = (mid.saturating_sub(1), mid + 3);
        let cur16 = |c: &DocCoords| -> usize {
            let sl = c.utf16_to_line_col(s).unwrap();
            let el = c.utf16_to_line_col(e).unwrap();
            let a = line_col_to_lsp(sl, c, PositionEncoding::Utf16).unwrap();
            let b = line_col_to_lsp(el, c, PositionEncoding::Utf16).unwrap();
            (a.line + a.character + b.line + b.character) as usize
        };
        let prop16 = |c: &DocCoords| -> usize {
            let sl = c.utf16_to_line_col(s).unwrap();
            let el = c.utf16_to_line_col(e).unwrap();
            (sl.line + sl.column_utf16 + el.line + el.column_utf16) as usize
        };
        assert_eq!(cur16(&coords), prop16(&coords), "utf16 proposal mismatch {label}");
        bench_noalloc(&format!("conv_current_utf16_{label}"), 2000, || cur16(&coords));
        bench_noalloc(&format!("conv_proposed_utf16_{label}"), 2000, || prop16(&coords));
        let cur8 = |c: &DocCoords| -> usize {
            let sl = c.utf16_to_line_col(s).unwrap();
            let el = c.utf16_to_line_col(e).unwrap();
            let a = line_col_to_lsp(sl, c, PositionEncoding::Utf8).unwrap();
            let b = line_col_to_lsp(el, c, PositionEncoding::Utf8).unwrap();
            (a.line + a.character + b.line + b.character) as usize
        };
        let prop8 = |c: &DocCoords| -> usize {
            let sb = c.utf16_to_byte(s).unwrap();
            let eb = c.utf16_to_byte(e).unwrap();
            let a = c.byte_to_line_col_byte(sb).unwrap();
            let b = c.byte_to_line_col_byte(eb).unwrap();
            (a.line + a.column_byte + b.line + b.column_byte) as usize
        };
        assert_eq!(cur8(&coords), prop8(&coords), "utf8 proposal mismatch {label}");
        bench_noalloc(&format!("conv_current_utf8_{label}"), 2000, || cur8(&coords));
        bench_noalloc(&format!("conv_proposed_utf8_{label}"), 2000, || prop8(&coords));
    }

    let offsets: Vec<u32> = (0..5000u32).map(|i| i * 37).collect();
    let mut outpos: Vec<lsp_types::Position> = Vec::with_capacity(5000);
    bench("batch_byte_to_lsp_positions_5k_utf16", 200, || {
        batch_byte_to_lsp_positions(&coords5k, &offsets, PositionEncoding::Utf16, &mut outpos).unwrap();
        outpos.len()
    });

    let sync3 = DocumentSync::new(Default::default());
    for i in 1..=100u32 {
        let d = DocId::new(i);
        sync3.did_open(d, &format!("file:///flush-{i}.rs"), "rust", "").unwrap();
        for r in 0..200u64 {
            let mut edits = EditList::new();
            edits.push(TextEdit::insert(r as u32, "x"));
            let delta = DocDelta::new(d, Revision::new(r), Revision::new(r + 1), ChangeOrigin::UserTyping, edits, (r + 1) as u32);
            sync3.did_change(&delta).unwrap();
        }
    }
    bench("flush_due_peek_clone_100docs_x200_1char", 30, || {
        let out = sync3.flush_due(Instant::now(), true).unwrap();
        out.iter().map(|c| c.changes.len()).sum()
    });

    let big_text = "z".repeat(4096);
    let pending_box: Vec<(lsp_types::Range, Box<str>)> = (0..200).map(|i| {
        (lsp_types::Range { start: lsp_types::Position { line: i as u32, character: 0 }, end: lsp_types::Position { line: i as u32, character: 1 } }, Box::from(big_text.as_str()))
    }).collect();
    let pending_arc: Vec<(lsp_types::Range, Arc<str>)> = (0..200).map(|i| {
        (lsp_types::Range { start: lsp_types::Position { line: i as u32, character: 0 }, end: lsp_types::Position { line: i as u32, character: 1 } }, Arc::from(big_text.as_str()))
    }).collect();
    bench_noalloc("peek_clone_replica_boxstr_200x4k", 200, || { let cloned: Vec<(lsp_types::Range, Box<str>)> = pending_box.iter().map(|(r, t)| (*r, Box::from(t.as_ref()))).collect(); cloned.iter().map(|(_, t)| t.len()).sum() });
    bench_noalloc("peek_clone_replica_arcstr_200x4k", 200, || {
        let cloned: Vec<(lsp_types::Range, Arc<str>)> = pending_arc.iter().map(|(r, t)| (*r, Arc::clone(t))).collect();
        cloned.iter().map(|(_, t)| t.len()).sum()
    });
}

fn section_framing() {
    println!("SECTION framing");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let small_payload: &[u8] = br#"{"jsonrpc":"2.0","id":7,"result":[{"label":"mock_item","kind":6}]}"#;
    let mut framed_small = Vec::new();
    for _ in 0..200 { encode_frame(small_payload, &mut framed_small); }
    let diag = diag_envelope_json(5000);
    let mut framed_diag = Vec::new();
    for _ in 0..5 { encode_frame(&diag, &mut framed_diag); }

    rt.block_on(async {
        let mut durs = Vec::new();
        for _ in 0..200 {
            let mut reader = CappedLspReader::new(BufReader::new(std::io::Cursor::new(framed_small.clone())));
            let mut body: Vec<u8> = Vec::new();
            let t = Instant::now();
            for _ in 0..200 {
                reader.next_frame_with_body(&mut body).await.unwrap();
                std::hint::black_box(body.len());
            }
            durs.push(t.elapsed() / 200);
        }
        report("next_frame_small_current_per_frame", durs, 0.0, 0.0);

        let mut durs = Vec::new();
        for _ in 0..10 {
            let mut reader = CappedLspReader::new(BufReader::new(std::io::Cursor::new(framed_diag.clone())));
            let mut body: Vec<u8> = Vec::new();
            let t = Instant::now();
            for _ in 0..5 {
                reader.next_frame_with_body(&mut body).await.unwrap();
                std::hint::black_box(body.len());
            }
            durs.push(t.elapsed() / 5);
        }
        report("next_frame_diag5k_current_per_frame", durs, 0.0, 0.0);


    });

    bench_noalloc("body_resize_zero_650k", 100, || { let mut v: Vec<u8> = Vec::new(); v.resize(650_000, 0); v.len() + v[12345] as usize });
    { let big = diag_envelope_json(5000); bench_noalloc("oracle_memcpy_650k", 100, || { let v = big.clone(); std::hint::black_box(&v); v.len() });
    bench_noalloc("body_resize_then_copy_650k", 100, || { let mut v: Vec<u8> = Vec::new(); v.resize(big.len(), 0); v.copy_from_slice(&big); v.len() });
    bench_noalloc("body_extend_copy_650k", 100, || { let mut v: Vec<u8> = Vec::with_capacity(big.len()); v.extend_from_slice(&big); std::hint::black_box(&v); v.len() + v[big.len() / 2] as usize }); }
    let line: &[u8] = b"Content-Length: 612345\r\n";
    let parse_current = |line: &[u8]| -> u64 {
        let header_text = match std::str::from_utf8(line) {
            Ok(s) => s.to_string(),
            Err(_) => return 0,
        };
        let l = header_text.strip_suffix("\r\n").or_else(|| header_text.strip_suffix('\n')).map_or(header_text.as_str(), |s| s);
        match l.split_once(':') {
            Some((name, value)) if name.eq_ignore_ascii_case("Content-Length") => value.trim().parse::<u64>().unwrap_or(0),
            _ => 0,
        }
    };
    let parse_prop = |line: &[u8]| -> u64 {
        let header_text = match std::str::from_utf8(line) {
            Ok(s) => s,
            Err(_) => return 0,
        };
        let l = header_text.strip_suffix("\r\n").or_else(|| header_text.strip_suffix('\n')).unwrap_or(header_text);
        match l.split_once(':') {
            Some((name, value)) if name.eq_ignore_ascii_case("Content-Length") => value.trim().parse::<u64>().unwrap_or(0),
            _ => 0,
        }
    };
    assert_eq!(parse_current(line), parse_prop(line));
    bench("header_parse_current_tostring", 2000, || parse_current(line) as usize);
    bench("header_parse_proposed_borrowed", 2000, || parse_prop(line) as usize);

    let buf8k = vec![b'x'; 8192];
    let buf8k_nl_end = { let mut v = vec![b'x'; 8191]; v.push(b'\n'); v };
    let buf_line = b"Content-Length: 612345\r\n".to_vec();
    bench_noalloc("scan_position_iter_8k_no_newline", 2000, || buf8k.iter().position(|&b| b == b'\n').unwrap_or(usize::MAX));
    bench_noalloc("scan_memchr_8k_no_newline", 2000, || memchr::memchr(b'\n', &buf8k).unwrap_or(usize::MAX));
    bench_noalloc("scan_position_iter_8k_nl_at_end", 2000, || buf8k_nl_end.iter().position(|&b| b == b'\n').unwrap_or(usize::MAX));
    bench_noalloc("scan_memchr_8k_nl_at_end", 2000, || memchr::memchr(b'\n', &buf8k_nl_end).unwrap_or(usize::MAX));
    bench_noalloc("scan_position_iter_short_line", 2000, || buf_line.iter().position(|&b| b == b'\n').unwrap_or(usize::MAX));
    bench_noalloc("scan_memchr_short_line", 2000, || memchr::memchr(b'\n', &buf_line).unwrap_or(usize::MAX));
    bench_noalloc("oracle_memcpy_8k", 2000, || { let v: Vec<u8> = buf8k.clone(); v.len() });
}

#[derive(serde::Serialize)]
struct ChangeEnv<'a> {
    jsonrpc: &'a str,
    method: &'a str,
    params: lsp_types::DidChangeTextDocumentParams,
}

fn section_json() {
    println!("SECTION json");
    let diag_params = diag_params_json(5000);
    let diag_env = diag_envelope_json(5000);
    let diag_text = "xxxx\n".repeat(5000);
    let coords = DocCoords::new(&diag_text);
    let comp_env = completion_envelope_json(1000);
    let comp_result_start = comp_env.iter().position(|&b| b == b'[').unwrap();
    let comp_result_end = comp_env.len() - 1;
    let comp_result = &comp_env[comp_result_start..comp_result_end];

    bench("diag_parse_typed_params_5k", 30, || parse_publish_diagnostics(&diag_params).map(|p| p.diagnostics.len()).unwrap_or(0));
    bench("diag_parse_envelope_typed_5k", 30, || parse_publish_diagnostics_envelope(&diag_env).ok().flatten().map(|p| p.diagnostics.len()).unwrap_or(0));
    bench("diag_parse_value_route_5k", 20, || {
        let v: serde_json::Value = serde_json::from_slice(&diag_env).unwrap();
        let pv = v.get("params").cloned().unwrap();
        let p: lsp_types::PublishDiagnosticsParams = serde_json::from_value(pv).unwrap();
        p.diagnostics.len()
    });
    let params = parse_publish_diagnostics(&diag_params).unwrap();
    bench("diag_convert_5k_utf8", 50, || convert_diagnostics(params.clone(), Some(&coords), PositionEncoding::Utf8).len());

    bench("completion_current_value_plus_fromvalue_plus_convert_1000", 50, || {
        let v: serde_json::Value = serde_json::from_slice(&comp_env).unwrap();
        let result = v.get("result").cloned().unwrap_or(serde_json::Value::Null);
        let resp: lsp_types::CompletionResponse = serde_json::from_value(result).unwrap();
        convert_completion_current(&resp).len()
    });
    bench("completion_typed_direct_plus_convert_matchkind_1000", 50, || {
        #[derive(serde::Deserialize)]
        struct Env { result: lsp_types::CompletionResponse }
        let env: Env = serde_json::from_slice(&comp_env).unwrap();
        convert_completion_matchkind(&env.result).len()
    });
    bench("completion_typed_result_slice_plus_convert_current_1000", 50, || {
        let resp: lsp_types::CompletionResponse = serde_json::from_slice(comp_result).unwrap();
        convert_completion_current(&resp).len()
    });
    let resp_typed: lsp_types::CompletionResponse = serde_json::from_slice(comp_result).unwrap();
    bench("completion_convert_current_1000_only", 200, || convert_completion_current(&resp_typed).len());
    bench("completion_convert_matchkind_1000_only", 200, || convert_completion_matchkind(&resp_typed).len());
    let cur_out = convert_completion_current(&resp_typed);
    let prop_out = convert_completion_matchkind(&resp_typed);
    assert_eq!(cur_out, prop_out, "completion convert mismatch");

    let range = lsp_types::Range {
        start: lsp_types::Position { line: 12, character: 3 },
        end: lsp_types::Position { line: 12, character: 9 },
    };
    let uri = "file:///home/user/project/src/main.rs";
    let mk_changes_src = |n: usize| -> Vec<(lsp_types::Range, String)> {
        (0..n).map(|i| {
            (lsp_types::Range { start: lsp_types::Position { line: i as u32, character: 0 }, end: lsp_types::Position { line: i as u32, character: 4 } }, format!("inserted text number {i} here"))
        }).collect()
    };
    let encode_current = |changes: &[(lsp_types::Range, String)]| -> Vec<u8> {
        let vals: Vec<serde_json::Value> = changes.iter().map(|(r, t)| {
            let mut obj = serde_json::json!({ "text": t.as_str() });
            if let Some(map) = obj.as_object_mut() {
                map.insert("range".to_string(), serde_json::to_value(r).unwrap_or(serde_json::Value::Null));
            }
            obj
        }).collect();
        let outer = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": uri, "version": 42 },
                "contentChanges": vals
            }
        });
        let mut payload = serde_json::to_vec(&outer).unwrap();
        let mut framed = Vec::with_capacity(payload.len() + 32);
        encode_frame(&payload, &mut framed);
        payload.clear();
        framed
    };
    let encode_typed = |changes: &[(lsp_types::Range, String)]| -> Vec<u8> {
        let params = lsp_types::DidChangeTextDocumentParams {
            text_document: lsp_types::VersionedTextDocumentIdentifier {
                uri: uri.parse().unwrap(),
                version: 42,
            },
            content_changes: changes.iter().map(|(r, t)| lsp_types::TextDocumentContentChangeEvent {
                range: Some(*r),
                range_length: None,
                text: t.clone(),
            }).collect(),
        };
        let env = ChangeEnv { jsonrpc: "2.0", method: "textDocument/didChange", params };
        let payload = serde_json::to_vec(&env).unwrap();
        let mut framed = Vec::with_capacity(payload.len() + 32);
        encode_frame(&payload, &mut framed);
        framed
    };
    for n in [1usize, 200] {
        let changes = mk_changes_src(n);
        let a = encode_current(&changes);
        let b = encode_typed(&changes);
        let va: serde_json::Value = serde_json::from_slice(&a[find_body(&a)..]).unwrap();
        let vb: serde_json::Value = serde_json::from_slice(&b[find_body(&b)..]).unwrap();
        assert_eq!(va, vb, "didchange encode mismatch n={n}");
        bench(&format!("didchange_encode_current_n{n}"), if n == 1 { 2000 } else { 200 }, || encode_current(&changes).len());
        bench(&format!("didchange_encode_typed_n{n}"), if n == 1 { 2000 } else { 200 }, || encode_typed(&changes).len());
    }
    std::hint::black_box(range);

    let fp = float_payload();
    let ip = int_payload();
    bench_noalloc("oracle_memcpy_floatpayload", 30, || { let v = fp.clone(); std::hint::black_box(&v); v.len() });
    bench("json_parse_floats_100k_with_floatroundtrip", 20, || {
        let v: Vec<f64> = serde_json::from_slice(&fp).unwrap();
        v.len()
    });
    bench("json_parse_ints_100k_with_floatroundtrip", 20, || {
        let v: Vec<u32> = serde_json::from_slice(&ip).unwrap();
        v.len() + v[99_999] as usize
    });
    bench("json_parse_diag_envelope_ints_only_with_floatroundtrip", 30, || {
        let v: serde_json::Value = serde_json::from_slice(&diag_env).unwrap();
        v.as_object().map(|o| o.len()).unwrap_or(0)
    });
}

fn find_body(framed: &[u8]) -> usize {
    framed.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4).unwrap_or(0)
}

fn section_routing() {
    println!("SECTION routing_diagstore_uri");
    let router = Router::new(Recipes::builtins(), Vec::new());
    bench("router_servers_for_rust", 2000, || router.servers_for("rust").len());
    bench("router_next_request_id", 2000, || {
        router.next_request_id().0 as usize % 997
    });

    let cycle_std = || -> usize {
        let mut m: HashMap<i64, usize> = HashMap::new();
        for i in 0..512i64 { m.insert(i, i as usize); }
        let mut s = 0usize;
        for i in 0..512i64 { s += m.remove(&i).unwrap_or(0); }
        s
    };
    let cycle_btree = || -> usize {
        let mut m: BTreeMap<i64, usize> = BTreeMap::new();
        for i in 0..512i64 { m.insert(i, i as usize); }
        let mut s = 0usize;
        for i in 0..512i64 { s += m.remove(&i).unwrap_or(0); }
        s
    };
    let cycle_fx = || -> usize {
        let mut m: HashMap<i64, usize, BuildHasherDefault<FxHasher>> = HashMap::default();
        for i in 0..512i64 { m.insert(i, i as usize); }
        let mut s = 0usize;
        for i in 0..512i64 { s += m.remove(&i).unwrap_or(0); }
        s
    };
    bench_noalloc("reqmap_cycle512_std_siphash", 200, cycle_std);
    bench_noalloc("reqmap_cycle512_btreemap", 200, cycle_btree);
    bench_noalloc("reqmap_cycle512_fxhash", 200, cycle_fx);

    let store = DiagnosticsStore::new();
    let range = scode_proto::LineColRange::new(scode_proto::LineCol::new(0, 0), scode_proto::LineCol::new(0, 4)).unwrap();
    let mk = |msg: &str| DiagnosticOut {
        range,
        severity: 2,
        message: msg.into(),
        source: Some("bench".into()),
        code: None,
    };
    store.publish("rust-analyzer", "file:///fixture.rs", Some(1), vec![mk("one")]);
    bench("diagstore_publish_existing_key_1diag", 2000, || {
        if store.publish("rust-analyzer", "file:///fixture.rs", Some(2), vec![mk("one")]) { 1 } else { 0 }
    });
    bench("diagstore_generation_allocating_key", 2000, || {
        store.generation("rust-analyzer", "file:///fixture.rs") as usize
    });
    bench("diagstore_snapshot_shared_single_entry", 2000, || store.snapshot_shared("file:///fixture.rs").len());
    bench("diagstore_last_update_scan_single", 2000, || store.last_update("file:///fixture.rs").map(|_| 1).unwrap_or(0));

    let store_big = DiagnosticsStore::new();
    for i in 0..500 {
        store_big.publish("rust-analyzer", &format!("file:///doc_{i}.rs"), Some(1), vec![mk("x")]);
    }
    store_big.publish("rust-analyzer", "file:///target.rs", Some(1), vec![mk("a"), mk("b"), mk("c"), mk("d"), mk("e")]);
    bench_noalloc("diagstore_snapshot_shared_1among501", 2000, || store_big.snapshot_shared("file:///target.rs").len());
    bench_noalloc("diagstore_last_update_1among501", 2000, || store_big.last_update("file:///target.rs").map(|_| 1).unwrap_or(0));
    bench_noalloc("diagstore_uri_generation_1among501", 2000, || store_big.uri_generation("file:///target.rs") as usize);

    let mut nested: HashMap<Box<str>, HashMap<Box<str>, u64>> = HashMap::new();
    nested.entry(Box::from("rust-analyzer")).or_default().insert(Box::from("file:///target.rs"), 7u64);
    bench_noalloc("diagstore_nested_lookup_proposal", 2000, || {
        nested.get("rust-analyzer").and_then(|m| m.get("file:///target.rs")).copied().unwrap_or(0) as usize
    });

    let uri = "file:///home/user/project/src/main.rs";
    bench("uri_to_path_current_plain", 2000, || uri_to_path(uri).map(|p| p.as_os_str().len()).unwrap_or(0));
    let path = std::path::Path::new("/home/user/project/src/main.rs");
    bench("path_to_file_uri_current_plain", 2000, || path_to_file_uri(path).len());
    let uri_pct = "file:///home/user/my%20project/src/main%23rs.rs";
    bench("uri_to_path_current_percent", 2000, || uri_to_path(uri_pct).map(|p| p.as_os_str().len()).unwrap_or(0));

    bench("uri_to_path_proposed_fastpath_plain", 2000, || {
        match uri.strip_prefix("file://") {
            Some(rest) if memchr::memchr(b'%', rest.as_bytes()).is_none() => {
                let p = rest.strip_prefix('/').map(|s| format!("/{s}")).unwrap_or_else(|| rest.to_string());
                std::path::PathBuf::from(p).as_os_str().len()
            }
            _ => uri_to_path(uri).map(|p| p.as_os_str().len()).unwrap_or(0),
        }
    });
}

fn section_idle_blocking() {
    println!("SECTION idle_replicas");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let notify = Arc::new(Notify::new());
    let (polls_cur, polls_fix, sw_cur, sw_fix) = rt.block_on(async {
        let n1 = Arc::clone(&notify);
        let sw0 = voluntary_switches();
        let polls_cur = poll_replica_current(&n1, 2).await;
        let sw_cur = voluntary_switches().saturating_sub(sw0);
        let n2 = Arc::clone(&notify);
        let sw1 = voluntary_switches();
        let polls_fix = poll_replica_fixed(&n2, 2).await;
        let sw_fix = voluntary_switches().saturating_sub(sw1);
        (polls_cur, polls_fix, sw_cur, sw_fix)
    });
    println!("RESULT idle_pollreplica_current_2s polls={polls_cur} voluntary_switches={sw_cur}");
    println!("RESULT idle_pollreplica_fixed_2s polls={polls_fix} voluntary_switches={sw_fix}");

    let rt2 = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let sw0 = voluntary_switches();
    rt2.block_on(async {
        tokio::time::sleep(Duration::from_secs(2)).await;
    });
    let sw1 = voluntary_switches();
    let notify2 = Arc::new(Notify::new());
    let n3 = Arc::clone(&notify2);
    rt2.spawn(async move {
        let _ = poll_replica_current(&n3, 2).await;
    });
    std::thread::sleep(Duration::from_secs(2));
    let sw2 = voluntary_switches();
    println!("RESULT idle_runtime2workers_no_tasks_2s voluntary_switches={}", sw1.saturating_sub(sw0));
    println!("RESULT idle_runtime2workers_with_current_watchdogpoll_2s voluntary_switches={}", sw2.saturating_sub(sw1));
}

fn section_idle_real_client() {
    println!("SECTION idle_real_client");
    let base = std::path::PathBuf::from("/home/thragg/cache/w29-perf-lsp/idle-root");
    let _ = std::fs::create_dir_all(&base);
    let file = base.join("main.rs");
    let _ = std::fs::write(&file, "fn main() {}\n");
    let exe = std::env::current_exe().unwrap();
    let mut recipe = scode_lsp::router::Recipe::new("mock", &exe.to_string_lossy(), &["rust"]);
    recipe.args = vec!["--mock-child".into()];
    recipe.env.insert("SCODE_MOCK_LSP".into(), "normal".into());
    recipe.env.insert("SCODE_MOCK_RECORD".into(), base.join("record.txt").to_string_lossy().into_owned().into_boxed_str());
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    let mut config = ClientConfig::new(base.clone());
    config.recipes = recipes;
    config.supervisor_config.backoff_base = Duration::from_millis(20);
    config.supervisor_config.init_timeout = Duration::from_secs(5);
    config.supervisor_config.request_timeout = Duration::from_secs(5);
    config.supervisor_config.shutdown_timeout = Duration::from_millis(600);
    config.request_timeout = Duration::from_secs(5);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let client = Client::start(config, WorkspaceTrust::Trusted, rt.handle().clone()).unwrap();
    let uri = path_to_file_uri(&file);
    let _ = client.open_document(DocId::new(1), &uri, "rust", "fn main() {}\n");
    let ready = rt.block_on(async {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let st = client.status();
            if st.iter().any(|s| s.state == ServerState::Ready) { return true; }
            if Instant::now() >= deadline { return false; }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    });
    println!("RESULT idle_real_client_ready={ready}");
    if ready {
        let sw0 = voluntary_switches();
        std::thread::sleep(Duration::from_secs(10));
        let sw1 = voluntary_switches();
        println!("RESULT idle_real_client_ready_10s voluntary_switches={} per_sec={:.1}", sw1.saturating_sub(sw0), (sw1.saturating_sub(sw0)) as f64 / 10.0);
        let _ = client.close_document(DocId::new(1));
    }
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(2));
}
