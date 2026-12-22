//! W14 regression tests for the W13 review of scode-search
//! (research/notes/W13-review-search.md finding L1).
//!
//! L1: an explicitly-passed symlink file as the search root was
//! searched by the walker but not on the index path when
//! follow_symlinks was false. Each l1_* test names the finding
//! it closes; the positive tests fail on the pre-fix code
//! (proven by running this file before the fix, assertion texts
//! recorded in research/notes/W14-fix-search.md).

use scode_search::{
    CancelToken, Case, CollectSink, StructuralMatch, StructuralQuery, StructuralSink, TextQuery,
    search_structural, search_text,
};
use scode_syntax::{LanguageId, Registry};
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

#[derive(Default)]
struct Collect {
    matches: Vec<StructuralMatch>,
}

impl StructuralSink for Collect {
    fn on_file(&mut self, _path: &Path) -> bool {
        true
    }
    fn on_match(&mut self, m: &StructuralMatch) -> bool {
        self.matches.push(m.clone());
        true
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[StructuralMatch]) {}
}

fn registry() -> (Registry, LanguageId) {
    let mut reg = Registry::new();
    for spec in scode_languages::builtin_packs().expect("builtin packs") {
        let (pack, _warnings) = scode_syntax::Pack::compile(spec).expect("compile pack");
        reg.register(pack).expect("register pack");
    }
    let rust = reg.by_name("rust").expect("rust pack");
    (reg, rust)
}

// ---------------------------------------------------------------- L1

#[cfg(unix)]
#[test]
fn l1_index_explicit_symlink_file_root_searched_text() {
    // W13 L1 reproducer: root is a symlink file, follow_symlinks
    // is false, and an index that lists the root. The walker
    // searches an explicit symlink root (like rg) even with
    // follow_symlinks=false; the index path must agree.
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "real/file.txt", "needle\n");
    let root = dir.path().join("link.txt");
    std::os::unix::fs::symlink(dir.path().join("real/file.txt"), &root).expect("symlink");

    // Walker oracle (already correct pre-fix).
    let mut walker_sink = CollectSink::new();
    let walker_report = search_text(
        None,
        &root,
        &literal("needle"),
        &mut walker_sink,
        &CancelToken::new(),
        1,
    )
    .expect("walker search");
    assert_eq!(
        walker_report.matches, 1,
        "walker must search an explicit symlink-file root: {:?}",
        walker_sink.matches
    );

    let index = FakeIndex {
        paths: vec![root.clone()],
    };
    let mut sink = CollectSink::new();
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
        report.matches, 1,
        "W13 L1: index path must search an explicit symlink-file root even with follow_symlinks=false: {:?}",
        sink.matches
    );
    assert_eq!(sink.matches.len(), 1);
    assert_eq!(sink.matches[0].path, root);
}

#[cfg(unix)]
#[test]
fn l1_index_explicit_symlink_root_canonical_spelling_searched_text() {
    // W13 L1 canonicalize fallback: the root is spelled with a
    // sub/../ component while the index lists the normalized
    // path, so a textual path == root check alone misses it.
    // The root exception must still apply (canonical equality).
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "real/file.txt", "needle\n");
    std::fs::create_dir_all(dir.path().join("sub")).expect("mkdir sub");
    let link = dir.path().join("link.txt");
    std::os::unix::fs::symlink(dir.path().join("real/file.txt"), &link).expect("symlink");
    let root = dir.path().join("sub/../link.txt");
    assert_ne!(root, link, "fixture spellings must differ textually");

    let index = FakeIndex {
        paths: vec![link.clone()],
    };
    let mut sink = CollectSink::new();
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
        report.matches, 1,
        "W13 L1: canonical root spelling must still get the explicit-root exception: {:?}",
        sink.matches
    );
    assert_eq!(sink.matches.len(), 1);
    assert_eq!(sink.matches[0].path, link);
}

#[cfg(unix)]
#[test]
fn l1_index_explicit_symlink_file_root_searched_structural() {
    // W13 L1 on the structural path, which shares index_paths:
    // same explicit symlink-file root, follow_symlinks=false.
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "real/code.rs", "fn f() { let x = 1; }\n");
    let root = dir.path().join("link.rs");
    std::os::unix::fs::symlink(dir.path().join("real/code.rs"), &root).expect("symlink");
    let (reg, rust) = registry();
    let q = StructuralQuery::new(rust, "let $X = 1;");
    assert!(!q.follow_symlinks);

    // Walker oracle (already correct pre-fix).
    let mut walker_sink = Collect::default();
    let walker_report = search_structural(
        None,
        &root,
        &reg,
        &q,
        &mut walker_sink,
        &CancelToken::new(),
        1,
    )
    .expect("walker structural search");
    assert_eq!(
        walker_report.matches, 1,
        "walker must search an explicit symlink-file root: {:?}",
        walker_sink.matches
    );

    let index = FakeIndex {
        paths: vec![root.clone()],
    };
    let mut sink = Collect::default();
    let report = search_structural(
        Some(&index),
        &root,
        &reg,
        &q,
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect("index structural search");
    assert_eq!(
        report.matches, 1,
        "W13 L1: structural index path must search an explicit symlink-file root even with follow_symlinks=false: {:?}",
        sink.matches
    );
    assert_eq!(sink.matches.len(), 1);
    assert_eq!(sink.matches[0].path, root);
}

