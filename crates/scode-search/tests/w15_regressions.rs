//! W15 regression tests for the W15 review of scode-search
//! (research/notes/W15-review-search.md: M1, L1, L2, L3).
//!
//! M1: `search_slice` must mirror the disk `EmitState` cancel
//! semantics (per-match `is_current` check, count before
//! `on_match`, `acknowledge()` on cancel, no `on_file_done`
//! after cancel or a false return).
//! L1: `search_slice` must deliver at most `max_results` and
//! must not report truncation at exactly the cap.
//! L2: index filtering must apply hidden/dirlink policy under
//! any root/listing spelling (70 outside entries first, and
//! mixed-spelling entries).
//! L3: the canonical-root exception must not admit a same-name,
//! same-target symlink in another directory.
//!
//! Each positive test below fails on the pre-fix code (proven
//! by running this file before the fix; failing assertion texts
//! are recorded in research/notes/W15-fix-search.md).

use scode_search::{CancelToken, Case, FileMatch, MatchSink, TextQuery, search_slice, search_text};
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

fn literal(pattern: &str) -> TextQuery {
    TextQuery {
        pattern: pattern.to_string(),
        case: Case::Sensitive,
        ..TextQuery::default()
    }
}

/// Sink that optionally cancels the token and/or returns false
/// on a chosen 1-based delivery, recording every match and
/// every `on_file_done` prefix length.
struct ScriptSink {
    token: CancelToken,
    cancel_on: Option<usize>,
    false_on: Option<usize>,
    cancel_in_on_file: bool,
    delivered: Vec<FileMatch>,
    done_prefixes: Vec<usize>,
}

impl ScriptSink {
    fn new(token: CancelToken) -> Self {
        Self {
            token,
            cancel_on: None,
            false_on: None,
            cancel_in_on_file: false,
            delivered: Vec::new(),
            done_prefixes: Vec::new(),
        }
    }
}

impl MatchSink for ScriptSink {
    fn on_file(&mut self, _path: &Path) -> bool {
        if self.cancel_in_on_file {
            self.token.cancel();
        }
        true
    }
    fn on_match(&mut self, m: &FileMatch) -> bool {
        self.delivered.push(m.clone());
        let n = self.delivered.len();
        if self.cancel_on == Some(n) {
            self.token.cancel();
        }
        self.false_on != Some(n)
    }
    fn on_file_done(&mut self, _path: &Path, matches: &[FileMatch]) {
        self.done_prefixes.push(matches.len());
    }
}

struct FakeIndex {
    paths: Vec<PathBuf>,
}

