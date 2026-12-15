//! Integration tests for workspace text search.

use scode_index::{FileIndex, IgnoreIndex};
use scode_proto::ErrorCode;
use scode_search::{
    CancelToken, Case, CollectSink, FileMatch, MatchSink, PaletteMatcher, TextQuery, search_slice,
    search_text,
};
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
    fn on_match(&mut self, _m: &FileMatch) -> bool {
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

#[test]
fn h1_regex_whole_word_span_matches_rg() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.txt", "scatter cat here\n");
    let q = TextQuery {
        pattern: "cat".to_string(),
        case: Case::Sensitive,
        is_regex: true,
        whole_word: true,
        ..TextQuery::default()
    };
    let (m, _) = run(dir.path(), &q);
    assert_eq!(m.len(), 1);
    assert_eq!(
        m[0].column_utf16, 8,
        "span must be the whole-word match at col 8, not inside scatter"
    );
    assert_eq!((m[0].range.start, m[0].range.end), (8, 11));
}

#[test]
fn h1_crlf_regex_span_includes_cr() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), b"cat\r\n").expect("write");
    let q = TextQuery {
        pattern: r"cat\r$".to_string(),
        case: Case::Sensitive,
        is_regex: true,
        ..TextQuery::default()
    };
    let (m, _) = run(dir.path(), &q);
    assert_eq!(m.len(), 1);
    assert_eq!(
        (m[0].range.start, m[0].range.end),
        (0, 4),
        "rg submatch for cat\r$ is 0..4"
    );
}

#[test]
fn h1_non_utf8_absolute_ranges_in_lossy_coordinates() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("a.txt"),
        b"\xff\xff\xff\xff\xff needle a\nneedle b\n",
    )
    .expect("write");
    let (m, _) = run(dir.path(), &literal("needle"));
    assert_eq!(m.len(), 2);
    assert_eq!(
        (m[0].range.start, m[0].range.end),
        (6, 12),
        "first: {:?}",
        m[0]
    );
    assert_eq!(
        (m[1].range.start, m[1].range.end),
        (15, 21),
        "second absolute range must use lossy line starts: {:?}",
        m[1]
    );
    assert_eq!(m[1].column_utf16, 0);
}

struct DoneLenSink {
    done_lens: Vec<usize>,
    seen: usize,
    false_on_first: bool,
    done_calls: usize,
}

impl MatchSink for DoneLenSink {
    fn on_file(&mut self, _path: &Path) -> bool {
        true
    }
    fn on_match(&mut self, _m: &FileMatch) -> bool {
        self.seen += 1;
        !self.false_on_first
    }
    fn on_file_done(&mut self, _path: &Path, matches: &[FileMatch]) {
        self.done_calls += 1;
        self.done_lens.push(matches.len());
    }
}

#[test]
fn h2_cap_bounds_per_file_work_and_done_slice() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.txt", &"needle\n".repeat(5000));
    let q = TextQuery {
        max_results: 3,
        ..literal("needle")
    };
    let mut sink = DoneLenSink {
        done_lens: Vec::new(),
        seen: 0,
        false_on_first: false,
        done_calls: 0,
    };
    let report =
        search_text(None, dir.path(), &q, &mut sink, &CancelToken::new(), 2).expect("search");
    assert_eq!(report.matches, 3);
    assert!(report.truncated);
    assert_eq!(
        sink.done_lens,
        vec![3],
        "worker must stop at the cap and on_file_done receives only the emitted prefix"
    );
}

#[test]
fn l2_sink_false_suppresses_on_file_done() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.txt", &"needle\n".repeat(20));
    let mut sink = DoneLenSink {
        done_lens: Vec::new(),
        seen: 0,
        false_on_first: true,
        done_calls: 0,
    };
    let report = search_text(
        None,
        dir.path(),
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect("search");
    assert_eq!(sink.seen, 1);
    assert_eq!(report.matches, 1);
    assert_eq!(
        sink.done_calls, 0,
        "no sink calls after on_match returns false"
    );
}

#[test]
fn l5_max_results_zero_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "a.txt", "needle\n");
    let q = TextQuery {
        pattern: "absent_zzz".to_string(),
        case: Case::Sensitive,
        max_results: 0,
        ..TextQuery::default()
    };
    let mut sink = CollectSink::new();
    let report =
        search_text(None, dir.path(), &q, &mut sink, &CancelToken::new(), 1).expect("search");
    assert_eq!(report.matches, 0);
    assert!(
        report.truncated,
        "max_results=0 is a truncated empty report even with no matches"
    );
    let q = TextQuery {
        max_results: 0,
        ..literal("needle")
    };
    let mut sink = CollectSink::new();
    let report =
        search_text(None, dir.path(), &q, &mut sink, &CancelToken::new(), 1).expect("search");
    assert_eq!(report.matches, 0);
    assert!(report.truncated);
    assert!(
        sink.files.is_empty(),
        "max_results=0 must not call on_file: {:?}",
        sink.files
    );
}

