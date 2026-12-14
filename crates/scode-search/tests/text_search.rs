//! Integration tests for workspace text search.

use scode_index::{FileIndex, IgnoreIndex};
use scode_proto::ErrorCode;
use scode_search::{CancelToken, Case, CollectSink, FileMatch, MatchSink, TextQuery, search_text};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).expect("mkdir");
    }
    std::fs::write(&p, content).expect("write fixture");
    p
}

fn run(root: &Path, q: &TextQuery) -> (Vec<FileMatch>, scode_search::SearchReport) {
    let mut sink = CollectSink::new();
    let report = search_text(None, root, q, &mut sink, &CancelToken::new(), 4)
        .expect("search should succeed");
    (sink.matches, report)
}

fn literal(pattern: &str) -> TextQuery {
    TextQuery {
        pattern: pattern.to_string(),
        case: Case::Sensitive,
        ..TextQuery::default()
    }
}

#[test]
fn literal_matches_and_coordinates() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(
        dir.path(),
        "a.txt",
        "fn main() {}\n\u{1f980} needle here\nnothing\n",
    );
    let (matches, report) = run(dir.path(), &literal("needle"));
    assert_eq!(report.matches, 1);
    assert_eq!(matches.len(), 1);
    let m = &matches[0];
    assert_eq!(m.line, 1, "0-based line");
    assert_eq!(m.column_utf16, 3, "crab is 2 UTF-16 units + space");
    assert_eq!(m.range.end - m.range.start, 6);
    assert!(m.line_text.contains("needle"));
}

#[test]
fn case_modes() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.txt", "Hello\nhello\nHELLO\n");
    // Smart with uppercase in pattern: sensitive.
    let q = TextQuery {
        pattern: "Hello".to_string(),
        case: Case::Smart,
        ..TextQuery::default()
    };
    let (m, _) = run(dir.path(), &q);
    assert_eq!(m.len(), 1, "smart uppercase is sensitive");
    // Smart lowercase: insensitive.
    let q = TextQuery {
        pattern: "hello".to_string(),
        case: Case::Smart,
        ..TextQuery::default()
    };
    let (m, _) = run(dir.path(), &q);
    assert_eq!(m.len(), 3);
    // Insensitive explicit.
    let q = TextQuery {
        pattern: "HELLO".to_string(),
        case: Case::Insensitive,
        ..TextQuery::default()
    };
    let (m, _) = run(dir.path(), &q);
    assert_eq!(m.len(), 3);
    // Sensitive explicit.
    let (m, _) = run(dir.path(), &literal("hello"));
    assert_eq!(m.len(), 1);
}

#[test]
fn whole_word() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(
        dir.path(),
        "a.txt",
        "cat\ncats\nscatter\na cat here\ncat.\n",
    );
    let q = TextQuery {
        whole_word: true,
        ..literal("cat")
    };
    let (m, _) = run(dir.path(), &q);
    assert_eq!(m.len(), 3, "cat, 'a cat here', 'cat.'");
    let (m2, _) = run(dir.path(), &literal("cat"));
    assert_eq!(m2.len(), 5);
}

#[test]
fn regex_query() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(
        dir.path(),
        "a.rs",
        "fn main() {}\nfn helper(x: i32) {}\nlet y = 1;\n",
    );
    let q = TextQuery {
        pattern: r"fn\s+\w+\(".to_string(),
        is_regex: true,
        case: Case::Sensitive,
        ..TextQuery::default()
    };
    let (m, report) = run(dir.path(), &q);
    assert_eq!(report.matches, 2);
    let mut lens: Vec<u32> = m.iter().map(|x| x.range.end - x.range.start).collect();
    lens.sort_unstable();
    assert_eq!(lens, vec![8, 10], "'fn main(' and 'fn helper('");
}

#[test]
fn include_exclude_globs() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.rs", "needle\n");
    write(dir.path(), "b.md", "needle\n");
    write(dir.path(), "c.txt", "needle\n");
    let q = TextQuery {
        include: vec!["*.rs".to_string(), "*.md".to_string()],
        exclude: vec!["b.md".to_string()],
        ..literal("needle")
    };
    let (m, _) = run(dir.path(), &q);
    assert_eq!(m.len(), 1);
    assert!(m[0].path.ends_with("a.rs"), "got {}", m[0].path.display());
}

#[test]
fn max_results_truncates() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.txt", &"needle\n".repeat(10));
    let q = TextQuery {
        max_results: 3,
        ..literal("needle")
    };
    let (m, report) = run(dir.path(), &q);
    assert_eq!(m.len(), 3);
    assert_eq!(report.matches, 3);
    assert!(report.truncated);
}

struct StopAtFirst {
    pub seen: usize,
}

impl MatchSink for StopAtFirst {
    fn on_file(&mut self, _path: &Path) -> bool {
        true
    }
    fn on_match(&mut self, _m: FileMatch) -> bool {
        self.seen += 1;
        false
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[FileMatch]) {}
}

#[test]
fn sink_false_stops() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.txt", &"needle\n".repeat(50));
    let mut sink = StopAtFirst { seen: 0 };
    let report = search_text(
        None,
        dir.path(),
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        2,
    )
    .expect("search");
    assert_eq!(sink.seen, 1);
    assert_eq!(report.matches, 1);
}

