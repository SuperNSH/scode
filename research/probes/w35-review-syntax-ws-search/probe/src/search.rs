use scode_index::{
    EngineId, FileIndex, IndexStats, MatchSource, PathMatch, WatchHandle,
};
use scode_proto::ScodeResult;
use scode_search::{
    CancelToken, Case, CollectSink, FileMatch, MatchSink, TextQuery, search_slice,
    search_slice_compiled, search_text,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Cases {
    failures: usize,
}

impl Cases {
    fn check(&mut self, name: &str, ok: bool, detail: String) {
        if ok {
            println!("PASS {name} {detail}");
        } else {
            self.failures += 1;
            println!("FAIL {name} {detail}");
        }
    }
    fn observe(&mut self, name: &str, detail: String) {
        println!("OBSERVE {name} {detail}");
    }
}

fn segment16(m: &FileMatch) -> String {
    let units: Vec<u16> = m
        .line_text
        .encode_utf16()
        .skip(m.column_utf16 as usize)
        .take((m.range.end - m.range.start) as usize)
        .collect();
    String::from_utf16(&units).unwrap_or_default()
}

fn utf16_count(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

fn expected_matches(source: &str, needle: &str) -> Vec<(u32, u32, u32, String)> {
    let mut out = Vec::new();
    let segments: Vec<&str> = source.split('\n').collect();
    let ends_with_nl = source.ends_with('\n');
    let mut line_start_byte = 0usize;
    for (idx, seg) in segments.iter().enumerate() {
        if ends_with_nl && idx == segments.len() - 1 && seg.is_empty() {
            break;
        }
        if let Some(pos) = seg.find(needle) {
            let abs = line_start_byte + pos;
            let start16 = utf16_count(&source[..abs]);
            let line_text = seg.strip_suffix('\r').unwrap_or(seg).to_string();
            out.push((
                idx as u32,
                start16,
                start16 + utf16_count(needle),
                line_text,
            ));
        }
        line_start_byte += seg.len() + 1;
    }
    out
}

fn got_matches(matches: &[FileMatch]) -> Vec<(u32, u32, u32, String)> {
    matches
        .iter()
        .map(|m| (m.line, m.range.start, m.range.end, m.line_text.to_string()))
        .collect()
}

fn literal(needle: &str) -> TextQuery {
    TextQuery {
        pattern: needle.to_string(),
        case: Case::Sensitive,
        ..TextQuery::default()
    }
}

fn slice(content: &[u8], q: &TextQuery) -> (Vec<FileMatch>, scode_search::SearchReport) {
    let mut sink = CollectSink::new();
    let report = search_slice(Path::new("probe.txt"), content, q, &mut sink, &CancelToken::new())
        .expect("search_slice");
    (sink.matches, report)
}

pub fn edges() -> i32 {
    let mut cases = Cases { failures: 0 };
    let needle = "needle";
    let texts: Vec<(&str, Vec<u8>)> = vec![
        ("unicode", "ab\u{1f980}cd needle\nsecond needle here\n".as_bytes().to_vec()),
        ("crlf", b"one needle\r\ntwo needle\r\n".to_vec()),
        ("cr-only", b"a needle\rb needle remainder\n".to_vec()),
        ("eof-no-newline", "first\nlast \u{1f980} needle".as_bytes().to_vec()),
        ("empty-lines", b"\n\nneedle\n\n\nx needle\n".to_vec()),
        ("crlf-eof-cr", b"x needle\r".to_vec()),
        ("needle-at-boundaries", "\u{1f980}needle\u{1f980}\n\u{6f22}\u{5b57}needle\u{6f22}\n".as_bytes().to_vec()),
        ("invalid-mixed", vec![b'o', b'k', b' ', b'n', b'e', b'e', b'd', b'l', b'e', b' ', 0xFF, 0xFE, b' ', b'b', b'a', b'd', b'\n', b'n', b'e', b'x', b't', b' ', 0xC3, b'(', b' ', b'n', b'e', b'e', b'd', b'l', b'e', b' ', 0xE6, 0xBC, b'\n', b'l', b'a', b's', b't', b' ', b'n', b'e', b'e', b'd', b'l', b'e', b' ', 0xF0, 0x9F, 0xA6]),
        ("invalid-adjacent", vec![0xC3, b'n', b'e', b'e', b'd', b'l', b'e', 0x80, b'\n', 0x80, 0x80, b'n', b'e', b'e', b'd', b'l', b'e']),
        ("absent", b"nothing here\nat all\n".to_vec()),
        ("empty", Vec::new()),
        ("only-newlines", b"\n\n\n".to_vec()),
    ];
    for (name, content) in &texts {
        let (matches, report) = slice(content, &literal(needle));
        let lossy = String::from_utf8_lossy(content).into_owned();
        let expected = expected_matches(&lossy, needle);
        cases.check(
            name,
            got_matches(&matches) == expected,
            format!("got={} expected={} report={:?}", matches.len(), expected.len(), report),
        );
        if got_matches(&matches) != expected {
            cases.observe(name, format!("got={:?} expected={expected:?} lossy={lossy:?}", got_matches(&matches)));
        }
        for m in &matches {
            let seg = segment16(m);
            if seg != needle {
                cases.check(&format!("{name}-segment"), false, format!("segment={seg:?} match={m:?}"));
            }
        }
    }
    let (matches, report) = slice(b"has\x00needle\nneedle\n", &literal(needle));
    cases.check(
        "binary-nul",
        matches.is_empty() && report.binary_skipped == 1,
        format!("matches={} binary_skipped={}", matches.len(), report.binary_skipped),
    );
    let mut ww = literal(needle);
    ww.whole_word = true;
    let (matches, _report) = slice("\u{1f980}needle\u{1f980}\nxneedle\nneedle.\n needle \n\u{6f22}needle\u{6f22}\n".as_bytes(), &ww);
    cases.observe(
        "whole-word-unicode",
        format!("count={} lines={:?}", matches.len(), matches.iter().map(|m| m.line).collect::<Vec<_>>()),
    );
    for m in &matches {
        let seg = segment16(m);
        cases.check("whole-word-segment", seg == needle, format!("line={} seg={seg:?}", m.line));
    }
    let mut capped = literal(needle);
    capped.max_results = 2;
    let (matches, report) = slice(b"needle\nneedle\nneedle\nneedle\nneedle\n", &capped);
    cases.check(
        "cap-two",
        matches.len() == 2 && report.truncated,
        format!("matches={} truncated={}", matches.len(), report.truncated),
    );
    let long_line = format!("{}needle\u{1f980}\nshort needle\n", "a".repeat(100_000));
    let (matches, _report) = slice(long_line.as_bytes(), &literal(needle));
    let expected = expected_matches(&long_line, needle);
    cases.check(
        "long-line",
        got_matches(&matches) == expected,
        format!("got={} expected={}", matches.len(), expected.len()),
    );
    let rep_source = "ab\u{1f980}cd needle\nsecond needle\n";
    let (first, _r1) = slice(rep_source.as_bytes(), &literal(needle));
    let (second, _r2) = slice(b"zzz needle only\n", &literal(needle));
    let (third, _r3) = slice(rep_source.as_bytes(), &literal(needle));
    cases.check(
        "searcher-reuse-same-thread",
        first == third && second.len() == 1,
        format!("first={} second={} third={}", first.len(), second.len(), third.len()),
    );
    println!("search-edges failures={}", cases.failures);
    if cases.failures == 0 { 0 } else { 1 }
}

fn q(pattern: &str, case: Case, is_regex: bool, whole_word: bool) -> TextQuery {
    TextQuery {
        pattern: pattern.to_string(),
        case,
        is_regex,
        whole_word,
        ..TextQuery::default()
    }
}

pub fn bundle() -> i32 {
    let mut cases = Cases { failures: 0 };
    let variants = "needle\nNeedle\nNEEDLE\nnEeDlE\n";
    let table: Vec<(&str, TextQuery, bool, Option<usize>)> = vec![
        ("smart-literal-lower", q("needle", Case::Smart, false, false), true, Some(4)),
        ("smart-literal-upper", q("Needle", Case::Smart, false, false), false, Some(1)),
        ("sensitive-literal", q("needle", Case::Sensitive, false, false), false, Some(1)),
        ("insensitive-literal", q("needle", Case::Insensitive, false, false), true, Some(4)),
        ("smart-regex-lower", q("needle", Case::Smart, true, false), true, Some(4)),
        ("smart-regex-upper", q("Needle", Case::Smart, true, false), false, Some(1)),
        ("smart-regex-class", q("[nN]eedle", Case::Smart, true, false), false, Some(2)),
        ("smart-regex-hex", q("\\x6e\\x65\\x65dle", Case::Smart, true, false), true, Some(4)),
        ("smart-literal-needle-upper", q("NEEDLE", Case::Smart, false, false), false, Some(1)),
    ];
    for (name, query, want_insensitive, want_count) in &table {
        let compiled = match query.validate() {
            Ok(c) => c,
            Err(e) => {
                cases.check(name, false, format!("validate err {e:?}"));
                continue;
            }
        };
        let mut sink = CollectSink::new();
        search_slice_compiled(Path::new("p.txt"), variants.as_bytes(), &compiled, 10_000, &mut sink, &CancelToken::new()).expect("slice");
        let insensitive_ok = compiled.case_insensitive() == *want_insensitive;
        let count_ok = want_count.map(|w| sink.matches.len() == w).unwrap_or(true);
        cases.check(
            name,
            insensitive_ok && count_ok,
            format!("insensitive={} want={want_insensitive} matches={} want_count={want_count:?} range_regex={}", compiled.case_insensitive(), sink.matches.len(), compiled.range_regex().as_str()),
        );
    }
    let ww_text = "needle\nxneedle\nneedle.\n needle \n";
    for (name, query) in [
        ("ww-smart-lower", q("needle", Case::Smart, false, true)),
        ("ww-sensitive", q("needle", Case::Sensitive, false, true)),
        ("ww-insensitive-regex", q("NEEDLE", Case::Insensitive, true, true)),
        ("ww-regex-anchors", q("^needle$", Case::Smart, true, true)),
        ("ww-regex-inline-i", q("(?i)needle", Case::Smart, true, true)),
    ] {
        match query.validate() {
            Ok(compiled) => {
                let mut sink = CollectSink::new();
                let r = search_slice_compiled(Path::new("p.txt"), ww_text.as_bytes(), &compiled, 10_000, &mut sink, &CancelToken::new());
                cases.observe(name, format!("validate ok insensitive={} matches={:?} range_regex={}", compiled.case_insensitive(), r.map(|rep| rep.matches), compiled.range_regex().as_str()));
            }
            Err(e) => cases.observe(name, format!("validate err {e:?} build_matcher_ok={}", query.build_matcher().is_ok())),
        }
    }
    let compiled = q("needle", Case::Smart, false, false).validate().expect("compiled");
    let three = "needle\nneedle\nneedle\n";
    let mut sink1 = CollectSink::new();
    let r1 = search_slice_compiled(Path::new("p.txt"), three.as_bytes(), &compiled, 1, &mut sink1, &CancelToken::new()).expect("r1");
    let mut sink2 = CollectSink::new();
    let _r2 = search_slice_compiled(Path::new("p.txt"), three.as_bytes(), &compiled, 10, &mut sink2, &CancelToken::new()).expect("r2");
    cases.check(
        "bundle-reuse-max-results-per-call",
        sink1.matches.len() == 1 && r1.truncated && sink2.matches.len() == 3,
        format!("one={} truncated={} all={}", sink1.matches.len(), r1.truncated, sink2.matches.len()),
    );
    let candidates: Vec<(&str, TextQuery)> = vec![
        ("huge-literal-ww", TextQuery { pattern: "a".repeat(2_000_000), case: Case::Sensitive, whole_word: true, ..TextQuery::default() }),
        ("repeat-1m-regex", q("a{1000000}", Case::Sensitive, true, false)),
        ("nested-repeat-regex", q("(?:a{1000}){1000}", Case::Sensitive, true, false)),
        ("ww-backslash-b", q("\\bneedle", Case::Smart, true, true)),
        ("glob-vs-regex-err", TextQuery { pattern: "(".to_string(), is_regex: true, include: vec!["[invalid".to_string()], ..TextQuery::default() }),
        ("literal-ww-specials", q("a+b?c(d)", Case::Sensitive, false, true)),
    ];
    for (name, query) in &candidates {
        let build = query.build_matcher();
        let validated = query.validate();
        cases.observe(
            name,
            format!(
                "build_matcher_ok={} validate_ok={} build_err={:?} validate_err={:?}",
                build.is_ok(),
                validated.is_ok(),
                build.err().map(|e| e.message),
                validated.err().map(|e| e.message)
            ),
        );
    }
    println!("search-bundle failures={}", cases.failures);
    if cases.failures == 0 { 0 } else { 1 }
}

struct FakeIndex {
    paths: Vec<PathBuf>,
}

impl FakeIndex {
    fn stats(&self) -> IndexStats {
        IndexStats {
            files: self.paths.len(),
            dirs: 1,
            bytes: 0,
            complete: true,
            capped: false,
            engine: EngineId::Ignore,
            rss_bytes: None,
        }
    }
}

impl FileIndex for FakeIndex {
    fn wait_ready(&self, _timeout: Duration) -> ScodeResult<IndexStats> {
        Ok(self.stats())
    }
    fn search_paths(&self, _query: &str, limit: usize) -> ScodeResult<Vec<PathMatch>> {
        Ok(self
            .paths
            .iter()
            .take(limit)
            .map(|p| PathMatch {
                path: p.clone(),
                score: 1.0,
                frecency: 0,
                source: MatchSource::Ignore,
            })
            .collect())
    }
    fn watch(&self) -> ScodeResult<WatchHandle> {
        Err(scode_proto::ScodeError::cancelled().with_message("fake index watch"))
    }
    fn record_open(&self, _path: &Path) {}
    fn stats(&self) -> IndexStats {
        self.stats()
    }
    fn reset_persistent(&self) -> ScodeResult<()> {
        Ok(())
    }
    fn close(self) -> ScodeResult<()> {
        Ok(())
    }
}

struct RecordingSink {
    token: Option<CancelToken>,
    cancel_after: Option<usize>,
    stop_after: Option<usize>,
    count: usize,
    files: Vec<PathBuf>,
    done_calls: usize,
    first_file_at: Option<Duration>,
    started: Instant,
    calls_after_stop: usize,
    stopped: bool,
}

impl RecordingSink {
    fn new() -> Self {
        Self {
            token: None,
            cancel_after: None,
            stop_after: None,
            count: 0,
            files: Vec::new(),
            done_calls: 0,
            first_file_at: None,
            started: Instant::now(),
            calls_after_stop: 0,
            stopped: false,
        }
    }
}

impl MatchSink for RecordingSink {
    fn on_file(&mut self, path: &Path) -> bool {
        if self.stopped {
            self.calls_after_stop += 1;
        }
        if self.first_file_at.is_none() {
            self.first_file_at = Some(self.started.elapsed());
        }
        self.files.push(path.to_path_buf());
        true
    }
    fn on_match(&mut self, _m: &FileMatch) -> bool {
        if self.stopped {
            self.calls_after_stop += 1;
        }
        self.count += 1;
        if self.cancel_after == Some(self.count) {
            if let Some(t) = &self.token {
                t.cancel();
            }
        }
        if self.stop_after == Some(self.count) {
            self.stopped = true;
            return false;
        }
        true
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[FileMatch]) {
        if self.stopped {
            self.calls_after_stop += 1;
        }
        self.done_calls += 1;
    }
}

fn probe_dir(tag: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
            home.join("cache/tmp")
        });
    base.join(format!("w33-probe-{tag}-{}", std::process::id()))
}