#[test]
fn l4_palette_non_ascii_chars() {
    let m = PaletteMatcher::new(&["\u{00ed}\u{00a9}"]);
    assert!(
        m.match_query("\u{00e9}", 10).is_empty(),
        "é must not match í© across byte boundaries"
    );
    let m = PaletteMatcher::new(&["caf\u{00e9}", "\u{00c9}clair"]);
    let hits = m.match_query("\u{00e9}", 10);
    assert_eq!(
        hits.len(),
        2,
        "é matches é and É (insensitive lowercase query): {hits:?}"
    );
}

#[cfg(unix)]
#[test]
fn m2_text_walker_skips_file_symlinks_by_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let outside = tempfile::tempdir().expect("outside");
    write(dir.path(), "real/file.txt", "needle\n");
    write(outside.path(), "ext.txt", "needle\n");
    std::os::unix::fs::symlink(
        dir.path().join("real/file.txt"),
        dir.path().join("link.txt"),
    )
    .expect("symlink");
    std::os::unix::fs::symlink(
        outside.path().join("ext.txt"),
        dir.path().join("extlink.txt"),
    )
    .expect("symlink");
    let (m, _) = run(dir.path(), &literal("needle"));
    assert_eq!(m.len(), 1, "default must not follow file symlinks: {m:?}");
    let q = TextQuery {
        follow_symlinks: true,
        ..literal("needle")
    };
    let (m, _) = run(dir.path(), &q);
    assert_eq!(m.len(), 3, "follow_symlinks=true searches all three: {m:?}");
}

#[cfg(unix)]
#[test]
fn m2_index_path_skips_file_symlinks_by_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "real/file.txt", "needle\n");
    std::os::unix::fs::symlink(
        dir.path().join("real/file.txt"),
        dir.path().join("link.txt"),
    )
    .expect("symlink");
    let index = IgnoreIndex::open(dir.path()).expect("open index");
    let _ = index.wait_ready(Duration::from_secs(10)).expect("ready");
    let mut sink = CollectSink::new();
    let report = search_text(
        Some(&index),
        dir.path(),
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        2,
    )
    .expect("search");
    assert_eq!(
        report.matches, 1,
        "index path must apply the walker symlink policy: {:?}",
        sink.matches
    );
    assert!(sink.matches[0].path.ends_with("real/file.txt"));
}

#[test]
fn m6_index_path_skips_hidden_files_like_walker() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "visible.txt", "needle\n");
    write(dir.path(), ".hidden.txt", "needle\n");
    write(dir.path(), ".hdir/inner.txt", "needle\n");
    let index = IgnoreIndex::open(dir.path()).expect("open index");
    let _ = index.wait_ready(Duration::from_secs(10)).expect("ready");
    let mut sink = CollectSink::new();
    let report = search_text(
        Some(&index),
        dir.path(),
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        2,
    )
    .expect("search");
    assert_eq!(
        report.matches, 1,
        "index enumeration must skip hidden files like the walker: {:?}",
        sink.matches
    );
    let (m, _) = run(dir.path(), &literal("needle"));
    assert_eq!(m.len(), 1);
}

struct FakeIndex {
    paths: Vec<PathBuf>,
    complete: bool,
    capped: bool,
    files: usize,
}

impl FileIndex for FakeIndex {
    fn wait_ready(&self, _timeout: Duration) -> scode_proto::ScodeResult<scode_index::IndexStats> {
        Ok(self.stats())
    }
    fn search_paths(
        &self,
        _query: &str,
        _limit: usize,
    ) -> scode_proto::ScodeResult<Vec<scode_index::PathMatch>> {
        Ok(self
            .paths
            .iter()
            .cloned()
            .map(|path| scode_index::PathMatch {
                path,
                score: 1.0,
                frecency: 0,
                source: scode_index::MatchSource::Ignore,
            })
            .collect())
    }
    fn watch(&self) -> scode_proto::ScodeResult<scode_index::WatchHandle> {
        Err(scode_proto::ScodeError::new(
            scode_proto::ErrorCode::Unsupported,
            "fake index has no watch",
        ))
    }
    fn record_open(&self, _path: &Path) {}
    fn stats(&self) -> scode_index::IndexStats {
        scode_index::IndexStats {
            files: self.files,
            dirs: 0,
            bytes: 0,
            complete: self.complete,
            capped: self.capped,
            engine: scode_index::EngineId::Ignore,
            rss_bytes: None,
        }
    }
    fn reset_persistent(&self) -> scode_proto::ScodeResult<()> {
        Ok(())
    }
    fn close(self) -> scode_proto::ScodeResult<()> {
        Ok(())
    }
}