#[cfg(unix)]
#[test]
fn l1_index_non_root_symlink_file_still_skipped_when_follow_false() {
    // Negative control: the root exception must not become a
    // blanket allow. A symlink listed below a directory root is
    // still skipped with follow_symlinks=false and searched
    // with follow_symlinks=true.
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "real/file.txt", "needle\n");
    let link = dir.path().join("link.txt");
    std::os::unix::fs::symlink(dir.path().join("real/file.txt"), &link).expect("symlink");
    let index = FakeIndex { paths: vec![link] };

    let mut sink = CollectSink::new();
    let report = search_text(
        Some(&index),
        dir.path(),
        &literal("needle"),
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect("index search");
    assert_eq!(
        report.matches, 0,
        "non-root symlink must stay skipped when follow_symlinks=false: {:?}",
        sink.matches
    );

    let q = TextQuery {
        follow_symlinks: true,
        ..literal("needle")
    };
    let mut sink = CollectSink::new();
    let report = search_text(
        Some(&index),
        dir.path(),
        &q,
        &mut sink,
        &CancelToken::new(),
        1,
    )
    .expect("index search");
    assert_eq!(
        report.matches, 1,
        "non-root symlink must be searched when follow_symlinks=true: {:?}",
        sink.matches
    );
}

#[cfg(unix)]
#[test]
fn l1_index_explicit_hidden_symlink_root_canonical_spelling_searched_text() {
    // Same canonical-spelling fallback for a hidden explicit
    // symlink root: the index lists the normalized hidden path,
    // the root is spelled sub/../.link.txt, and the walker
    // oracle searches an explicit hidden root.
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "real/file.txt", "needle\n");
    std::fs::create_dir_all(dir.path().join("sub")).expect("mkdir sub");
    let link = dir.path().join(".link.txt");
    std::os::unix::fs::symlink(dir.path().join("real/file.txt"), &link).expect("symlink");
    let root = dir.path().join("sub/../.link.txt");
    assert_ne!(root, link, "fixture spellings must differ textually");

    let mut walker_sink = CollectSink::new();
    let walker_report = search_text(
        None,
        &root,
        &literal("needle"),
        &mut walker_sink,
        &CancelToken::new(),
        1,
    )
    .expect("walker search");
    assert_eq!(
        walker_report.matches, 1,
        "walker must search an explicit hidden symlink-file root: {:?}",
        walker_sink.matches
    );

    let index = FakeIndex {
        paths: vec![link.clone()],
    };
    let mut sink = CollectSink::new();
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
        report.matches, 1,
        "W13 L1: hidden canonical root spelling must still get the explicit-root exception: {:?}",
        sink.matches
    );
    assert_eq!(sink.matches.len(), 1);
    assert_eq!(sink.matches[0].path, link);
}
#[cfg(unix)]
#[test]
fn l1_index_dir_root_canonical_spelling_applies_hidden_and_symlink_policy() {
    // Canonical-spelling generalization found by the W14 re-fuzz:
    // a directory root spelled spacer/../tree against a listing
    // using the normalized tree spelling must still apply the
    // hidden-file and directory-symlink policies (prefix checks
    // must not fall back to permitting every listed path).
    let dir = tempfile::tempdir().expect("tempdir");
    let tree = dir.path().join("tree");
    write(&tree, "visible.txt", "needle\n");
    write(&tree, "real/a.txt", "needle\n");
    write(&tree, "real/b.txt", "needle\n");
    write(&tree, "real/sub/c.txt", "needle\n");
    write(&tree, ".hidden.txt", "needle\n");
    write(&tree, ".hdir/d.txt", "needle\n");
    std::fs::create_dir_all(dir.path().join("spacer")).expect("mkdir spacer");
    std::os::unix::fs::symlink(tree.join("real/a.txt"), tree.join("filelink.txt"))
        .expect("symlink");
    std::os::unix::fs::symlink(tree.join("real"), tree.join("dirlink")).expect("symlink");
    let root = dir.path().join("spacer/../tree");
    assert_ne!(root, tree, "fixture spellings must differ textually");
    let listing: Vec<PathBuf> = [
        "visible.txt",
        "real/a.txt",
        "real/b.txt",
        "real/sub/c.txt",
        ".hidden.txt",
        ".hdir/d.txt",
        "filelink.txt",
        "dirlink/a.txt",
        "dirlink/b.txt",
        "dirlink/sub/c.txt",
    ]
    .iter()
    .map(|rel| tree.join(rel))
    .collect();
    let index = FakeIndex { paths: listing };

    for (follow, expected) in [(false, 4usize), (true, 8usize)] {
        let q = TextQuery {
            follow_symlinks: follow,
            ..literal("needle")
        };
        let mut walker_sink = CollectSink::new();
        let walker = search_text(None, &root, &q, &mut walker_sink, &CancelToken::new(), 1)
            .expect("walker search");
        assert_eq!(
            walker.matches, expected,
            "walker oracle follow={follow}: {:?}",
            walker_sink.matches
        );
        let mut sink = CollectSink::new();
        let report = search_text(Some(&index), &root, &q, &mut sink, &CancelToken::new(), 1)
            .expect("index search");
        assert_eq!(
            report.matches, expected,
            "W13 L1: dir-root canonical spelling must apply hidden/symlink policy follow={follow}: {:?}",
            sink.matches
        );
    }
}
