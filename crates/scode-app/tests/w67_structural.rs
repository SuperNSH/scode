use scode_app::{App, AppConfig, AppEvent, OpenOpts, ProjectHandle, TrustDecision};
use scode_proto::ErrorCode;
use scode_search::{CancelToken, StructuralQuery};
use scode_syntax::{LanguageId, Registry};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn tmp_base() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join("cache/tmp"))
                .filter(|p| !p.as_os_str().is_empty())
        })
        .unwrap_or_else(|| PathBuf::from("target/w67-structural-tests"));
    std::fs::create_dir_all(&base).expect("tmp base");
    base
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    storage: PathBuf,
}

fn fixture(label: &str) -> Fixture {
    let dir = tempfile::Builder::new()
        .prefix(label)
        .tempdir_in(tmp_base())
        .expect("tempdir");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    Fixture {
        _dir: dir,
        root,
        storage,
    }
}

fn write_file(root: &Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent");
    }
    std::fs::write(&path, content).expect("write");
    path
}

fn rust_language() -> LanguageId {
    let mut reg = Registry::new();
    scode_languages::register_all(&mut reg).expect("packs");
    reg.by_name("rust").expect("rust")
}

fn app(fx: &Fixture) -> App {
    App::new(AppConfig::with_storage_root(fx.storage.clone())).expect("app")
}

#[test]
fn w67_structural_search_includes_dirty_buffers() {
    let fx = fixture("w67-struct-dirty-");
    let path = write_file(&fx.root, "a.rs", "fn main() {}\n");
    let app = app(&fx);
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("project");
    let doc = app.open_document(p, &path).expect("doc");
    let edited = "fn main() {\n    let z = 9;\n}\n";
    app.document_edited(doc, edited).expect("edit");
    let q = StructuralQuery::new(rust_language(), "let $X = $Y;");
    let out = app
        .structural_search(p, &q, CancelToken::new())
        .expect("structural search");
    assert_eq!(out.matches.len(), 1, "{out:?}");
    assert_eq!(out.matches[0].matched_text.as_ref(), "let z = 9;");
    assert_eq!(out.matches[0].path, std::fs::canonicalize(&path).unwrap());
    assert_eq!(out.report.matches, 1);
}

#[test]
fn w67_apply_structural_rewrite_closed_open_and_conflict() {
    let fx = fixture("w67-struct-apply-");
    let a = write_file(&fx.root, "a.rs", "let x = 1;\n");
    let b = write_file(&fx.root, "b.rs", "let y = 1;\n");
    let c = write_file(&fx.root, "c.rs", "let z = 1;\n");
    let app = app(&fx);
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("project");
    let lang = rust_language();
    let mut q = StructuralQuery::new(lang, "let $X = $Y;");
    q.fix = Some("let $X = 2;".into());
    let out = app
        .structural_search(p, &q, CancelToken::new())
        .expect("search closed");
    let canon_a = std::fs::canonicalize(&a).unwrap();
    let canon_b = std::fs::canonicalize(&b).unwrap();
    let ab_matches: Vec<_> = out
        .matches
        .into_iter()
        .filter(|m| m.path == canon_a || m.path == canon_b)
        .collect();
    assert_eq!(ab_matches.len(), 2, "{ab_matches:?}");
    let report = app
        .apply_structural_rewrite(p, &ab_matches)
        .expect("apply closed");
    assert_eq!(report.edited_paths.len(), 2, "{report:?}");
    assert_eq!(report.edits_applied, 2, "{report:?}");
    assert!(report.open_edits.is_empty(), "{report:?}");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "let x = 2;\n");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "let y = 2;\n");

    let doc = app.open_document(p, &c).expect("open c");
    let out = app
        .structural_search(p, &q, CancelToken::new())
        .expect("search open");
    let canon_c = std::fs::canonicalize(&c).unwrap();
    let c_matches: Vec<_> = out
        .matches
        .into_iter()
        .filter(|m| m.path == canon_c)
        .collect();
    assert_eq!(c_matches.len(), 1, "{c_matches:?}");
    let err = app
        .apply_structural_rewrite(p, &[c_matches[0].clone(), c_matches[0].clone()])
        .expect_err("overlapping apply must refuse");
    assert_eq!(err.code, ErrorCode::Conflict, "{err:?}");
    assert_eq!(std::fs::read_to_string(&c).unwrap(), "let z = 1;\n");
    let report = app
        .apply_structural_rewrite(p, &c_matches)
        .expect("apply open");
    assert_eq!(report.open_edits.len(), 1, "{report:?}");
    assert_eq!(report.open_edits[0].doc, doc);
    assert!(!report.open_edits[0].edits.is_empty());
    assert_eq!(app.document_text(doc).unwrap(), "let z = 2;\n");
    assert_eq!(std::fs::read_to_string(&c).unwrap(), "let z = 1;\n");
    app.save_document(doc).expect("save c");
    assert_eq!(std::fs::read_to_string(&c).unwrap(), "let z = 2;\n");
}