#[test]
fn m6_partial_flag_surfaces_incomplete_index() {
    let dir = tempfile::tempdir().expect("tempdir");
    let p = write(dir.path(), "a.txt", "needle\n");
    let capped = FakeIndex {
        paths: vec![p.clone()],
        complete: true,
        capped: true,
        files: 1,
    };
    let mut sink = CollectSink::new();
    let report = search_text(
        Some(&capped),
        dir.path(),
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect("search");
    assert!(
        report.partial,
        "capped index enumeration must be flagged partial"
    );
    assert_eq!(report.matches, 1);
    let incomplete = FakeIndex {
        paths: vec![p.clone()],
        complete: false,
        capped: false,
        files: 1,
    };
    let mut sink = CollectSink::new();
    let report = search_text(
        Some(&incomplete),
        dir.path(),
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect("search");
    assert!(
        report.partial,
        "incomplete index scan must be flagged partial"
    );
    let complete = FakeIndex {
        paths: vec![p],
        complete: true,
        capped: false,
        files: 1,
    };
    let mut sink = CollectSink::new();
    let report = search_text(
        Some(&complete),
        dir.path(),
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect("search");
    assert!(
        !report.partial,
        "complete uncapped enumeration is not partial"
    );
}

#[test]
fn l8_binary_skipped_counter() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "ok.txt", "needle\n");
    let mut late = b"needle\n".to_vec();
    late.extend_from_slice(&vec![b'a'; 9000]);
    late.push(0);
    late.extend_from_slice(b"\nneedle\n");
    std::fs::write(dir.path().join("late.bin"), &late).expect("write");
    std::fs::write(dir.path().join("head.bin"), b"needle \x00 needle\n").expect("write");
    let (m, report) = run(dir.path(), &literal("needle"));
    assert_eq!(m.len(), 1, "only the clean file matches: {m:?}");
    assert_eq!(report.files, 3);
    assert_eq!(
        report.binary_skipped, 2,
        "head and late NUL files are both counted: {report:?}"
    );
}

#[cfg(unix)]
#[test]
fn m2_explicit_symlink_file_root_searched() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "real/file.txt", "needle\n");
    std::os::unix::fs::symlink(
        dir.path().join("real/file.txt"),
        dir.path().join("link.txt"),
    )
    .expect("symlink");
    let root = dir.path().join("link.txt");
    let (m, _) = run(&root, &literal("needle"));
    assert_eq!(
        m.len(),
        1,
        "explicit symlink file argument is searched like rg: {m:?}"
    );
}

#[test]
fn m5_prefilter_preserves_matches_large_index() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut expected = Vec::new();
    for f in 0..1100 {
        let content = if f == 0 || f == 555 || f == 1099 {
            expected.push(format!("f{f:04}.txt"));
            "x Needle y\n"
        } else if f == 7 {
            "x needle y\n"
        } else {
            "plain\n"
        };
        write(dir.path(), &format!("f{f:04}.txt"), content);
    }
    let index = IgnoreIndex::open(dir.path()).expect("open index");
    let _ = index.wait_ready(Duration::from_secs(10)).expect("ready");
    let mut sink = CollectSink::new();
    let report = search_text(
        Some(&index),
        dir.path(),
        &TextQuery {
            pattern: "Needle".to_string(),
            case: Case::Sensitive,
            ..TextQuery::default()
        },
        &mut sink,
        &CancelToken::new(),
        4,
    )
    .expect("search");
    assert_eq!(report.matches, 3, "prefilter must be a safe superset");
    let mut got: Vec<String> = sink
        .matches
        .iter()
        .map(|m| m.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    got.sort();
    assert_eq!(got, expected);
}

#[test]
fn h1_literal_metachars_are_fixed_strings() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(
        dir.path(),
        "a.txt",
        "fn helper(x) {}\nfn helperx\na+b\naaab\n",
    );
    let (m, _) = run(dir.path(), &literal("fn helper("));
    assert_eq!(m.len(), 1, "literal '(' must not be E_PARSE: {m:?}");
    assert_eq!((m[0].range.start, m[0].range.end), (0, 10));
    let (m, _) = run(dir.path(), &literal("a+b"));
    assert_eq!(m.len(), 1, "literal a+b matches only the a+b line: {m:?}");
    assert!(m[0].line_text.starts_with("a+b"));
}
/// W14 task 4: search_slice over in-memory bytes must produce
/// the same matches as search_text over the same bytes on disk.
#[test]
fn w14_search_slice_matches_on_disk_search() {
    let dir = tempfile::tempdir().expect("tempdir");
    let content = "fn main() {}\n\u{4e2d}\u{6587} needle here\nnothing needle\n";
    let path = write(dir.path(), "a.txt", content);
    let q = literal("needle");
    let (disk_matches, _) = run(dir.path(), &q);
    let mut sink = CollectSink::new();
    let report = search_slice(
        &path,
        content.as_bytes(),
        &q,
        &mut sink,
        &CancelToken::new(),
    )
    .expect("slice search");
    assert_eq!(report.matches, 2, "{report:?}");
    assert_eq!(
        sink.matches, disk_matches,
        "slice must equal on-disk search"
    );
    // Binary slice: counted, no matches, no panic.
    let mut bsink = CollectSink::new();
    let breport = search_slice(&path, b"a\0needle\n", &q, &mut bsink, &CancelToken::new())
        .expect("binary slice");
    assert_eq!(breport.matches, 0);
    assert_eq!(breport.binary_skipped, 1);
    assert!(bsink.matches.is_empty());
}
