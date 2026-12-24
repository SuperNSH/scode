//! Shared mock-LSP harness for integration tests (moved here
//! from `tests/common/mod.rs` under the `mock-server` feature,
//! W13-app allowed edit, so `scode-app` dev tests spawn the
//! same mock).
//!
//! Pattern (per brief): the integration test binary is spawned
//! as the child process via std::env::current_exe() with env
//! SCODE_MOCK_LSP=<script> and the single test
//! mock_server_entry, which runs maybe_run_mock_server(). That
//! function returns immediately when the env var is absent (the
//! normal `cargo test` path). The mock speaks stdio LSP with
//! scripted behaviours and appends argv/env/frame records to
//! SCODE_MOCK_RECORD so tests can prove "no shell" and
//! "secrets stripped".
//!
//! Note: libtest prints a short banner to the child's stdout
//! before the mock test body runs. The client's capped reader
//! counts those lines as malformed frames (< 11) and the count
//! resets on Ready, so normal scripts are unaffected; the mock
//! exits via process::exit so no libtest footer is emitted.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Path of the integration test binary containing mock_server_entry.
#[must_use]
pub fn mock_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("integration"))
}

/// Recipe args that run only the mock entry test in the child.
#[must_use]
pub fn mock_args() -> Vec<Box<str>> {
    vec![
        "mock_server_entry".into(),
        "--exact".into(),
        "--nocapture".into(),
        "--test-threads=1".into(),
    ]
}

/// Appends one record line (best effort; sync writes).
fn record_line(path: &Path, line: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{line}");
        let _ = f.flush();
    }
}

/// Polls the record file until needle appears or timeout.
pub fn wait_for_record(path: &Path, needle: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(content) = std::fs::read_to_string(path)
            && content.contains(needle)
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Reads the whole record file (empty when absent).
#[must_use]
pub fn read_record(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn write_frame_stdout(out: &mut impl Write, payload: &[u8]) {
    let header = format!("Content-Length: {}\r\n\r\n", payload.len());
    let _ = out.write_all(header.as_bytes());
    let _ = out.write_all(payload);
    let _ = out.flush();
}

fn send_json(out: &mut impl Write, value: &serde_json::Value) {
    if let Ok(bytes) = serde_json::to_vec(value) {
        write_frame_stdout(out, &bytes);
    }
}

fn send_diagnostics(out: &mut impl Write, uri: &str, version: i32, message: &str) {
    send_json(
        out,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {
                "uri": uri,
                "version": version,
                "diagnostics": [{
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                    "severity": 1,
                    "message": message,
                    "source": "mock"
                }]
            }
        }),
    );
}

fn send_malformed(out: &mut impl Write) {
    let payload = b"{bad json!!";
    let header = format!("Content-Length: {}\r\n\r\n", payload.len());
    let _ = out.write_all(header.as_bytes());
    let _ = out.write_all(payload);
    let _ = out.flush();
}