#[test]
fn h17_stale_closed_file_conflicts_and_stays_untouched() {
    let fx = fixture("h17-stale-");
    let a = write_file(&fx.root, "a.rs", "let x = 1;\n");
    let app = app(&fx);
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("project");
    let mut q = StructuralQuery::new(rust_language(), "let $X = $Y;");
    q.fix = Some("let $X = 2;".into());
    let out = app
        .structural_search(p, &q, CancelToken::new())
        .expect("search");
    assert_eq!(out.matches.len(), 1, "{out:?}");
    std::fs::write(&a, "let q = 1;\n").expect("external change");
    let err = app
        .apply_structural_rewrite(p, &out.matches)
        .expect_err("stale match must conflict");
    assert_eq!(err.code, ErrorCode::Conflict, "{err:?}");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "let q = 1;\n");
}

#[test]
fn h17_closed_file_rewrite_creates_backup() {
    let fx = fixture("h17-backup-");
    let a = write_file(&fx.root, "a.rs", "let x = 1;\n");
    let app = app(&fx);
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("project");
    let mut q = StructuralQuery::new(rust_language(), "let $X = $Y;");
    q.fix = Some("let $X = 2;".into());
    let out = app
        .structural_search(p, &q, CancelToken::new())
        .expect("search");
    app.apply_structural_rewrite(p, &out.matches)
        .expect("apply");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "let x = 2;\n");
    let backup_originals = walk_files(&fx.storage)
        .into_iter()
        .filter(|f| std::fs::read_to_string(f).ok().as_deref() == Some("let x = 1;\n"))
        .count();
    assert_eq!(
        backup_originals, 1,
        "closed-file rewrite must back up the original"
    );
}

fn walk_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).expect("read_dir") {
            let entry = entry.expect("entry");
            if entry.file_type().expect("type").is_dir() {
                stack.push(entry.path());
            } else {
                out.push(entry.path());
            }
        }
    }
    out
}

#[test]
fn h17_shared_pending_doc_is_drained_before_rewrite() {
    let fx = fixture("h17-shared-");
    let a = write_file(&fx.root, "a.rs", "let x = 1;\n");
    let app = app(&fx);
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("project");
    let mut q = StructuralQuery::new(rust_language(), "let $X = $Y;");
    q.fix = Some("let $X = 2;".into());
    let out = app
        .structural_search(p, &q, CancelToken::new())
        .expect("search");
    assert_eq!(out.matches.len(), 1, "{out:?}");
    let fake =
        scode_app::testing::ShadowFakeDocument::new(scode_proto::DocId::new(91), "let x = 1;\n");
    let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
    let sink: scode_app::SharedSink = Arc::new(std::sync::Mutex::new(fake.clone()));
    let doc = app
        .open_document_shared(p, &a, &OpenOpts::default(), source, sink)
        .expect("open shared");
    fake.insert_utf16(0, "// typed\n").expect("editor insert");
    let err = app
        .apply_structural_rewrite(p, &out.matches)
        .expect_err("stale match on a drained shared buffer must conflict");
    assert_eq!(err.code, ErrorCode::Conflict, "{err:?}");
    assert_eq!(
        app.document_text(doc).unwrap(),
        "// typed\nlet x = 1;\n",
        "H17: shared NSH buffer must not be patched at stale offsets"
    );
}

#[test]
fn w67_clear_index_exposes_persistent_reset() {
    let fx = fixture("w67-clear-index-");
    write_file(&fx.root, "a.rs", "fn main() {}\n");
    let app = app(&fx);
    let p = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("project");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        let batch = app.poll_events(std::time::Duration::from_millis(20));
        if batch.iter().any(|ev| {
            matches!(ev, AppEvent::IndexReady { project, complete: true, .. } if *project == p)
        }) {
            break;
        }
    }
    app.clear_index(p).expect("clear index");
    let err = app
        .clear_index(ProjectHandle::new(9999))
        .expect_err("unknown project");
    assert_eq!(err.code, ErrorCode::NotFound, "{err:?}");
}