impl scode_index::FileIndex for FakeIndex {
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
            files: self.paths.len(),
            dirs: 0,
            bytes: 0,
            complete: true,
            capped: false,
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

/// Tree shared by the L2 tests: walker (follow=false) finds
/// exactly `visible.txt` and `real/a.txt`.
#[cfg(unix)]
fn make_tree(dir: &Path) -> PathBuf {
    let tree = dir.join("tree");
    write(&tree, "visible.txt", "needle\n");
    write(&tree, "real/a.txt", "needle\n");
    write(&tree, ".hdir/d.txt", "needle\n");
    write(&tree, ".hidden.txt", "needle\n");
    std::fs::create_dir_all(dir.join("spacer")).expect("mkdir spacer");
    std::os::unix::fs::symlink(tree.join("real"), tree.join("dirlink")).expect("symlink dirlink");
    tree
}

// ----------------------------------------------------------------- M1

#[test]
fn m1_slice_cancel_on_first_match_returning_true_stops_delivery() {
    let dir = tempfile::tempdir().expect("tempdir");
    let content = "needle\n".repeat(30);
    let path = write(dir.path(), "a.txt", &content);
    let q = literal("needle");

    // Disk oracle (already correct pre-fix).
    let disk_token = CancelToken::new();
    let mut disk_sink = ScriptSink::new(disk_token.clone());
    disk_sink.cancel_on = Some(1);
    let disk_report =
        search_text(None, &path, &q, &mut disk_sink, &disk_token, 1).expect("disk search");
    assert_eq!(disk_sink.delivered.len(), 1, "disk oracle delivered");
    assert_eq!(disk_report.matches, 1, "disk oracle report matches");

    let token = CancelToken::new();
    let mut sink = ScriptSink::new(token.clone());
    sink.cancel_on = Some(1);
    let report =
        search_slice(&path, content.as_bytes(), &q, &mut sink, &token).expect("slice search");
    assert_eq!(
        sink.delivered.len(),
        1,
        "W15 M1: slice must stop delivering after cancel on 1st on_match (disk delivered=1): {:?}",
        sink.delivered.len()
    );
    assert_eq!(
        sink.done_prefixes,
        Vec::<usize>::new(),
        "W15 M1: slice must suppress on_file_done after cancel (disk done=0)"
    );
    assert_eq!(
        report.matches, 1,
        "W15 M1: slice report must count only the one delivered match"
    );
    assert!(report.cancelled, "W15 M1: slice report must be cancelled");
    assert!(
        token.is_acknowledged(),
        "W15 M1: slice must acknowledge() on the cancel path (disk ack=true)"
    );
}

#[test]
fn m1_slice_cancel_and_false_on_fifth_match_counts_that_match() {
    let dir = tempfile::tempdir().expect("tempdir");
    let content = "needle\n".repeat(30);
    let path = write(dir.path(), "a.txt", &content);
    let q = literal("needle");

    let disk_token = CancelToken::new();
    let mut disk_sink = ScriptSink::new(disk_token.clone());
    disk_sink.cancel_on = Some(5);
    disk_sink.false_on = Some(5);
    let disk_report =
        search_text(None, &path, &q, &mut disk_sink, &disk_token, 1).expect("disk search");
    assert_eq!(disk_sink.delivered.len(), 5, "disk oracle delivered");
    assert_eq!(
        disk_report.matches, 5,
        "disk oracle counts the false-returning match (count before on_match)"
    );
    assert!(
        disk_sink.done_prefixes.is_empty(),
        "disk oracle suppresses on_file_done on false"
    );

    let token = CancelToken::new();
    let mut sink = ScriptSink::new(token.clone());
    sink.cancel_on = Some(5);
    sink.false_on = Some(5);
    let report =
        search_slice(&path, content.as_bytes(), &q, &mut sink, &token).expect("slice search");
    assert_eq!(
        sink.delivered.len(),
        5,
        "W15 M1: slice and disk both deliver up to the false-returning match"
    );
    assert_eq!(
        report.matches, 5,
        "W15 M1: slice must count the match whose on_match returns false (disk rep=5, slice counted only true returns)"
    );
    assert!(
        sink.done_prefixes.is_empty(),
        "W15 M1: slice must suppress on_file_done after false"
    );
    assert!(report.cancelled, "W15 M1: slice report must be cancelled");
    assert!(
        token.is_acknowledged(),
        "W15 M1: slice must acknowledge() when cancelled (disk ack=true)"
    );
}

#[test]
fn m1_slice_false_without_cancel_counts_match_and_suppresses_done() {
    let content = "needle\n".repeat(10);
    let path = Path::new("a.txt");
    let q = literal("needle");
    let token = CancelToken::new();
    let mut sink = ScriptSink::new(token.clone());
    sink.false_on = Some(3);
    let report =
        search_slice(path, content.as_bytes(), &q, &mut sink, &token).expect("slice search");
    assert_eq!(sink.delivered.len(), 3);
    assert_eq!(
        report.matches, 3,
        "W15 M1: slice must count the false-returning match before on_match, as disk EmitState does"
    );
    assert!(
        sink.done_prefixes.is_empty(),
        "W15 M1: slice must suppress on_file_done after false"
    );
    assert!(!report.cancelled);
    assert!(!token.is_acknowledged());
}

#[test]
fn m1_slice_cancel_in_on_file_suppresses_done_and_acknowledges() {
    // k=0 of the reviewer's cancel category: the sink cancels
    // in on_file, before any match. Disk delivers nothing,
    // calls no on_file_done, and acknowledges.
    let dir = tempfile::tempdir().expect("tempdir");
    let content = "needle\n".repeat(30);
    let path = write(dir.path(), "a.txt", &content);
    let q = literal("needle");

    let disk_token = CancelToken::new();
    let mut disk_sink = ScriptSink::new(disk_token.clone());
    disk_sink.cancel_in_on_file = true;
    let disk_report =
        search_text(None, &path, &q, &mut disk_sink, &disk_token, 1).expect("disk search");
    assert_eq!(disk_sink.delivered.len(), 0, "disk oracle delivered");
    assert_eq!(disk_report.matches, 0, "disk oracle report matches");
    assert!(
        disk_sink.done_prefixes.is_empty(),
        "disk oracle suppresses on_file_done on cancel"
    );

    let token = CancelToken::new();
    let mut sink = ScriptSink::new(token.clone());
    sink.cancel_in_on_file = true;
    let report =
        search_slice(&path, content.as_bytes(), &q, &mut sink, &token).expect("slice search");
    assert_eq!(
        sink.delivered.len(),
        0,
        "W15 M1: slice must deliver nothing after cancel in on_file"
    );
    assert_eq!(
        sink.done_prefixes,
        Vec::<usize>::new(),
        "W15 M1: slice must suppress on_file_done after cancel in on_file (disk done=0)"
    );
    assert_eq!(report.matches, 0);
    assert!(report.cancelled, "W15 M1: slice report must be cancelled");
    assert!(
        token.is_acknowledged(),
        "W15 M1: slice must acknowledge() after cancel in on_file"
    );
}

// ----------------------------------------------------------------- L1

#[test]
fn l1_slice_cap_one_delivers_one_match_and_truncates() {
    let content = "needle\n".repeat(30);
    let q = TextQuery {
        max_results: 1,
        ..literal("needle")
    };
    let token = CancelToken::new();
    let mut sink = ScriptSink::new(token.clone());
    let report = search_slice(
        Path::new("a.txt"),
        content.as_bytes(),
        &q,
        &mut sink,
        &token,
    )
    .expect("slice search");
    assert_eq!(
        sink.delivered.len(),
        1,
        "W15 L1: slice must deliver at most max_results=1 (disk delivers 1, pre-fix slice delivered cap+1=2)"
    );
    assert_eq!(report.matches, 1);
    assert!(report.truncated, "W15 L1: cap=1 of 30 must truncate");
    assert_eq!(
        sink.done_prefixes,
        vec![1],
        "W15 L1: on_file_done must carry exactly the emitted prefix at the cap"
    );
}

#[test]
fn l1_slice_cap_100_delivers_100_matches_and_truncates() {
    let content = "needle\n".repeat(150);
    let q = TextQuery {
        max_results: 100,
        ..literal("needle")
    };
    let token = CancelToken::new();
    let mut sink = ScriptSink::new(token.clone());
    let report = search_slice(
        Path::new("a.txt"),
        content.as_bytes(),
        &q,
        &mut sink,
        &token,
    )
    .expect("slice search");
    assert_eq!(
        sink.delivered.len(),
        100,
        "W15 L1: slice must deliver at most max_results=100 (pre-fix delivered 101)"
    );
    assert_eq!(report.matches, 100);
    assert!(report.truncated, "W15 L1: cap=100 of 150 must truncate");
    assert_eq!(sink.done_prefixes, vec![100]);
}

#[test]
fn l1_slice_exactly_at_cap_is_not_truncated() {
    let content = "needle\n".repeat(8000);
    let q = TextQuery {
        max_results: 8000,
        ..literal("needle")
    };
    let token = CancelToken::new();
    let mut sink = ScriptSink::new(token.clone());
    let report = search_slice(
        Path::new("a.txt"),
        content.as_bytes(),
        &q,
        &mut sink,
        &token,
    )
    .expect("slice search");
    assert_eq!(sink.delivered.len(), 8000);
    assert_eq!(report.matches, 8000);
    assert!(
        !report.truncated,
        "W15 L1: exactly-at-cap (8000 of 8000) must not be truncated (disk truncated=false)"
    );
    assert_eq!(sink.done_prefixes, vec![8000]);
}

// ----------------------------------------------------------------- L2

#[cfg(unix)]
#[test]
fn l2_index_spelling_finds_root_after_70_outside_entries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tree = make_tree(dir.path());
    let root = dir.path().join("spacer/../tree");
    assert_ne!(root, tree, "fixture spellings must differ textually");