#[test]
fn binary_and_large_files_skipped() {
    let dir = tempfile::tempdir().expect("tempdir");
    // NUL in first 8 KiB.
    let mut bin = b"needle \x00 more needle\n".to_vec();
    bin.extend_from_slice(&b"needle\n".repeat(4));
    std::fs::write(dir.path().join("bin.dat"), &bin).expect("write");
    // > 5 MiB.
    let mut big = String::from("needle\n");
    big.push_str(&"a".repeat(5 * 1024 * 1024));
    write(dir.path(), "big.txt", &big);
    write(dir.path(), "ok.txt", "needle\n");
    let (m, report) = run(dir.path(), &literal("needle"));
    assert_eq!(m.len(), 1, "only ok.txt matches: {m:?}");
    assert!(m[0].path.ends_with("ok.txt"));
    assert_eq!(report.files, 3, "all three files examined");
}

#[test]
fn gitignore_honoured_without_git_dir() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), ".gitignore", "ignored.txt\n");
    write(dir.path(), "ignored.txt", "needle\n");
    write(dir.path(), "kept.txt", "needle\n");
    let (m, _) = run(dir.path(), &literal("needle"));
    assert_eq!(m.len(), 1);
    assert!(m[0].path.ends_with("kept.txt"));
}

#[test]
fn index_supplied_skips_walk() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "old.txt", "needle\n");
    let index = IgnoreIndex::open(dir.path()).expect("open index");
    let stats = index.wait_ready(Duration::from_secs(10)).expect("ready");
    assert!(stats.complete, "index scan complete: {stats:?}");
    // A file created after indexing must not be found via the index.
    write(dir.path(), "new.txt", "needle\n");
    let mut sink = CollectSink::new();
    let report = search_text(
        Some(&index),
        dir.path(),
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        4,
    )
    .expect("indexed search");
    assert_eq!(report.matches, 1, "only the indexed file");
    assert!(sink.matches[0].path.ends_with("old.txt"));
    // The walker finds both.
    let (m, _) = run(dir.path(), &literal("needle"));
    assert_eq!(m.len(), 2);
}

#[test]
fn symlink_policy() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "real/file.txt", "needle\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("linkdir"))
        .expect("symlink");
    #[cfg(not(unix))]
    return;
    let (m, _) = run(dir.path(), &literal("needle"));
    assert_eq!(m.len(), 1, "dir symlink not followed by default");
    let q = TextQuery {
        follow_symlinks: true,
        ..literal("needle")
    };
    let (m, _) = run(dir.path(), &q);
    assert_eq!(m.len(), 2, "both real/ and linkdir/ copies");
}

#[test]
fn workers_give_same_results() {
    let dir = tempfile::tempdir().expect("tempdir");
    for f in 0..30 {
        write(
            dir.path(),
            &format!("f{f:02}.txt"),
            "needle one\nplain\nneedle two\n",
        );
    }
    fn collect(root: &Path, workers: usize) -> Vec<(PathBuf, u32)> {
        let mut sink = CollectSink::new();
        search_text(
            None,
            root,
            &TextQuery {
                pattern: "needle".to_string(),
                case: Case::Sensitive,
                ..TextQuery::default()
            },
            &mut sink,
            &CancelToken::new(),
            workers,
        )
        .expect("search");
        let mut v: Vec<(PathBuf, u32)> = sink
            .matches
            .iter()
            .map(|m| (m.path.clone(), m.line))
            .collect();
        v.sort();
        v
    }
    assert_eq!(collect(dir.path(), 1), collect(dir.path(), 8));
    assert_eq!(collect(dir.path(), 0).len(), 60);
}

#[test]
fn invalid_inputs_are_parse_errors_not_panics() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.txt", "needle\n");
    let bad_regex = TextQuery {
        pattern: "[".to_string(),
        is_regex: true,
        ..TextQuery::default()
    };
    let err = bad_regex.validate().expect_err("bad regex");
    assert_eq!(err.code, ErrorCode::Parse);
    assert!(err.message.contains('['), "carries pattern: {err}");

    let bad_glob = TextQuery {
        include: vec!["[".to_string()],
        ..literal("needle")
    };
    let err = bad_glob.validate().expect_err("bad glob");
    assert_eq!(err.code, ErrorCode::Parse);

    let err = TextQuery::default().validate().expect_err("empty");
    assert_eq!(err.code, ErrorCode::Parse);

    let missing = dir.path().join("does-not-exist");
    let mut sink = CollectSink::new();
    let err = search_text(
        None,
        &missing,
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect_err("missing root");
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[test]
fn single_file_root_and_unicode_line() {
    let dir = tempfile::tempdir().expect("tempdir");
    let p = write(dir.path(), "a.txt", "\u{4e2d}\u{6587} needle \u{1f980}\n");
    let (m, _) = run(&p, &literal("needle"));
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].column_utf16, 3, "two CJK chars + space");
    assert!(m[0].line_text.contains('\u{1f980}'));
}

#[test]
fn already_cancelled_token_returns_cancelled() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.txt", "needle\n");
    let token = CancelToken::new();
    token.cancel();
    let mut sink = CollectSink::new();
    let report = search_text(None, dir.path(), &literal("needle"), &mut sink, &token, 2)
        .expect("cancelled search is Ok with cancelled report");
    assert!(report.cancelled);
    assert_eq!(report.matches, 0);
    assert!(token.is_acknowledged());
}
