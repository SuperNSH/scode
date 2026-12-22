//! Dual-corpus parity against `rg --json` (PRD 100 §4 item 8):
//! 5 queries x 2 corpora (many-small, few-large), matched-line
//! counts must be exactly equal. `rg` is located via `$RG`, then
//! the brief's `/home/thragg/.pi/agent/bin/rg`, then PATH; when no
//! `rg` exists the test prints a skip notice and passes (the
//! parity table in the report records the environment where it
//! ran).

use scode_search::{CancelToken, Case, CollectSink, TextQuery, search_text};
use std::path::{Path, PathBuf};
use std::process::Command;

fn rg_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("RG")
        && Path::new(&p).exists()
    {
        return Some(PathBuf::from(p));
    }
    let brief_path = Path::new("/home/thragg/.pi/agent/bin/rg");
    if brief_path.exists() {
        return Some(brief_path.to_path_buf());
    }
    // PATH lookup via `rg --version` probe is overkill; Command
    // resolution happens at spawn. Return the bare name and let
    // spawn failure skip.
    Some(PathBuf::from("rg"))
}

struct QueryCase {
    name: &'static str,
    query: TextQuery,
    rg_args: Vec<String>,
}

fn query_cases() -> Vec<QueryCase> {
    vec![
        QueryCase {
            name: "literal",
            query: TextQuery {
                pattern: "fn main".to_string(),
                case: Case::Sensitive,
                ..TextQuery::default()
            },
            rg_args: vec!["-F".to_string(), "fn main".to_string()],
        },
        QueryCase {
            name: "case-insensitive",
            query: TextQuery {
                pattern: "hello".to_string(),
                case: Case::Insensitive,
                ..TextQuery::default()
            },
            rg_args: vec!["-F".to_string(), "-i".to_string(), "hello".to_string()],
        },
        QueryCase {
            name: "whole-word",
            query: TextQuery {
                pattern: "cat".to_string(),
                case: Case::Sensitive,
                whole_word: true,
                ..TextQuery::default()
            },
            rg_args: vec!["-F".to_string(), "-w".to_string(), "cat".to_string()],
        },
        QueryCase {
            name: "regex",
            query: TextQuery {
                pattern: r"fn\s+\w+\(".to_string(),
                case: Case::Sensitive,
                is_regex: true,
                ..TextQuery::default()
            },
            rg_args: vec![r"fn\s+\w+\(".to_string()],
        },
        QueryCase {
            name: "include-glob",
            query: TextQuery {
                pattern: "needle".to_string(),
                case: Case::Sensitive,
                include: vec!["*.md".to_string()],
                ..TextQuery::default()
            },
            rg_args: vec![
                "-F".to_string(),
                "-g".to_string(),
                "*.md".to_string(),
                "needle".to_string(),
            ],
        },
    ]
}

fn rg_matched_lines(rg: &Path, root: &Path, args: &[String]) -> Option<usize> {
    let mut cmd = Command::new(rg);
    cmd.arg("--json").arg("--no-require-git");
    cmd.args(args);
    cmd.arg(root);
    let out = cmd.output().ok()?;
    // rg exits 0 (matches), 1 (no matches); both are usable.
    if !out.status.success() && out.status.code() != Some(1) {
        eprintln!(
            "rg failed status={:?} stderr={}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut count = 0usize;
    for line in text.lines() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line)
            && v.get("type").and_then(|t| t.as_str()) == Some("match")
        {
            count += 1;
        }
    }
    Some(count)
}

fn write(root: &Path, name: &str, content: &str) {
    let p = root.join(name);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).expect("mkdir");
    }
    std::fs::write(&p, content).expect("write corpus");
}

fn many_small_corpus() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), ".gitignore", "ignored.txt\n");
    write(dir.path(), "ignored.txt", "fn main needle hello cat\n");
    for f in 0..12 {
        let ext = ["rs", "txt", "md"][f % 3];
        let mut content = String::new();
        for i in 0..8 {
            content.push_str(&format!(
                "line {i} fn main() {{}} hello HELLO cat cats scatter needle {} fn helper{i}()\n",
                if i % 2 == 0 { "needle" } else { "plain" }
            ));
        }
        write(dir.path(), &format!("pkg{f}/file.{ext}"), &content);
    }
    dir
}

fn few_large_corpus() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for f in 0..3u32 {
        let mut content = String::new();
        for i in 0..4000u32 {
            if i % 97 == 0 {
                content.push_str(&format!("fn main() {{}} hello cat needle fn big{i}()\n"));
            } else if i % 13 == 0 {
                content.push_str(&format!("filler {i} cats scatter plain text here\n"));
            } else {
                content.push_str(&format!("filler {i} ordinary line of text\n"));
            }
        }
        write(
            dir.path(),
            &format!("big{f}.{}", ["rs", "txt", "md"][(f % 3) as usize]),
            &content,
        );
    }
    dir
}

#[test]
fn rg_parity_five_queries_two_corpora() {
    let Some(rg) = rg_path() else {
        eprintln!("RG_PARITY_SKIP no rg found");
        return;
    };
    // Probe: if rg cannot spawn, skip loudly in output.
    match Command::new(&rg).arg("--version").output() {
        Ok(_) => {}
        Err(e) => {
            eprintln!("RG_PARITY_SKIP rg spawn failed: {e}");
            return;
        }
    }
    let corpora: &[(&str, tempfile::TempDir)] = &[
        ("many-small", many_small_corpus()),
        ("few-large", few_large_corpus()),
    ];
    let mut rows: Vec<String> = Vec::new();
    for (corpus_name, dir) in corpora {
        let root = dir.path();
        for case in query_cases() {
            let mut sink = CollectSink::new();
            let report = search_text(None, root, &case.query, &mut sink, &CancelToken::new(), 4)
                .unwrap_or_else(|e| panic!("{} / {} search failed: {e:?}", corpus_name, case.name));
            let ours = report.matches;
            assert_eq!(ours, sink.matches.len());
            let theirs = rg_matched_lines(&rg, root, &case.rg_args)
                .unwrap_or_else(|| panic!("{} / {} rg failed", corpus_name, case.name));
            rows.push(format!(
                "RG_PARITY {corpus_name} {} ours={ours} rg={theirs}",
                case.name
            ));
            assert_eq!(
                ours, theirs,
                "{} / {} parity mismatch",
                corpus_name, case.name
            );
        }
    }
    for row in rows {
        eprintln!("{row}");
    }
}
