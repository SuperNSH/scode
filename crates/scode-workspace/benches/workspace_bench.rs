//! Divan benchmarks for `scode-workspace` (090 §13 budgets; see
//! `research/notes/W5-workspace.md` for measured numbers).
//! Fixtures live under `$HOME/cache/w5-workspace-bench/` (never
//! `/tmp`, per the brief's environment rules for usr1).

use scode_workspace::encoding::{decode, detect};
use scode_workspace::fs::{FileSystem, FsyncPolicy, LocalFs, WriteOptions};
use scode_workspace::session::{Session, TabState};
use scode_workspace::settings::{SettingsSources, SettingsStore};
use scode_workspace::watch::{FsEvent, coalesce};
use std::path::PathBuf;

fn main() {
    divan::main();
}

fn bench_root() -> PathBuf {
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let root = home.join("cache/w5-workspace-bench");
    let _ = std::fs::create_dir_all(&root);
    root
}

fn filler_bytes(target: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(target);
    let mut line_no = 0usize;
    while out.len() < target {
        out.extend_from_slice(
            format!("line {line_no:06} some reasonably ordinary content here\n").as_bytes(),
        );
        line_no += 1;
    }
    out.truncate(target);
    out
}

fn to_utf16le(bytes: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// `save_1mb_ack` budget: write_atomic 1 MiB incl. fsync file+dir ≤ 20 ms.
#[divan::bench]
fn save_1mb_ack(bencher: divan::Bencher) {
    let fs = LocalFs::with_trash_root(bench_root().join("trash"));
    let path = bench_root().join("save-1mb.txt");
    let bytes = filler_bytes(1024 * 1024);
    bencher.bench_local(|| {
        let report = fs.write_atomic(
            &path,
            divan::black_box(&bytes),
            WriteOptions::new(FsyncPolicy::FileDir),
        );
        let _ = divan::black_box(report.map(|r| r.bytes_written));
    });
}

/// Fsync-policy cost control: same write with file-only fsync.
#[divan::bench]
fn save_1mb_file_only(bencher: divan::Bencher) {
    let fs = LocalFs::with_trash_root(bench_root().join("trash"));
    let path = bench_root().join("save-1mb-file-only.txt");
    let bytes = filler_bytes(1024 * 1024);
    bencher.bench_local(|| {
        let report = fs.write_atomic(
            &path,
            divan::black_box(&bytes),
            WriteOptions::new(FsyncPolicy::FileOnly),
        );
        let _ = divan::black_box(report.map(|r| r.bytes_written));
    });
}

/// `detect_encoding_1mb_utf8` budget: ≤ 2 ms.
#[divan::bench]
fn detect_encoding_1mb_utf8(bencher: divan::Bencher) {
    let bytes = filler_bytes(1024 * 1024);
    bencher.bench_local(|| divan::black_box(detect(divan::black_box(&bytes))));
}

/// `detect_encoding_1mb_utf16le` budget: ≤ 2 ms (fixture ≈ 2 MiB of
/// UTF-16LE for 1 MiB of text; the budget name follows the brief).
#[divan::bench]
fn detect_encoding_1mb_utf16le(bencher: divan::Bencher) {
    let bytes = to_utf16le(&filler_bytes(1024 * 1024));
    bencher.bench_local(|| divan::black_box(detect(divan::black_box(&bytes))));
}

/// `settings_load_jsonc` budget: ≤ 1 ms for a small layered fixture.
#[divan::bench]
fn settings_load_jsonc(bencher: divan::Bencher) {
    let sources = SettingsSources {
        user: Some(
            "{\n // user layer\n \"editor\": {\"tab_size\": 2, \"insert_spaces\": true},\n}\n"
                .to_string(),
        ),
        vscode: Some("{\"editor\": {\"soft_wrap\": true}}".to_string()),
        scode: Some("{\"document\": {\"diff_byte_cap\": 131072},}".to_string()),
        env: vec![("SCODE__EDITOR__TAB_SIZE".to_string(), "3".to_string())],
    };
    bencher.bench_local(|| {
        divan::black_box(SettingsStore::load_from_sources(divan::black_box(&sources)));
    });
}

/// `session_restore_100_tabs` budget: ≤ 100 ms.
#[divan::bench]
fn session_restore_100_tabs(bencher: divan::Bencher) {
    let fs = LocalFs::with_trash_root(bench_root().join("trash"));
    let path = bench_root().join("session-100-tabs.json");
    let mut session = Session::new();
    session.window.open_tabs = (0..100)
        .map(|i| TabState {
            cursor_line: i as u32,
            cursor_col: 4,
            ..TabState::new(format!("/ws/project/file{i:03}.rs"))
        })
        .collect();
    session.window.active_tab = Some(42);
    let _ = session.save(&fs, &path);
    bencher.bench_local(|| {
        let loaded = Session::load(&fs, divan::black_box(&path));
        let _ = divan::black_box(loaded.map(|l| l.session.window.open_tabs.len()));
    });
}

/// `watcher_coalesce_batch` budget: 1k synthetic events ≤ 16 ms.
#[divan::bench]
fn watcher_coalesce_batch(bencher: divan::Bencher) {
    let mut events: Vec<FsEvent> = Vec::with_capacity(1000);
    for i in 0..500 {
        events.push(FsEvent::created(format!("/ws/file{i:04}.txt")));
        events.push(FsEvent::modified(format!("/ws/file{i:04}.txt")));
    }
    bencher.bench_local(|| divan::black_box(coalesce(divan::black_box(&events))));
}

/// Adversarial coalesce burst (W7 H3): 5k create+delete pairs.
#[divan::bench]
fn watcher_coalesce_create_delete_all(bencher: divan::Bencher) {
    let mut events: Vec<FsEvent> = Vec::with_capacity(10_000);
    for i in 0..5000 {
        events.push(FsEvent::created(format!("/ws/file{i:04}.txt")));
    }
    for i in 0..5000 {
        events.push(FsEvent::removed(format!("/ws/file{i:04}.txt")));
    }
    bencher.bench_local(|| divan::black_box(coalesce(divan::black_box(&events))));
}

/// Small-read control for size-aware LocalFs::read (#6).
#[divan::bench]
fn read_100b(bencher: divan::Bencher) {
    let fs = LocalFs::with_trash_root(bench_root().join("trash"));
    let path = bench_root().join("read-100b.txt");
    let _ = std::fs::write(&path, vec![b'x'; 100]);
    bencher.bench_local(|| {
        let got = fs.read(divan::black_box(&path), 1024 * 1024);
        let _ = divan::black_box(got.map(|b| b.len()));
    });
}

/// Large-read control for size-aware LocalFs::read (#6).
#[divan::bench]
fn read_100mib(bencher: divan::Bencher) {
    let fs = LocalFs::with_trash_root(bench_root().join("trash"));
    let path = bench_root().join("read-100mib.bin");
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) != 100 * 1024 * 1024 {
        let _ = std::fs::write(&path, vec![b'y'; 100 * 1024 * 1024]);
    }
    bencher.bench_local(|| {
        let got = fs.read(divan::black_box(&path), 200 * 1024 * 1024);
        let _ = divan::black_box(got.map(|b| b.len()));
    });
}

/// Decode-path sanity control for the encoding benches (not a
/// budgeted name; keeps `decode` honest next to `detect`).
#[divan::bench]
fn decode_1mb_utf8(bencher: divan::Bencher) {
    let bytes = filler_bytes(1024 * 1024);
    bencher.bench_local(|| {
        let decoded = decode(divan::black_box(&bytes));
        divan::black_box(decoded.text.len())
    });
}
