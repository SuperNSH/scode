//! Real-server test (ignored by default): rust-analyzer on a
//! tiny fixture crate to first publishDiagnostics, budget
//! <= 3 s (060 section 9). Run explicitly:
//!   cargo test -p scode-lsp -- --ignored real_server_
//! Prints elapsed + RSS delta (self + child processes via
//! /proc) for the report. Fixture lives under
//! $HOME/cache/w5-lsp-fixture (never /tmp).

use scode_lsp::features::path_to_file_uri;
use scode_lsp::{Client, ClientConfig, WorkspaceTrust};
use scode_proto::{DocId, LineCol};
use std::time::{Duration, Instant};

fn vm_rss_kb(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<u64>().ok())
                .unwrap_or(0);
        }
    }
    0
}

fn children_rss_kb() -> u64 {
    let me = std::process::id();
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Ok(pid) = name.to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue;
            };
            // stat field 4 (ppid) follows the comm in parens.
            let after_comm = stat.rsplit(')').next().unwrap_or("");
            let fields: Vec<&str> = after_comm.split_whitespace().collect();
            // after comm: state ppid ...
            if fields.len() >= 2 && fields[1].parse::<u32>().unwrap_or(0) == me {
                total += vm_rss_kb(pid);
            }
        }
    }
    total
}

#[test]
#[ignore = "real rust-analyzer server; run with --ignored"]
fn real_server_rust_analyzer_first_diagnostics() {
    let home = std::env::var("HOME").unwrap_or_default();
    let fixture = std::path::PathBuf::from(format!("{home}/cache/w5-lsp-fixture"));
    let src_dir = fixture.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    let cargo_toml = fixture.join("Cargo.toml");
    if !cargo_toml.exists() {
        std::fs::write(
            &cargo_toml,
            "[package]\nname = \"w5-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
    }
    let lib_rs = src_dir.join("lib.rs");
    if !lib_rs.exists() {
        std::fs::write(&lib_rs, "pub fn add(a: i32, b: i32) -> i32 { a + b }\n").unwrap();
    }
    let text = std::fs::read_to_string(&lib_rs).unwrap();
    let uri = path_to_file_uri(&lib_rs);

    let rss_before = vm_rss_kb(std::process::id()) + children_rss_kb();
    let started = Instant::now();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut config = ClientConfig::new(fixture.clone());
    config.supervisor_config.init_timeout = Duration::from_secs(20);
    config.request_timeout = Duration::from_secs(30);
    config.supervisor_config.shutdown_timeout = Duration::from_millis(800);
    let client = Client::start(config, WorkspaceTrust::Trusted, rt.handle().clone()).unwrap();
    // M6 lazy spawn: opening the document is what spawns the
    // server, so open before waiting for Ready.
    let doc = DocId::new(1);
    client.open_document(doc, &uri, "rust", &text).unwrap();
    // Wait Ready.
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let ready = client.status().iter().any(|s| {
            s.server_id.as_ref() == "rust-analyzer" && s.state == scode_lsp::ServerState::Ready
        });
        if ready {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "rust-analyzer never Ready: {:?}",
            client.status()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while !client.has_diagnostics(&uri) {
        assert!(
            Instant::now() < deadline,
            "no publishDiagnostics within budget window"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let elapsed = started.elapsed();
    // Functional proof beyond diagnostics: completion responds.
    let items = rt.block_on(client.completion(doc, LineCol::new(0, 7)));
    let rss_after = vm_rss_kb(std::process::id()) + children_rss_kb();
    eprintln!(
        "real_server elapsed_to_first_diagnostics={elapsed:?} rss_before_kb={rss_before} rss_after_kb={rss_after} rss_delta_kb={} completion={:?}",
        rss_after.saturating_sub(rss_before),
        items.map(|v| v.items.len())
    );
    let _ = rt.block_on(client.shutdown());
    rt.shutdown_timeout(Duration::from_secs(3));
    assert!(
        elapsed <= Duration::from_secs(3),
        "rust-analyzer to first diagnostics {elapsed:?} exceeds 3s budget"
    );
}