/// Runs the mock server loop when SCODE_MOCK_LSP is set; returns
/// immediately otherwise. In mock mode this never returns
/// normally (process::exit on shutdown/EOF).
pub fn maybe_run_mock_server() {
    let Ok(script) = std::env::var("SCODE_MOCK_LSP") else {
        return;
    };
    let record_path = std::env::var("SCODE_MOCK_RECORD").unwrap_or_default();
    let record = PathBuf::from(&record_path);
    // Record argv[0] and env keys (values never recorded).
    let argv: Vec<String> = std::env::args().collect();
    let argv0 = argv.first().cloned().unwrap_or_default();
    record_line(&record, &format!("argv0={argv0}"));
    for (index, arg) in argv.iter().enumerate().skip(1) {
        record_line(&record, &format!("argv[{index}]={arg}"));
    }
    let mut keys: Vec<String> = std::env::vars_os()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    keys.sort();
    for k in &keys {
        record_line(&record, &format!("envkey={k}"));
    }
    if let Ok(echo_keys) = std::env::var("SCODE_MOCK_ECHO_ENV") {
        for key in echo_keys.split(',') {
            let key = key.trim();
            if !key.is_empty()
                && let Ok(value) = std::env::var(key)
            {
                record_line(&record, &format!("envval={key}={value}"));
            }
        }
    }
    record_line(&record, &format!("script={script}"));
    if script == "stderr" {
        eprintln!("mock stderr line");
    }

    let stdin = std::io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut versions: HashMap<String, i32> = HashMap::new();
    let mut texts: HashMap<String, String> = HashMap::new();

    'outer: loop {
        // Read headers.
        let mut content_len: Option<usize> = None;
        let mut header_line = String::new();
        loop {
            header_line.clear();
            let n = match input.read_line(&mut header_line) {
                Ok(n) => n,
                Err(_) => std::process::exit(1),
            };
            if n == 0 {
                std::process::exit(0);
            }
            let line = header_line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("Content-Length")
            {
                content_len = value.trim().parse::<usize>().ok();
            }
        }
        let Some(len) = content_len else {
            continue;
        };
        let mut body = vec![0u8; len];
        if input.read_exact(&mut body).is_err() {
            std::process::exit(1);
        }
        let value: serde_json::Value = match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let method = value
            .get("method")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        let id = value.get("id").cloned();
        let params = value
            .get("params")
            .cloned()
            .unwrap_or(serde_json::Value::Null);

        let mut reply = |result: serde_json::Value| {
            if let Some(id) = &id {
                send_json(
                    &mut out,
                    &serde_json::json!({"jsonrpc":"2.0","id":id,"result":result}),
                );
            }
        };

        match method.as_str() {
            "initialize" => {
                record_line(&record, "frame method=initialize");
                if let Some(init) = params.get("initializationOptions")
                    && !init.is_null()
                {
                    record_line(&record, &format!("initOptions={init}"));
                }
                let sync_value = if script == "full" {
                    serde_json::json!(1)
                } else {
                    serde_json::json!({"openClose": true, "change": 2, "save": {"includeText": true}})
                };
                let encoding = if script == "utf16" { "utf-16" } else { "utf-8" };
                let mut caps = serde_json::json!({
                    "textDocumentSync": sync_value,
                    "positionEncoding": encoding,
                });
                if script != "nocaps"
                    && let Some(obj) = caps.as_object_mut()
                {
                    // Real server shape (rust-analyzer): providers
                    // at the capabilities top level.
                    obj.insert("completionProvider".to_string(), serde_json::json!({}));
                    obj.insert("hoverProvider".to_string(), serde_json::json!({}));
                    obj.insert("definitionProvider".to_string(), serde_json::json!({}));
                    obj.insert("referencesProvider".to_string(), serde_json::json!({}));
                    if script == "no_prepare" {
                        obj.insert("renameProvider".to_string(), serde_json::json!(true));
                    } else {
                        obj.insert(
                            "renameProvider".to_string(),
                            serde_json::json!({"prepareProvider": true}),
                        );
                    }
                    obj.insert(
                        "documentFormattingProvider".to_string(),
                        serde_json::json!(true),
                    );
                    obj.insert("codeActionProvider".to_string(), serde_json::json!({}));
                    if script == "no_did_rename" {
                        // W14 task 5: willRename advertised, didRename
                        // absent, so the app must use its
                        // didClose/didOpen fallback path.
                        obj.insert(
                            "workspace".to_string(),
                            serde_json::json!({"fileOperations": {"willRename": true}}),
                        );
                    } else if script != "nocaps" {
                        obj.insert(
                            "workspace".to_string(),
                            serde_json::json!({"fileOperations": {"didCreate": true, "willRename": true, "didRename": true, "willDelete": true, "didDelete": true}}),
                        );
                    }
                }
                if script == "slow_init" {
                    // Delay BEFORE the initialize reply (F3/F4 probes).
                    std::thread::sleep(Duration::from_millis(1200));
                }
                reply(serde_json::json!({ "capabilities": caps }));
                if script == "pause_init" {
                    // Reply, then pause reading stdin (F6 queue-full probe).
                    let pause_ms: u64 = std::env::var("SCODE_MOCK_PAUSE_MS")
                        .ok()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(6000);
                    std::thread::sleep(Duration::from_millis(pause_ms));
                }
                if script == "slow" {
                    // Never read stdin again; hold stdout open.
                    loop {
                        std::thread::sleep(Duration::from_secs(3600));
                    }
                }
            }
            "shutdown" => {
                record_line(&record, "frame method=shutdown");
                reply(serde_json::Value::Null);
            }
            "exit" => {
                record_line(&record, "frame method=exit");
                std::process::exit(0);
            }
            "textDocument/didOpen" => {
                let td = params
                    .get("textDocument")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                let uri = td
                    .get("uri")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string();
                let version = td.get("version").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
                let text_len = td
                    .get("text")
                    .and_then(|t| t.as_str())
                    .map_or(0, |t| t.len());
                versions.insert(uri.clone(), version);
                if let Some(text) = td.get("text").and_then(|t| t.as_str()) {
                    texts.insert(uri.clone(), text.to_string());
                }
                record_line(
                    &record,
                    &format!("frame method=didOpen version={version} textlen={text_len} uri={uri}"),
                );
                match script.as_str() {
                    "crash" | "crash_always" => {
                        let marker = std::env::var("SCODE_MOCK_MARKER").unwrap_or_default();
                        if script == "crash_always" {
                            std::process::exit(42);
                        }
                        if !marker.is_empty() && !Path::new(&marker).exists() {
                            let _ = std::fs::write(&marker, "crashed");
                            std::process::exit(42);
                        }
                        send_diagnostics(&mut out, &uri, version, "mock diagnostic");
                    }
                    "crash_on_change" => {
                        send_diagnostics(&mut out, &uri, version, "mock diagnostic");
                    }
                    "diag_stale" => {
                        send_diagnostics(&mut out, &uri, version, "fresh diagnostic");
                        let stale_v = if version > 0 { version - 1 } else { 0 };
                        send_diagnostics(&mut out, &uri, stale_v, "stale diagnostic");
                    }
                    "diagnostics_rich" => {
                        send_json(
                            &mut out,
                            &serde_json::json!({
                                "jsonrpc": "2.0",
                                "method": "textDocument/publishDiagnostics",
                                "params": {
                                    "uri": uri,
                                    "version": version,
                                    "diagnostics": [{
                                        "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                                        "severity": 1,
                                        "message": "rich diagnostic",
                                        "source": "mock",
                                        "tags": [1, 2],
                                        "relatedInformation": [{
                                            "location": {
                                                "uri": "file:///tmp/related.rs",
                                                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 2}}
                                            },
                                            "message": "see related"
                                        }]
                                    }]
                                }
                            }),
                        );
                    }
                    "malformed" => {
                        send_malformed(&mut out);
                        send_diagnostics(&mut out, &uri, version, "mock diagnostic");
                    }
                    "malformed11" => {
                        for _ in 0..11 {
                            send_malformed(&mut out);
                        }
                        send_diagnostics(&mut out, &uri, version, "mock diagnostic");
                    }
                    "oversized" => {
                        let marker = std::env::var("SCODE_MOCK_MARKER").unwrap_or_default();
                        if !marker.is_empty() && !Path::new(&marker).exists() {
                            let _ = std::fs::write(&marker, "oversized");
                            let _ = out.write_all(b"Content-Length: 73400320\r\n\r\n");
                            let _ = out.flush();
                        }
                        send_diagnostics(&mut out, &uri, version, "mock diagnostic");
                    }
                    _ => {
                        send_diagnostics(&mut out, &uri, version, "mock diagnostic");
                    }
                }
            }
            "textDocument/didChange" => {
                let td = params
                    .get("textDocument")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                let uri = td
                    .get("uri")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string();
                let version = td.get("version").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
                versions.insert(uri.clone(), version);
                let changes = params.get("contentChanges").and_then(|c| c.as_array());
                if let Some(first) = changes.and_then(|c| c.first())
                    && first.get("range").is_none()
                    && let Some(text) = first.get("text").and_then(|t| t.as_str())
                {
                    texts.insert(uri.clone(), text.to_string());
                }
                let (count, full_flag, range_flag) = match changes {
                    Some(arr) => {
                        let first_range = arr.first().and_then(|c| c.get("range"));
                        (
                            arr.len(),
                            if first_range.is_none() { 1 } else { 0 },
                            if first_range.is_some() { 1 } else { 0 },
                        )
                    }
                    None => (0, 0, 0),
                };
                record_line(
                    &record,
                    &format!(
                        "frame method=didChange version={version} changes={count} full={full_flag} range={range_flag} uri={uri}"
                    ),
                );
                if script == "crash_on_change" || script == "crash" {
                    let marker = std::env::var("SCODE_MOCK_MARKER").unwrap_or_default();
                    if !marker.is_empty() && !Path::new(&marker).exists() {
                        let _ = std::fs::write(&marker, "crashed");
                        std::process::exit(42);
                    }
                }
                send_diagnostics(&mut out, &uri, version, "mock diagnostic");
            }
            "textDocument/didClose" => {
                // W15: include the URI so fallback-rename tests
                // can prove WHICH uri was closed (old vs new).
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(|u| u.as_str())
                    .unwrap_or("");
                record_line(&record, &format!("frame method=didClose uri={uri}"));
            }
            "workspace/didCreateFiles" => {
                record_line(&record, "frame method=didCreateFiles");
            }
            "textDocument/didSave" => {
                record_line(&record, "frame method=didSave");
            }
            "textDocument/willSave" => {
                record_line(&record, "frame method=willSave");
            }
            "workspace/willRenameFiles" => {
                record_line(&record, "frame method=willRenameFiles");
                if let Ok(ms) = std::env::var("SCODE_MOCK_WILLRENAME_MS")
                    && let Ok(ms) = ms.parse::<u64>()
                {
                    std::thread::sleep(Duration::from_millis(ms));
                }
                if script == "will_rename_edit" || script == "will_rename_bad" {
                    // W14 task 5: pre-rename workspace edit. The
                    // "bad" script targets an out-of-bounds range
                    // in the sibling file, so applying the plan
                    // must fail (and, post-fix, fail the rename
                    // before anything moves) instead of being
                    // silently swallowed.
                    let old_uri = params
                        .pointer("/files/0/oldUri")
                        .and_then(|u| u.as_str())
                        .unwrap_or("")
                        .to_string();
                    let sibling = {
                        let base = old_uri.rsplit('/').next().unwrap_or("");
                        let dir = old_uri.strip_suffix(base).unwrap_or("");
                        let other = match base {
                            "main.rs" => "lib.rs",
                            "lib.rs" => "main.rs",
                            _ => "other.rs",
                        };
                        format!("{dir}{other}")
                    };
                    let mk_edit = |u: &str, line: u32, c0: u32, c1: u32, text: &str| {
                        serde_json::json!({
                            "textDocument": {"uri": u},
                            "edits": [{ "range": {"start": {"line": line, "character": c0}, "end": {"line": line, "character": c1}}, "newText": text }]
                        })
                    };
                    if script == "will_rename_edit" {
                        reply(serde_json::json!({
                            "documentChanges": [
                                mk_edit(&old_uri, 0, 0, 0, "renamed-edit\n"),
                                mk_edit(&sibling, 0, 0, 0, "sibling-edit\n")
                            ]
                        }));
                    } else {
                        reply(serde_json::json!({
                            "documentChanges": [
                                mk_edit(&sibling, 999, 0, 1, "x")
                            ]
                        }));
                    }
                } else {
                    reply(serde_json::Value::Null);
                }
            }
            "workspace/didRenameFiles" => {
                record_line(&record, "frame method=didRenameFiles");
            }
            "workspace/willDeleteFiles" => {
                record_line(&record, "frame method=willDeleteFiles");
                reply(serde_json::Value::Null);
            }
            "workspace/didDeleteFiles" => {
                record_line(&record, "frame method=didDeleteFiles");
            }
            "workspace/didChangeWatchedFiles" => {
                record_line(&record, "frame method=didChangeWatchedFiles");
            }
            "$/setTrace" => {
                let value = params.get("value").and_then(|v| v.as_str()).unwrap_or("");
                record_line(&record, &format!("frame method=setTrace value={value}"));
            }
            "$/cancelRequest" => {
                let cid = params.get("id").cloned().unwrap_or(serde_json::Value::Null);
                record_line(&record, &format!("frame method=cancel id={cid}"));
            }
            "textDocument/completion" => {
                let pline = params
                    .pointer("/position/line")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let pchar = params
                    .pointer("/position/character")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                record_line(
                    &record,
                    &format!("frame method=completion position={pline}:{pchar}"),
                );
                if script == "completion_fidelity" {
                    reply(serde_json::json!({
                        "isIncomplete": true,
                        "items": [{
                            "label": "mock_item", "kind": 6, "detail": "mock detail",
                            "insertText": "mock_insert",
                            "filterText": "mock_filter",
                            "sortText": "9",
                            "textEdit": {
                                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 4}},
                                "newText": "mock_insert"
                            },
                            "additionalTextEdits": [{
                                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                                "newText": "imported"
                            }]
                        }]
                    }));
                    continue;
                }
                if script == "completion_bad_edit" {
                    reply(serde_json::json!({
                        "isIncomplete": false,
                        "items": [{
                            "label": "mock_item", "kind": 6, "detail": "mock detail",
                            "additionalTextEdits": [{
                                "range": {"start": {"line": 999, "character": 0}, "end": {"line": 999, "character": 1}},
                                "newText": "imported"
                            }]
                        }]
                    }));
                    continue;
                }
                if script == "delay_completion" {
                    std::thread::sleep(Duration::from_millis(500));
                }
                if script == "delay_completion_50" {
                    std::thread::sleep(Duration::from_millis(50));
                }
                if script == "big_completion" {
                    let items: Vec<serde_json::Value> = (0..1000)
                        .map(|i| {
                            serde_json::json!({
                                "label": format!("item_name_{i}"),
                                "kind": 6,
                                "detail": format!("fn item_name_{i}(args) -> Out"),
                                "insertText": format!("item_name_{i}")
                            })
                        })
                        .collect();
                    reply(serde_json::json!(items));
                } else {
                    reply(
                        serde_json::json!([{ "label": "mock_item", "kind": 6, "detail": "mock detail" }]),
                    );
                }
            }
            "textDocument/hover" => {
                record_line(&record, "frame method=hover");
                reply(serde_json::json!({
                    "contents": {"kind": "markdown", "value": "mock hover"},
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}
                }));
            }
            "textDocument/definition" => {
                record_line(&record, "frame method=definition");
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string();
                if script == "definition_mixed" {
                    // F7/F8 probe: outside-root first, then a valid
                    // self location, a valid other-file location and
                    // an other-file garbage-range location.
                    let cwd = std::env::current_dir()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let other = format!("file://{cwd}/other.rs");
                    let loc = |u: &str, line: u32, c0: u32, c1: u32| {
                        serde_json::json!({
                            "uri": u,
                            "range": {
                                "start": {"line": line, "character": c0},
                                "end": {"line": line, "character": c1}
                            }
                        })
                    };
                    reply(serde_json::json!([
                        loc("file:///etc/hostname", 0, 0, 1),
                        loc(&uri, 0, 0, 1),
                        loc(&other, 0, 0, 1),
                        loc(&other, 999999, 0, 1),
                    ]));
                    continue;
                }
                let target = if script == "definition_outside" {
                    // /etc exists on every unix test host and is
                    // outside any temp workspace root.
                    "file:///etc/hostname".to_string()
                } else {
                    uri
                };
                // L2: utf-8 byte range 4..5 (the `x` in `\u{e9}\u{e9}x`).
                let (c0, c1) = if script == "definition_utf8" {
                    (4, 5)
                } else {
                    (0, 1)
                };
                reply(
                    serde_json::json!([{ "uri": target, "range": {"start": {"line": 0, "character": c0}, "end": {"line": 0, "character": c1}} }]),
                );
            }
            "textDocument/references" => {
                record_line(&record, "frame method=references");
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string();
                if script == "many_references" {
                    let locs: Vec<serde_json::Value> = (0..10_005)
                        .map(|_| {
                            serde_json::json!({
                                "uri": uri,
                                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}
                            })
                        })
                        .collect();
                    reply(serde_json::Value::Array(locs));
                    continue;
                }
                let (c0, c1) = if script == "definition_utf8" {
                    (4, 5)
                } else {
                    (0, 1)
                };
                reply(
                    serde_json::json!([{ "uri": uri, "range": {"start": {"line": 0, "character": c0}, "end": {"line": 0, "character": c1}} }]),
                );
            }
            "textDocument/formatting" => {
                let tab_size = params
                    .pointer("/options/tabSize")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let insert_spaces = params
                    .pointer("/options/insertSpaces")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                record_line(
                    &record,
                    &format!(
                        "frame method=formatting tabSize={tab_size} insertSpaces={insert_spaces}"
                    ),
                );
                if script == "format_empty" {
                    reply(serde_json::Value::Null);
                    continue;
                }
                reply(
                    serde_json::json!([{ "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": "formatted\n" }]),
                );
            }
            "textDocument/codeAction" => {
                record_line(&record, "frame method=codeAction");
                if script == "code_actions" {
                    // W14 task 1: an edit-bearing quick fix plus a
                    // command-only action (bare Command shape).
                    let uri = params
                        .pointer("/textDocument/uri")
                        .and_then(|u| u.as_str())
                        .unwrap_or("")
                        .to_string();
                    reply(serde_json::json!([
                        {
                            "title": "quick fix",
                            "kind": "quickfix",
                            "edit": { "changes": { uri: [{ "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "newText": "FIXED" }] } }
                        },
                        { "title": "run command", "command": "mock.run", "arguments": [1, "x", true] }
                    ]));
                } else {
                    reply(serde_json::json!([{ "title": "quick fix", "kind": "quickfix" }]));
                }
            }
            "textDocument/prepareRename" => {
                record_line(&record, "frame method=prepareRename");
                if script == "delay_prepare" {
                    std::thread::sleep(Duration::from_millis(500));
                }
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string();
                let pline = params
                    .pointer("/position/line")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize;
                let pchar = params
                    .pointer("/position/character")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize;
                let word_at = |text: &str| -> Option<(usize, usize, String)> {
                    let line = text.lines().nth(pline)?;
                    let bytes = line.as_bytes();
                    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
                    let mut start = pchar.min(bytes.len());
                    let mut end = start;
                    while start > 0 && is_word(bytes[start - 1]) {
                        start -= 1;
                    }
                    while end < bytes.len() && is_word(bytes[end]) {
                        end += 1;
                    }
                    if start == end {
                        return None;
                    }
                    Some((start, end, line[start..end].to_string()))
                };
                match texts.get(&uri).and_then(|t| word_at(t)) {
                    Some((start, end, word)) => {
                        reply(serde_json::json!({
                            "range": {"start": {"line": pline, "character": start}, "end": {"line": pline, "character": end}},
                            "placeholder": word
                        }));
                    }
                    None => {
                        reply(serde_json::json!({
                            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                            "placeholder": "x"
                        }));
                    }
                }
            }
            "textDocument/rename" => {
                record_line(&record, "frame method=rename");
                if script == "delay_rename" {
                    std::thread::sleep(Duration::from_millis(400));
                }
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string();
                let new_name = params
                    .pointer("/newName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("renamed")
                    .to_string();
                let version = versions.get(&uri).copied().unwrap_or(1);
                let edit = |u: &str, ver: Option<i32>| {
                    let td = match ver {
                        Some(v) => serde_json::json!({"uri": u, "version": v}),
                        None => serde_json::json!({"uri": u}),
                    };
                    serde_json::json!({
                        "textDocument": td,
                        "edits": [{ "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "newText": new_name.clone() }]
                    })
                };
                if script == "rename_multi" {
                    // W13 D1: also touch the sibling file main.rs <->
                    // lib.rs (else other.rs) in the same directory,
                    // one open doc (versioned) + one closed (unversioned).
                    let sibling = {
                        let base = uri.rsplit('/').next().unwrap_or("");
                        let dir = uri.strip_suffix(base).unwrap_or("");
                        let other = match base {
                            "main.rs" => "lib.rs",
                            "lib.rs" => "main.rs",
                            _ => "other.rs",
                        };
                        format!("{dir}{other}")
                    };
                    reply(serde_json::json!({
                        "documentChanges": [edit(&uri, Some(version)), edit(&sibling, None)]
                    }));
                } else {
                    reply(serde_json::json!({
                        "documentChanges": [edit(&uri, Some(version))]
                    }));
                }
            }
            _ => {
                record_line(&record, &format!("frame method=other:{method}"));
                if id.is_some() {
                    reply(serde_json::Value::Null);
                }
            }
        }
        if method == "exit" {
            break 'outer;
        }
    }
}
