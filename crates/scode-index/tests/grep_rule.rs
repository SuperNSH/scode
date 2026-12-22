//! Grep rule (ADR-0010): fff's tracing/panic-hook installers must never
//! appear in non-comment code under `src/`. Those two calls are the only
//! path that installs fff's SIGSEGV handler and replaces the host panic
//! hook, so scode keeps sole ownership of crash reporting. This test
//! file lives outside `src/` precisely so the forbidden identifiers
//! below do not trip the rule.

use std::path::Path;

const FORBIDDEN: [&str; 2] = ["init_tracing", "install_panic_hook"];

fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let mut in_string = false;
    let mut in_char = false;
    while i < bytes.len() {
        let b = bytes[i];
        let next = bytes.get(i + 1).copied();
        if in_line_comment {
            if b == b'\n' {
                in_line_comment = false;
                out.push('\n');
            }
            i += 1;
            continue;
        }
        if in_block_comment {
            if b == b'*' && next == Some(b'/') {
                in_block_comment = false;
                i += 2;
                continue;
            }
            if b == b'\n' {
                out.push('\n');
            }
            i += 1;
            continue;
        }
        if in_string {
            out.push(b as char);
            if b == b'\\'
                && let Some(n) = next
            {
                out.push(n as char);
                i += 2;
                continue;
            }
            if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if in_char {
            out.push(b as char);
            if b == b'\\'
                && let Some(n) = next
            {
                out.push(n as char);
                i += 2;
                continue;
            }
            if b == b'\'' {
                in_char = false;
            }
            i += 1;
            continue;
        }
        match (b, next) {
            (b'/', Some(b'/')) => {
                in_line_comment = true;
                i += 2;
            }
            (b'/', Some(b'*')) => {
                in_block_comment = true;
                i += 2;
            }
            (b'"', _) => {
                in_string = true;
                out.push(b as char);
                i += 1;
            }
            (b'\'', _) => {
                // Lifetimes look like chars to this scanner; treating a
                // lifetime as char-start can hide code until the next
                // quote, which only weakens this check (conservative in
                // the wrong direction), so only enter char mode when the
                // previous emitted char cannot end an identifier.
                let prev_ok = out
                    .chars()
                    .next_back()
                    .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
                if prev_ok {
                    in_char = true;
                }
                out.push(b as char);
                i += 1;
            }
            _ => {
                out.push(b as char);
                i += 1;
            }
        }
    }
    out
}

fn collect_rs(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let rd = std::fs::read_dir(dir).expect("read src dir");
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn fff_hook_installers_never_appear_in_src_code() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs(&src, &mut files);
    assert!(!files.is_empty());
    for file in &files {
        let text = std::fs::read_to_string(file).expect("read src file");
        let code = strip_comments(&text);
        for bad in FORBIDDEN {
            assert!(
                !code.contains(bad),
                "{} must never call fff's {bad} (ADR-0010)",
                file.display()
            );
        }
    }
}