    let mut walker_sink = ScriptSink::new(CancelToken::new());
    let walker = search_text(
        None,
        &root,
        &literal("needle"),
        &mut walker_sink,
        &CancelToken::new(),
        1,
    )
    .expect("walker search");
    assert_eq!(
        walker.matches,
        2,
        "walker oracle (visible + real/a): {}",
        walker_sink.delivered.len()
    );

    // 70 outside entries first push every tree entry past any
    // bounded (take(64)) scan for the listing root spelling.
    let mut listing: Vec<PathBuf> = (0..70)
        .map(|i| write(dir.path(), &format!("outside{i:02}.txt"), "other\n"))
        .collect();
    listing.extend(
        [
            "visible.txt",
            "real/a.txt",
            ".hdir/d.txt",
            ".hidden.txt",
            "dirlink/a.txt",
        ]
        .iter()
        .map(|rel| tree.join(rel)),
    );
    let index = FakeIndex { paths: listing };
    let mut sink = ScriptSink::new(CancelToken::new());
    let report = search_text(
        Some(&index),
        &root,
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect("index search");
    assert_eq!(
        report.matches,
        2,
        "W15 L2(a): index must apply hidden/dirlink policy under spacer/../tree root despite 70 outside entries first (walker=2): {:?}",
        sink.delivered.iter().map(|m| &m.path).collect::<Vec<_>>()
    );
    assert_eq!(sink.delivered.len(), 2);
}

#[cfg(unix)]
#[test]
fn l2_index_mixed_spelling_entries_apply_hidden_and_dirlink_policy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tree = make_tree(dir.path());
    let root = tree.clone();

