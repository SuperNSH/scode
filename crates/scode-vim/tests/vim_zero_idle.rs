//! Zero idle cost: no thread, no static, no I/O, no timer, a KiB-sized keymap. The thread
//! count of the test process is read from `/proc/self/task` before and after 10 000 keys;
//! the source is scanned for the calls that would start a thread, a timer, read the
//! environment or touch the file system.

mod common;

use common::*;
use scode_vim::VimKeymap;

fn tasks() -> Vec<String> {
    let mut ids: Vec<String> = std::fs::read_dir("/proc/self/task")
        .map(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids
}

#[test]
fn ten_thousand_keys_start_no_thread() {
    let mut h = ed("fn main() {\n    let x = 1;\n    let y = 2;\n    x + y\n}\n");
    let before = tasks();
    for _ in 0..1000 {
        feed(&mut h, "wdwggj0x%p");
    }
    let after = tasks();
    let fresh: Vec<&String> = after.iter().filter(|t| !before.contains(t)).collect();
    assert!(
        fresh.is_empty(),
        "10 000 keys must not start a thread: new tasks {fresh:?} ({} before, {} after)",
        before.len(),
        after.len()
    );
    h.doc.undo();
    assert!(cur(&h).0 < 5, "the cursor stays on the file: {:?}", cur(&h));
}

#[test]
fn a_fresh_keymap_and_a_hundred_keys_stay_under_64_kib() {
    let mut vm = VimKeymap::new();
    let base = std::mem::size_of::<VimKeymap>() + vm.heap_bytes();
    let mut h = ed("one two three\nfour five six\n");
    feed(&mut h, "wdwciwfoo<esc>yyjpjVd:w<cr>:q<cr>/two<cr>nN");
    vm = std::mem::replace(&mut h.vm, VimKeymap::new());
    let after = std::mem::size_of::<VimKeymap>() + vm.heap_bytes();
    assert!(base < 64 * 1024, "{base} bytes");
    assert!(after < 64 * 1024, "{after} bytes after 100 keys");
    assert!(after > 0);
}

#[test]
fn the_crate_never_spawns_times_or_touches_the_environment() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let banned = [
        "available_parallelism",
        "thread::",
        "tokio",
        "static mut",
        "thread_local",
        "lazy_static",
        "OnceLock",
        "OnceCell",
        "std::env",
        "var_os",
        "fs::",
        "File::open",
        "net::",
        "Command::new",
        "Instant::now",
        "SystemTime",
        "unsafe {",
        "unsafe fn",
        "unsafe impl",
        "Box::leak",
    ];
    let mut offenders = Vec::new();
    for entry in std::fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (i, line) in text.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//!") || code.starts_with("///") {
                continue;
            }
            let is_static = |w: &str| {
                let mut found = false;
                let mut rest = code;
                while let Some(at) = rest.find("static ") {
                    let before = &rest[..at];
                    let is_ref = before.ends_with('&') || before.ends_with("'");
                    if !is_ref {
                        found = true;
                    }
                    rest = &rest[at + 7..];
                }
                let _ = w;
                found
            };
            if is_static("static ") {
                offenders.push(format!(
                    "{}:{}: a static",
                    path.file_name().unwrap().to_string_lossy(),
                    i + 1
                ));
            }
            for b in banned {
                if code.contains(b) {
                    offenders.push(format!(
                        "{}:{}: {b}",
                        path.file_name().unwrap().to_string_lossy(),
                        i + 1
                    ));
                }
            }
        }
    }
    assert!(offenders.is_empty(), "{}", offenders.join("\n"));
}
