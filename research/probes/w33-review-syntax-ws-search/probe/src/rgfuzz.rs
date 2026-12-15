use scode_search::{Case, CollectSink, TextQuery, search_slice};
use std::path::Path;
use std::process::Command;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn pick<'a>(&mut self, pool: &'a [&'a str]) -> &'a str {
        pool[(self.next() % pool.len() as u64) as usize]
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn rg_lines(file: &Path, pattern: &str, case_flag: &str, whole_word: bool) -> Vec<u32> {
    let mut cmd = Command::new("rg");
    cmd.arg("--json")
        .arg("--fixed-strings")
        .arg("-e")
        .arg(pattern)
        .arg(case_flag);
    if whole_word {
        cmd.arg("--word-regexp");
    }
    cmd.arg(file);
    let out = match cmd.output() {
        Ok(o) => o,
        Err(e) => {
            println!("rg spawn failed: {e}");
            return Vec::new();
        }
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = Vec::new();
    for part in text.split("\"line_number\":") {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<u32>() {
            lines.push(n);
        }
    }
    lines.sort();
    lines.dedup();
    lines
}

pub fn fuzz(args: &[String]) -> i32 {
    let seed: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(7);
    let episodes: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(200);
    let base = std::env::var_os("TMPDIR")
        .map(std::path::PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from("."));
            home.join("cache/tmp")
        });
    let dir = base.join(format!("w33-rgfuzz-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("fuzz dir");
    let file = dir.join("content.bin");
    let tokens: Vec<&str> = vec![
        "needle", "Needle", "NEEDLE", "x", " ", "\u{e9}", "\u{1f980}", "abc", "a+b", ".", "n", "eedle", "caf\u{e9}", "\u{6f22}\u{5b57}",
    ];
    let patterns: Vec<&str> = vec!["needle", "Needle", "NEEDLE", "\u{e9}", "a+b", "abc", "\u{1f980}"];
    let mut rng = Rng(seed | 1);
    let mut mismatches = 0usize;
    let mut compared = 0usize;
    for ep in 0..episodes {
        let nlines = 1 + rng.below(6) as usize;
        let mut content: Vec<u8> = Vec::new();
        for li in 0..nlines {
            let ntok = rng.below(6) as usize;
            for _ in 0..ntok {
                content.extend_from_slice(rng.pick(&tokens).as_bytes());
                if rng.below(2) == 0 {
                    content.push(b' ');
                }
            }
            if rng.below(4) == 0 {
                let bad: &[u8] = match rng.below(3) {
                    0 => &[0xFF],
                    1 => &[0xC3],
                    _ => &[0x80, 0x80],
                };
                content.extend_from_slice(bad);
            }
            if li + 1 < nlines || rng.below(2) == 0 {
                if rng.below(3) == 0 {
                    content.extend_from_slice(b"\r\n");
                } else {
                    content.push(b'\n');
                }
            }
        }
        std::fs::write(&file, &content).expect("write episode");
        let pattern = rng.pick(&patterns).to_string();
        let case_idx = rng.below(3);
        let (case, flag) = match case_idx {
            0 => (Case::Sensitive, "--case-sensitive"),
            1 => (Case::Insensitive, "--ignore-case"),
            _ => (Case::Smart, "--smart-case"),
        };
        let whole_word = pattern == "needle" && rng.below(3) == 0;
        let query = TextQuery {
            pattern: pattern.clone(),
            case,
            whole_word,
            is_regex: false,
            ..TextQuery::default()
        };
        let mut sink = CollectSink::new();
        let ours = match search_slice(&file, &content, &query, &mut sink, &scode_search::CancelToken::new()) {
            Ok(_) => {
                let mut v: Vec<u32> = sink.matches.iter().map(|m| m.line + 1).collect();
                v.sort();
                v.dedup();
                v
            }
            Err(e) => {
                println!("episode {ep} search_slice err {e:?} pattern={pattern:?}");
                continue;
            }
        };
        let theirs = rg_lines(&file, &pattern, flag, whole_word);
        compared += 1;
        if ours != theirs {
            mismatches += 1;
            if mismatches <= 10 {
                println!(
                    "MISMATCH ep={ep} pattern={pattern:?} case={case:?} ww={whole_word} ours={ours:?} rg={theirs:?} content={:?}",
                    String::from_utf8_lossy(&content)
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("search-rg-fuzz seed={seed} episodes={episodes} compared={compared} mismatches={mismatches}");
    if mismatches == 0 { 0 } else { 1 }
}