    let mut walker_sink = ScriptSink::new(CancelToken::new());
    let walker = search_text(
        None,
        &root,
        &literal("needle"),
        &mut walker_sink,
        &CancelToken::new(),
        1,
    )
    .expect("walker search");
    assert_eq!(walker.matches, 2, "walker oracle (visible + real/a)");

    // Normalized entries make any textual strip succeed, but
    // the dirlink and hidden entries use the spacer/../tree
    // spelling and must still be policy-checked per-path.
    let listing = vec![
        tree.join("visible.txt"),
        tree.join("real/a.txt"),
        dir.path().join("spacer/../tree/dirlink/a.txt"),
        dir.path().join("spacer/../tree/.hdir/d.txt"),
    ];
    let index = FakeIndex { paths: listing };
    let mut sink = ScriptSink::new(CancelToken::new());
    let report = search_text(
        Some(&index),
        &root,
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect("index search");
    assert_eq!(
        report.matches,
        2,
        "W15 L2(b): mixed-spelling dirlink/.hdir entries must not bypass policy (walker=2): {:?}",
        sink.delivered.iter().map(|m| &m.path).collect::<Vec<_>>()
    );
    assert_eq!(sink.delivered.len(), 2);
}

// ----------------------------------------------------------------- L3

#[cfg(unix)]
#[test]
fn l3_index_same_name_same_target_symlink_in_other_dir_is_not_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let target = write(dir.path(), "real/file.txt", "needle\n");
    let root = dir.path().join("t1/link.txt");
    std::fs::create_dir_all(dir.path().join("t1")).expect("mkdir t1");
    std::fs::create_dir_all(dir.path().join("t2")).expect("mkdir t2");
    std::os::unix::fs::symlink(&target, &root).expect("symlink root");
    let impostor = dir.path().join("t2/link.txt");
    std::os::unix::fs::symlink(&target, &impostor).expect("symlink impostor");

    let mut walker_sink = ScriptSink::new(CancelToken::new());
    let walker = search_text(
        None,
        &root,
        &literal("needle"),
        &mut walker_sink,
        &CancelToken::new(),
        1,
    )
    .expect("walker search");
    assert_eq!(walker.matches, 1, "walker oracle: explicit symlink root");

    let index = FakeIndex {
        paths: vec![root.clone(), impostor],
    };
    let mut sink = ScriptSink::new(CancelToken::new());
    let report = search_text(
        Some(&index),
        &root,
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect("index search");
    assert_eq!(
        report.matches,
        1,
        "W15 L3: same-name same-target symlink in another directory must not get the explicit-root exception (walker=1): {:?}",
        sink.delivered.iter().map(|m| &m.path).collect::<Vec<_>>()
    );
    assert_eq!(sink.delivered.len(), 1);
    assert_eq!(sink.delivered[0].path, root);
}
