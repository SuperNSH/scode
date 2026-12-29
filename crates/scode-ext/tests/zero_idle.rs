//! Zero-idle proof for the non-`wasm` modules: no thread appears across 10 000 `authorize`
//! calls, and the sources outside `src/wasm/` contain no `thread::spawn`, no `static`, no
//! `Instant::now` and no `unsafe`.

use std::path::PathBuf;

use scode_ext::capability::{Capability, authorize};

fn task_count() -> usize {
    std::fs::read_dir("/proc/self/task")
        .map(|entries| entries.filter_map(Result::ok).count())
        .unwrap_or(0)
}

#[test]
fn zero_idle_sources_and_threads() {
    scan_sources();
    let request = [Capability::EditorRead, Capability::UiStatus];
    let grants = [Capability::UiStatus, Capability::LegacyEditorRead];
    let before = task_count();
    assert!(before > 0, "/proc/self/task must be readable on Linux");
    for _ in 0..10_000 {
        authorize(&request, &grants).unwrap();
    }
    assert_eq!(task_count(), before);
}

fn sources() -> Vec<PathBuf> {
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    root.push("src");
    let mut stack = vec![root];
    let mut files = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name != "wasm") {
                    stack.push(path);
                }
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    assert!(
        files.len() >= 6,
        "expected the core modules, found {files:?}"
    );
    files
}

fn scan_sources() {
    for path in sources() {
        let text: String = std::fs::read_to_string(&path)
            .unwrap()
            .replace("#![forbid(unsafe_code)]", "");
        let text: Vec<&str> = text
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect();
        let text = text
            .join("\n")
            .replace("&'static", "")
            .replace("\"static\"", "");
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(!text.contains("thread::spawn"), "{name}: thread::spawn");
        assert!(!text.contains("std::thread"), "{name}: std::thread");
        assert!(!text.contains("Instant::now"), "{name}: Instant::now");
        assert!(!text.contains("SystemTime::now"), "{name}: SystemTime::now");
        assert!(!text.contains("unsafe"), "{name}: unsafe");
        for (index, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("").trim();
            if code.contains("static") {
                let rest = code.split("static").nth(1).unwrap_or("").trim_start();
                assert!(
                    rest.starts_with(':'),
                    "{}:{}: non-reference static: {code}",
                    name,
                    index + 1
                );
            }
        }
    }
}
