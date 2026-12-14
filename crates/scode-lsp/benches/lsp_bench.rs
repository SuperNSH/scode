#![forbid(unsafe_code)]

//! Divan benches for 060 section 9 budgets: client overhead per
//! request (encode + enqueue-frame + decode of a mock reply,
//! excluding server time), diagnostics batch 5k -> typed
//! Vec<DiagnosticOut>, position conversion batch 5k (reusing
//! scode-doc). Run: cargo bench -p scode-lsp

use scode_doc::DocCoords;
use scode_lsp::features::{convert_diagnostics, parse_publish_diagnostics};
use scode_lsp::positions::{PositionEncoding, batch_byte_to_lsp_positions};
use scode_lsp::transport::{CappedLspReader, encode_frame};
use std::sync::OnceLock;
use tokio::io::BufReader;

fn main() {
    divan::main();
}

fn text_5k_lines() -> &'static str {
    static TEXT: OnceLock<String> = OnceLock::new();
    TEXT.get_or_init(|| {
        let mut s = String::with_capacity(200_000);
        for i in 0..5000 {
            s.push_str(&format!("line {i:05} some ordinary content here\n"));
        }
        s
    })
}

#[divan::bench]
fn position_batch_5k(bencher: divan::Bencher) {
    let text = text_5k_lines();
    let coords = DocCoords::new(text);
    let offsets: Vec<u32> = (0..5000u32).map(|i| i * 37).collect();
    let mut out: Vec<lsp_types::Position> = Vec::with_capacity(5000);
    bencher.bench_local(|| {
        batch_byte_to_lsp_positions(&coords, &offsets, PositionEncoding::Utf16, &mut out).unwrap();
        out.len()
    });
}

fn diagnostics_json_5k() -> &'static [u8] {
    static JSON: OnceLock<Vec<u8>> = OnceLock::new();
    JSON.get_or_init(|| {
        let mut diags = String::from(
            "{\"uri\":\"file:///fixture.rs\",\"version\":3,\"diagnostics\":[",
        );
        for i in 0..5000 {
            if i > 0 {
                diags.push(',');
            }
            diags.push_str(&format!(
                "{{\"range\":{{\"start\":{{\"line\":{i},\"character\":0}},\"end\":{{\"line\":{i},\"character\":4}}}},\"severity\":2,\"message\":\"warning number {i}\",\"source\":\"bench\"}}"
            ));
        }
        diags.push_str("]}");
        diags.into_bytes()
    })
}

#[divan::bench]
fn diagnostics_batch_5k(bencher: divan::Bencher) {
    let json = diagnostics_json_5k();
    let diag_text = "x\n".repeat(5000);
    let coords = DocCoords::new(&diag_text);
    bencher.bench_local(|| {
        let params = parse_publish_diagnostics(json).unwrap();
        convert_diagnostics(&params, Some(&coords), PositionEncoding::Utf8).len()
    });
}

#[divan::bench]
fn client_overhead_encode_decode_mock_reply(bencher: divan::Bencher) {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    let rt = RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    });
    let reply_payload: &[u8] =
        br#"{"jsonrpc":"2.0","id":7,"result":[{"label":"mock_item","kind":6}]}"#;
    let request_payload: &[u8] =
        br#"{"jsonrpc":"2.0","id":7,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///x.rs"},"position":{"line":0,"character":1}}}"#;
    bencher.bench_local(|| {
        let mut framed = Vec::with_capacity(512);
        encode_frame(request_payload, &mut framed);
        let mut reply_framed = Vec::with_capacity(512);
        encode_frame(reply_payload, &mut reply_framed);
        let mut reader = CappedLspReader::new(BufReader::new(std::io::Cursor::new(reply_framed)));
        let got = rt.block_on(reader.next_frame()).unwrap();
        let value: serde_json::Value = serde_json::from_slice(reader.body()).unwrap();
        (
            framed.len(),
            got.map(|_| value.get("id").cloned()).unwrap_or(None),
        )
    });
}