pub fn order() -> i32 {
    let mut cases = Cases { failures: 0 };
    let root = probe_dir("order");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("root");
    let mut paths: Vec<PathBuf> = Vec::new();
    for i in 0..1500 {
        let p = root.join(format!("f{i:04}.txt"));
        let content = if i == 1499 {
            "needle only in the last file\n".to_string()
        } else {
            format!("needle in file {i}\n")
        };
        std::fs::write(&p, content).expect("write");
        paths.push(p);
    }
    let mut reversed = paths.clone();
    reversed.reverse();
    let index = FakeIndex { paths: reversed };
    let mut query = literal("needle");
    query.max_results = 10_000;
    let mut sink = RecordingSink::new();
    sink.started = Instant::now();
    let report = search_text(Some(&index), &root, &query, &mut sink, &CancelToken::new(), 1).expect("search order");
    let mut sorted = paths.clone();
    sorted.sort();
    cases.check(
        "prefilter-order-workers1-all-match-minus-last-pattern",
        sink.files == sorted[..sink.files.len()],
        format!("files_seen={} first={:?} last_file_at_ms={:?} report={:?}", sink.files.len(), sink.first_file_at, sink.first_file_at.map(|d| d.as_millis()), report),
    );
    cases.check(
        "prefilter-all-found",
        sink.count == 1500 && report.matches == 1500,
        format!("count={} report_matches={}", sink.count, report.matches),
    );
    let mut sink2 = RecordingSink::new();
    sink2.files = Vec::new();
    let token = CancelToken::new();
    sink2.token = Some(token.clone());
    sink2.cancel_after = Some(5);
    let report2 = search_text(Some(&index), &root, &query, &mut sink2, &token, 1).expect("search cancel");
    cases.check(
        "cancel-mid-order",
        sink2.count == 5 && sink2.files.len() == 5 && report2.cancelled,
        format!("count={} done={} files={} report_cancelled={} elapsed_ms={}", sink2.count, sink2.done_calls, sink2.files.len(), report2.cancelled, report2.elapsed.as_millis()),
    );
    cases.observe(
        "cancel-on-final-match-of-file",
        format!("disk-path done_calls={} after cancel inside 5th single-match file on_match", sink2.done_calls),
    );
    let mut sink3 = RecordingSink::new();
    sink3.stop_after = Some(3);
    let report3 = search_text(Some(&index), &root, &query, &mut sink3, &CancelToken::new(), 1).expect("search stop");
    cases.check(
        "stop-false-mid-order",
        sink3.count == 3 && sink3.calls_after_stop == 0 && sink3.done_calls == 2,
        format!("count={} after_stop={} done={} report_files={} report_matches={}", sink3.count, sink3.calls_after_stop, sink3.done_calls, report3.files, report3.matches),
    );
    let slice_token = CancelToken::new();
    let mut slice_sink = RecordingSink::new();
    slice_sink.token = Some(slice_token.clone());
    slice_sink.cancel_after = Some(2);
    let slice_report = search_slice(Path::new("probe.txt"), b"needle\nneedle\nneedle\nneedle\nneedle\n", &query, &mut slice_sink, &slice_token).expect("slice cancel");
    cases.check(
        "slice-cancel-mid-file",
        slice_sink.count == 2 && slice_sink.done_calls == 0 && slice_report.cancelled && slice_report.matches == 2,
        format!("count={} done={} files={} report={slice_report:?}", slice_sink.count, slice_sink.done_calls, slice_sink.files.len()),
    );
    let token4 = CancelToken::new();
    token4.cancel();
    let mut sink4 = RecordingSink::new();
    let report4 = search_text(Some(&index), &root, &query, &mut sink4, &token4, 1).expect("search precancelled");
    cases.check(
        "cancel-before-start",
        report4.cancelled && sink4.count == 0 && sink4.files.is_empty(),
        format!("report={report4:?} count={}", sink4.count),
    );
    let _ = std::fs::remove_dir_all(&root);
    println!("search-order failures={}", cases.failures);
    if cases.failures == 0 { 0 } else { 1 }
}