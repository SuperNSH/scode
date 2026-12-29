use scode_app::{
    App, AppConfig, AppEvent, DirEntry, DocHandle, ListOpts, OpenOpts, ProjectHandle,
    RecentProject, ShutdownReport, TabState, TrustDecision, TrustState,
};
use scode_lsp::mock_server::{mock_args, mock_exe};
use scode_lsp::router::{Recipe, Recipes};
use scode_proto::{ErrorCode, LineCol, TextEdit};
use scode_workspace::{BackupManager, Encoding, Eol};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

fn tmp_base() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join("cache/tmp"))
                .filter(|p| !p.as_os_str().is_empty())
        })
        .unwrap_or_else(|| PathBuf::from("target/w32-tests"));
    std::fs::create_dir_all(&base).expect("create tmp base");
    base
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    storage: PathBuf,
}

fn write_file(root: &Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(&path, content).expect("write fixture file");
    path
}

fn write_bytes(root: &Path, rel: &str, content: &[u8]) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(&path, content).expect("write fixture bytes");
    path
}

fn make_fixture(label: &str) -> Fixture {
    let dir = tempfile::Builder::new()
        .prefix(label)
        .tempdir_in(tmp_base())
        .expect("tempdir under TMPDIR");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("create project root");
    std::fs::create_dir_all(&storage).expect("create storage root");
    Fixture {
        _dir: dir,
        root,
        storage,
    }
}

fn plain_app(storage: &Path) -> App {
    App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("App::new")
}

fn open_untrusted(app: &App, root: &Path) -> ProjectHandle {
    app.open_project(root, TrustDecision::Untrusted)
        .expect("open project")
}

fn collect_until<F: Fn(&AppEvent) -> bool>(app: &App, timeout: Duration, pred: F) -> Vec<AppEvent> {
    let deadline = Instant::now() + timeout;
    let mut all = Vec::new();
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        if batch.iter().any(&pred) {
            all.extend(batch);
            return all;
        }
        all.extend(batch);
        assert!(
            Instant::now() < deadline,
            "timed out waiting for event; events so far: {all:?}"
        );
    }
}

fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn utf16_units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn from_utf16_units(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

fn apply_utf16_edits(text: &str, edits: &[TextEdit]) -> String {
    let mut units = utf16_units(text);
    for edit in edits.iter().rev() {
        let replacement = utf16_units(&edit.new_text);
        units.splice(
            edit.start_utf16 as usize..edit.end_utf16 as usize,
            replacement,
        );
    }
    from_utf16_units(&units)
}

fn utf16le_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn names(entries: &[DirEntry]) -> Vec<&str> {
    entries.iter().map(|e| e.name.as_str()).collect()
}

#[test]
fn mock_server_entry() {
    scode_lsp::mock_server::maybe_run_mock_server();
}

#[test]
fn w32_g1_list_dir_dirs_first_hidden_ignore_symlink_nonutf8_errors() {
    let fx = make_fixture("w32-g1-");
    write_file(&fx.root, "a.txt", "hello\n");
    write_file(&fx.root, "b.txt", "x");
    write_file(&fx.root, "adir/inner.txt", "i");
    write_file(&fx.root, "bdir/.keep", "");
    write_file(&fx.root, ".hidden_file", "h");
    write_file(&fx.root, ".hdir/inner.txt", "i");
    write_file(&fx.root, "node_modules/pkg.js", "x");
    write_file(&fx.root, ".git/config", "x");
    std::os::unix::fs::symlink(fx.root.join("adir"), fx.root.join("linkdir")).expect("symlink");
    let raw_name = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![0xFF, b'.', b't', b'x', b't'])
    };
    std::fs::write(fx.root.join(&raw_name), b"raw").expect("nonutf8 file");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let all = app
        .list_dir(
            project,
            &fx.root,
            &ListOpts {
                show_hidden: true,
                use_ignore_rules: false,
            },
        )
        .expect("list all");
    let got = names(&all);
    assert_eq!(
        got,
        [
            ".git",
            ".hdir",
            "adir",
            "bdir",
            "node_modules",
            ".hidden_file",
            "a.txt",
            "b.txt",
            "linkdir",
            "\u{fffd}.txt"
        ],
        "dirs first then name-sorted, entries: {all:?}"
    );
    assert!(all.iter().take(5).all(|e| e.is_dir));
    let a_txt = all.iter().find(|e| e.name == "a.txt").expect("a.txt");
    assert_eq!(a_txt.len, 6);
    assert!(a_txt.modified_ms.is_some());
    assert_eq!(a_txt.path, canon(&fx.root).join("a.txt"));
    let link = all.iter().find(|e| e.name == "linkdir").expect("linkdir");
    assert!(
        !link.is_dir,
        "symlinked dir must not be followed as dir: {link:?}"
    );
    assert!(
        all.iter()
            .any(|e| e.path.file_name() == Some(raw_name.as_os_str())),
        "non-UTF8 entry must be listed with exact path bytes: {all:?}"
    );
    let no_hidden = app
        .list_dir(
            project,
            Path::new("."),
            &ListOpts {
                show_hidden: false,
                use_ignore_rules: false,
            },
        )
        .expect("list no hidden");
    assert!(
        !names(&no_hidden).iter().any(|n| n.starts_with('.')),
        "hidden must be filtered: {no_hidden:?}"
    );
    let ignored = app
        .list_dir(
            project,
            Path::new(""),
            &ListOpts {
                show_hidden: true,
                use_ignore_rules: true,
            },
        )
        .expect("list ignored");
    assert!(
        !names(&ignored).contains(&"node_modules") && !names(&ignored).contains(&".git"),
        "ignore rules must filter defaults: {ignored:?}"
    );
    assert!(
        names(&ignored).contains(&"adir"),
        "ignored listing keeps plain dirs: {ignored:?}"
    );
    let sub = app
        .list_dir(project, Path::new("adir"), &ListOpts::default())
        .expect("list subdir");
    assert_eq!(names(&sub), ["inner.txt"]);
    let missing = app
        .list_dir(project, Path::new("missing-dir"), &ListOpts::default())
        .expect_err("missing dir must fail");
    assert_eq!(missing.code, ErrorCode::NotFound, "{missing:?}");
    let outside = fx.root.parent().expect("temp parent").join("outside-list");
    let outside_err = app
        .list_dir(project, &outside, &ListOpts::default())
        .expect_err("outside root must fail");
    assert_eq!(outside_err.code, ErrorCode::Permission, "{outside_err:?}");
    let bad_project = app
        .list_dir(ProjectHandle::new(9999), &fx.root, &ListOpts::default())
        .expect_err("bad project must fail");
    assert_eq!(bad_project.code, ErrorCode::NotFound, "{bad_project:?}");
}

#[test]
#[ignore = "w32 100k-tree root listing perf probe; run with --ignored"]
fn w32_g1_list_dir_root_of_100k_tree_within_20ms() {
    let fx = make_fixture("w32-g1-100k-");
    for d in 0..100u32 {
        let dir = fx.root.join(format!("pkg{d}"));
        std::fs::create_dir_all(&dir).expect("tree dir");
        for i in 0..1000u32 {
            std::fs::write(dir.join(format!("f{i:04}.txt")), b"x").expect("fixture file");
        }
    }
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let opts = ListOpts::default();
    let warm = app
        .list_dir(project, Path::new(""), &opts)
        .expect("warm list");
    assert_eq!(warm.len(), 100);
    let start = Instant::now();
    let timed = app
        .list_dir(project, Path::new(""), &opts)
        .expect("timed list");
    let elapsed = start.elapsed();
    assert_eq!(timed.len(), 100);
    assert!(
        elapsed <= Duration::from_millis(20),
        "100k-tree root listing took {elapsed:?}, budget 20ms"
    );
}

#[test]
fn w32_g2_conversions_roundtrip_boundaries_and_errors() {
    let fx = make_fixture("w32-g2-");
    let path = write_file(&fx.root, "a.txt", "seed\n");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let doc = app.open_document(project, &path).expect("open");
    let text = "a\u{e9}\r\n\u{4e2d}\u{6587}\u{1f600}b\nlast";
    app.document_edited(doc, text).expect("echo CRLF text");
    assert_eq!(app.document_text(doc).expect("text"), text);
    let bytes = text.as_bytes();
    let mut boundary = 0usize;
    loop {
        let u16off = app
            .byte_to_utf16(doc, u32::try_from(boundary).expect("u32"))
            .expect("byte_to_utf16");
        assert_eq!(
            u16off as usize,
            text[..boundary].encode_utf16().count(),
            "byte {boundary}"
        );
        let back = app.utf16_to_byte(doc, u16off).expect("utf16_to_byte");
        assert_eq!(back as usize, boundary);
        if boundary == bytes.len() {
            break;
        }
        boundary += text[boundary..].chars().next().expect("char").len_utf8();
    }
    let line1_start_byte = text.find('\u{4e2d}').expect("line1");
    let line1 = app
        .byte_to_line_col(doc, u32::try_from(line1_start_byte).expect("u32"))
        .expect("byte_to_line_col line1");
    assert_eq!(line1, LineCol::new(1, 0));
    let end_line = app
        .byte_to_line_col(doc, u32::try_from(bytes.len()).expect("u32"))
        .expect("byte_to_line_col end");
    assert_eq!(end_line, LineCol::new(2, 4));
    assert_eq!(
        app.line_col_to_utf16(doc, LineCol::new(1, 0)).expect("lc1"),
        u32::try_from(text[..line1_start_byte].encode_utf16().count()).expect("u32")
    );
    assert_eq!(
        app.line_col_to_utf16(doc, LineCol::new(2, 4))
            .expect("lc end"),
        app.byte_to_utf16(doc, u32::try_from(bytes.len()).expect("u32"))
            .expect("end u16")
    );
    let surrogate_split = app
        .byte_to_utf16(
            doc,
            u32::try_from(text.find('\u{1f600}').expect("emoji")).expect("u32"),
        )
        .expect("emoji u16 start")
        + 1;
    let split_err = app
        .utf16_to_byte(doc, surrogate_split)
        .expect_err("surrogate split must fail");
    assert_eq!(split_err.code, ErrorCode::Parse, "{split_err:?}");
    let len16 = app
        .byte_to_utf16(doc, u32::try_from(bytes.len()).expect("u32"))
        .expect("len16");
    for err in [
        app.utf16_to_byte(doc, len16 + 1).expect_err("beyond utf16"),
        app.byte_to_utf16(doc, u32::try_from(bytes.len() + 1).expect("u32"))
            .expect_err("beyond byte"),
        app.line_col_to_utf16(doc, LineCol::new(99, 0))
            .expect_err("beyond line"),
        app.line_col_to_utf16(doc, LineCol::new(0, 999))
            .expect_err("beyond column"),
        app.byte_to_line_col(doc, u32::try_from(bytes.len() + 1).expect("u32"))
            .expect_err("beyond byte linecol"),
    ] {
        assert_eq!(err.code, ErrorCode::Parse, "{err:?}");
        assert!(err.detail.is_some(), "missing detail: {err:?}");
    }
    let bad_doc = app
        .utf16_to_byte(DocHandle::new(9999), 0)
        .expect_err("bad doc");
    assert_eq!(bad_doc.code, ErrorCode::NotFound, "{bad_doc:?}");
    let big = (0..10_000)
        .map(|i| format!("line {i} value\n"))
        .collect::<String>();
    let big_path = write_file(&fx.root, "big.txt", &big);
    let big_doc = app.open_document(project, &big_path).expect("open big");
    let big_last = app
        .byte_to_line_col(big_doc, u32::try_from(big.len()).expect("u32"))
        .expect("big end linecol");
    assert_eq!(big_last, LineCol::new(10_000, 0));
    assert_eq!(
        app.line_col_to_utf16(big_doc, big_last)
            .expect("big end u16"),
        u32::try_from(big.encode_utf16().count()).expect("u32")
    );
}

#[test]
fn w32_g3_save_as_repairs_conflict_overwrite_and_session() {
    let fx = make_fixture("w32-g3-");
    let src = write_file(&fx.root, "src.txt", "hello\n");
    write_file(&fx.root, "taken.txt", "old\n");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let doc = app.open_document(project, &src).expect("open src");
    app.document_edited(doc, "hello world\n").expect("edit");
    let rev_before = app.document(doc).expect("info").revision;
    let dest = fx.root.join("sub/new.txt");
    let conflict = app
        .save_as(project, doc, &fx.root.join("taken.txt"), false)
        .expect_err("existing target without overwrite must conflict");
    assert_eq!(conflict.code, ErrorCode::Conflict, "{conflict:?}");
    assert_eq!(
        std::fs::read(fx.root.join("taken.txt")).expect("taken"),
        b"old\n"
    );
    assert_eq!(app.document(doc).expect("info").path, canon(&src));
    assert!(app.document(doc).expect("info").dirty);
    let report = app
        .save_as(project, doc, &dest, false)
        .expect("save_as new");
    assert_eq!(report.path, canon(&dest));
    assert_eq!(std::fs::read(&dest).expect("dest"), b"hello world\n");
    assert_eq!(
        std::fs::read(&src).expect("src"),
        b"hello\n",
        "old file intact"
    );
    let info = app.document(doc).expect("info after save_as");
    assert_eq!(info.path, canon(&dest));
    assert_eq!(info.revision, rev_before, "revision continues");
    assert!(!info.dirty, "dirty cleared: {info:?}");
    let outside = fx.root.parent().expect("parent").join("escape.txt");
    let outside_err = app
        .save_as(project, doc, &outside, true)
        .expect_err("outside root must fail");
    assert_eq!(outside_err.code, ErrorCode::Permission, "{outside_err:?}");
    app.document_edited(doc, "hello world!\n").expect("edit2");
    app.save_as(project, doc, &fx.root.join("taken.txt"), true)
        .expect("overwrite save_as");
    assert_eq!(
        std::fs::read(fx.root.join("taken.txt")).expect("taken2"),
        b"hello world!\n"
    );
    assert_eq!(
        app.document(doc).expect("info2").path,
        canon(&fx.root.join("taken.txt"))
    );
    assert_eq!(
        std::fs::read(&dest).expect("dest intact"),
        b"hello world\n",
        "previous path stays untouched on second save_as"
    );
    drop(app);
    let app2 = plain_app(&fx.storage);
    let project2 = open_untrusted(&app2, &fx.root);
    let docs = app2.documents(project2);
    assert!(
        docs.iter()
            .any(|d| d.path == canon(&fx.root.join("taken.txt"))),
        "session must carry save_as path: {docs:?}"
    );
}

#[test]
fn w32_g4_reopen_with_encoding_clean_dirty_and_undecodable() {
    let fx = make_fixture("w32-g4-");
    let latin = write_bytes(&fx.root, "latin.txt", b"caf\xe9\nsecond\n");
    let utf16_path = write_bytes(&fx.root, "u16.txt", &utf16le_bom("h\u{e9}llo\n"));
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let doc = app.open_document(project, &latin).expect("open latin");
    let rev0 = app.document(doc).expect("info").revision;
    let same = app
        .reopen_with_encoding(project, doc, Encoding::Latin1)
        .expect("reopen latin1");
    assert_eq!(same, doc, "same handle");
    let info = app.document(doc).expect("info latin1");
    assert_eq!(info.encoding, Encoding::Latin1, "{info:?}");
    assert_eq!(info.revision, rev0.next());
    assert_eq!(app.document_text(doc).expect("text"), "caf\u{e9}\nsecond\n");
    let events = collect_until(
        &app,
        Duration::from_secs(5),
        |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc),
    );
    assert!(
        events
            .iter()
            .any(|ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, rev } if *d == doc && *rev == info.revision)),
        "DocumentReloaded event missing: {events:?}"
    );
    app.document_edited(doc, "caf\u{e9}\nsecond changed\n")
        .expect("edit");
    let dirty_err = app
        .reopen_with_encoding(project, doc, Encoding::Utf8)
        .expect_err("dirty reopen must refuse");
    assert_eq!(dirty_err.code, ErrorCode::Conflict, "{dirty_err:?}");
    assert_eq!(app.document(doc).expect("info").encoding, Encoding::Latin1);
    assert_eq!(
        app.document_text(doc).expect("text2"),
        "caf\u{e9}\nsecond changed\n"
    );
    let u16doc = app.open_document(project, &utf16_path).expect("open u16");
    let u16_same = app
        .reopen_with_encoding(project, u16doc, Encoding::Utf16Le)
        .expect("reopen u16");
    assert_eq!(u16_same, u16doc);
    assert_eq!(app.document_text(u16doc).expect("u16 text"), "h\u{e9}llo\n");
    assert_eq!(
        app.document(u16doc).expect("u16 info").encoding,
        Encoding::Utf16Le
    );
    let enc_err = app
        .reopen_with_encoding(project, u16doc, Encoding::Utf8)
        .expect_err("utf16 bytes as utf8 must be undecodable");
    assert_eq!(enc_err.code, ErrorCode::Encoding, "{enc_err:?}");
    assert_eq!(
        app.document_text(u16doc).expect("u16 text2"),
        "h\u{e9}llo\n",
        "undecodable reopen must not mutate"
    );
    let _ = app.save_document(doc).expect("save latin1 doc");
    assert_eq!(
        std::fs::read(&latin).expect("latin bytes"),
        b"caf\xe9\nsecond changed\n",
        "chosen encoding recorded for later saves"
    );
}

#[test]
fn w32_g5_set_eol_both_directions_mixed_and_noop() {
    let fx = make_fixture("w32-g5-");
    let crlf_path = write_file(&fx.root, "a.txt", "a\nb\n");
    let lf_path = write_file(&fx.root, "c.txt", "x\ny\n");
    let mixed_path = write_file(&fx.root, "m.txt", "m\n");
    let single_path = write_file(&fx.root, "s.txt", "single");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let doc = app.open_document(project, &crlf_path).expect("open a");
    app.document_edited(doc, "a\r\nb\r\n").expect("echo crlf");
    let edits = app.set_eol(project, doc, Eol::Lf).expect("set lf");
    assert_eq!(edits.len(), 2, "CRLF to LF edits: {edits:?}");
    assert!(edits.iter().all(|e| e.new_text.as_ref() == "\n"));
    let applied = apply_utf16_edits("a\r\nb\r\n", &edits);
    assert_eq!(applied, "a\nb\n");
    let echo = app.document_edited(doc, &applied).expect("echo applied");
    assert!(
        echo.is_none(),
        "echo must reconcile with no delta: {echo:?}"
    );
    assert_eq!(app.document_text(doc).expect("text"), "a\nb\n");
    assert_eq!(app.document(doc).expect("info").eol, Eol::Lf);
    let doc2 = app.open_document(project, &lf_path).expect("open c");
    let edits2 = app.set_eol(project, doc2, Eol::Crlf).expect("set crlf");
    assert_eq!(edits2.len(), 2, "LF to CRLF edits: {edits2:?}");
    assert!(edits2.iter().all(|e| e.new_text.as_ref() == "\r\n"));
    let applied2 = apply_utf16_edits("x\ny\n", &edits2);
    assert_eq!(applied2, "x\r\ny\r\n");
    let echo2 = app.document_edited(doc2, &applied2).expect("echo2");
    assert!(echo2.is_none(), "echo2: {echo2:?}");
    assert_eq!(app.document_text(doc2).expect("text2"), "x\r\ny\r\n");
    assert_eq!(app.document(doc2).expect("info2").eol, Eol::Crlf);
    app.save_document(doc2).expect("save crlf");
    assert_eq!(std::fs::read(&lf_path).expect("c bytes"), b"x\r\ny\r\n");
    let doc3 = app.open_document(project, &mixed_path).expect("open m");
    app.document_edited(doc3, "a\r\nb\nc\r")
        .expect("echo mixed");
    let edits3 = app.set_eol(project, doc3, Eol::Lf).expect("set mixed lf");
    let applied3 = apply_utf16_edits("a\r\nb\nc\r", &edits3);
    assert_eq!(applied3, "a\nb\nc\n", "mixed edits: {edits3:?}");
    app.document_edited(doc3, &applied3).expect("echo3");
    assert_eq!(app.document_text(doc3).expect("text3"), "a\nb\nc\n");
    let doc4 = app.open_document(project, &single_path).expect("open s");
    let rev4 = app.document(doc4).expect("info4").revision;
    let noop = app
        .set_eol(project, doc4, Eol::Crlf)
        .expect("set eol single");
    assert!(noop.is_empty(), "no endings means no edits: {noop:?}");
    assert_eq!(app.document(doc4).expect("info4b").eol, Eol::Crlf);
    assert_eq!(app.document(doc4).expect("info4c").revision, rev4);
    let already = app.set_eol(project, doc4, Eol::Crlf).expect("already crlf");
    assert!(already.is_empty());
}

#[test]
fn w32_g6_disk_text_encoding_and_deleted() {
    let fx = make_fixture("w32-g6-");
    let path = write_bytes(&fx.root, "u.txt", &utf16le_bom("before\n"));
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let doc = app.open_document(project, &path).expect("open");
    assert_eq!(app.disk_text(project, doc).expect("disk text"), "before\n");
    std::fs::write(&path, utf16le_bom("after changed\n")).expect("external write");
    assert_eq!(
        app.disk_text(project, doc).expect("disk text2"),
        "after changed\n"
    );
    let latin = write_bytes(&fx.root, "l.txt", b"caf\xe9\n");
    let ldoc = app.open_document(project, &latin).expect("open latin");
    app.reopen_with_encoding(project, ldoc, Encoding::Latin1)
        .expect("reopen latin1");
    std::fs::write(&latin, b"th\xe9\nsecond\n").expect("external latin");
    assert_eq!(
        app.disk_text(project, ldoc).expect("disk latin"),
        "th\u{e9}\nsecond\n"
    );
    std::fs::remove_file(&path).expect("delete");
    let err = app
        .disk_text(project, doc)
        .expect_err("deleted file must fail");
    assert_eq!(err.code, ErrorCode::NotFound, "{err:?}");
    let bad = app
        .disk_text(ProjectHandle::new(9999), doc)
        .expect_err("bad project");
    assert_eq!(bad.code, ErrorCode::NotFound, "{bad:?}");
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[test]
fn w32_g7_restore_and_discard_backup() {
    let fx = make_fixture("w32-g7-");
    let path = write_file(&fx.root, "doc.txt", "v1\n");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let doc = app.open_document(project, &path).expect("open");
    let backups = BackupManager::new(fx.storage.join("backups"));
    let backup_path = backups
        .backup_before_first_write(&canon(&path), b"v1-backup\n", now_secs())
        .expect("create backup");
    assert!(backup_path.exists());
    app.restore_backup(project, doc).expect("restore clean");
    assert_eq!(std::fs::read(&path).expect("disk"), b"v1-backup\n");
    assert_eq!(app.document_text(doc).expect("text"), "v1-backup\n");
    assert!(!backup_path.exists(), "backup deleted after restore");
    let events = collect_until(
        &app,
        Duration::from_secs(5),
        |ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc),
    );
    assert!(
        events
            .iter()
            .any(|ev| matches!(ev, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc)),
        "reload event after restore: {events:?}"
    );
    let second = app
        .restore_backup(project, doc)
        .expect_err("second restore must fail without backup");
    assert_eq!(second.code, ErrorCode::NotFound, "{second:?}");
    let backup2 = backups
        .backup_before_first_write(&canon(&path), b"v2-backup\n", now_secs() + 1)
        .expect("second backup");
    app.document_edited(doc, "dirty edit\n")
        .expect("dirty edit");
    let dirty_err = app
        .restore_backup(project, doc)
        .expect_err("dirty restore must refuse");
    assert_eq!(dirty_err.code, ErrorCode::Conflict, "{dirty_err:?}");
    assert_eq!(std::fs::read(&path).expect("disk2"), b"v1-backup\n");
    assert!(backup2.exists(), "dirty refusal keeps backup");
    assert_eq!(app.document_text(doc).expect("text2"), "dirty edit\n");
    app.discard_backup(project, doc).expect("discard backup");
    assert!(!backup2.exists(), "discard deletes backup");
    assert_eq!(std::fs::read(&path).expect("disk3"), b"v1-backup\n");
    assert_eq!(app.document_text(doc).expect("text3"), "dirty edit\n");
    let gone = app
        .discard_backup(project, doc)
        .expect_err("second discard must fail");
    assert_eq!(gone.code, ErrorCode::NotFound, "{gone:?}");
}

#[test]
fn w32_g8_binary_guard_boundaries_utf16_and_allow() {
    let fx = make_fixture("w32-g8-");
    let mut at0 = vec![0u8, b'a', b'\n'];
    at0.extend_from_slice(b"more\n");
    let p0 = write_bytes(&fx.root, "at0.bin", &at0);
    let mut at8191 = vec![b'a'; 8191];
    at8191.push(0);
    at8191.extend_from_slice(b"tail\n");
    let p8191 = write_bytes(&fx.root, "at8191.bin", &at8191);
    let mut at8192 = vec![b'a'; 8192];
    at8192.push(0);
    at8192.extend_from_slice(b"tail\n");
    let p8192 = write_bytes(&fx.root, "at8192.bin", &at8192);
    let p16 = write_bytes(&fx.root, "u16.txt", &utf16le_bom("ab\ncd\n"));
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    for refused in [&p0, &p8191] {
        let err = app
            .open_document(project, refused)
            .expect_err("binary open must refuse");
        assert_eq!(err.code, ErrorCode::Unsupported, "{err:?} for {refused:?}");
    }
    assert!(
        app.documents(project).is_empty(),
        "refusal leaves no handle: {:?}",
        app.documents(project)
    );
    let ok8192 = app
        .open_document(project, &p8192)
        .expect("8192 boundary opens");
    assert!(!app.document(ok8192).expect("info8192").binary);
    let u16doc = app
        .open_document(project, &p16)
        .expect("utf16 opens without allow");
    let u16info = app.document(u16doc).expect("u16info");
    assert!(
        !u16info.binary,
        "UTF-16 BOM file must not count binary: {u16info:?}"
    );
    assert_eq!(app.document_text(u16doc).expect("u16 text"), "ab\ncd\n");
    let allowed = app
        .open_document_with(
            project,
            &p0,
            &OpenOpts {
                allow_binary: true,
                ..OpenOpts::default()
            },
        )
        .expect("allow binary opens");
    let allowed_info = app.document(allowed).expect("allowed info");
    assert!(allowed_info.binary, "{allowed_info:?}");
    let allowed_text = app.document_text(allowed).expect("allowed text");
    assert!(
        allowed_text.contains('\0'),
        "lossy text keeps NUL: {allowed_text:?}"
    );
    let denied = app
        .open_document_with(
            project,
            &p8191,
            &OpenOpts {
                allow_binary: false,
                ..OpenOpts::default()
            },
        )
        .expect_err("explicit deny refuses");
    assert_eq!(denied.code, ErrorCode::Unsupported, "{denied:?}");
}

#[test]
fn w32_g8_binary_session_restore_reopens_with_allow() {
    let mut bytes = vec![0u8, b'z', b'\n'];
    bytes.extend_from_slice(b"tail\n");
    let fx = make_fixture("w32-g8s-");
    let bin = write_bytes(&fx.root, "data.bin", &bytes);
    let text = write_bytes(&fx.root, "notes.txt", b"kept\n");
    let app = plain_app(&fx.storage);
    let project = open_untrusted(&app, &fx.root);
    let doc = app
        .open_document_with(
            project,
            &bin,
            &OpenOpts {
                allow_binary: true,
                ..OpenOpts::default()
            },
        )
        .expect("open binary allowed");
    assert!(app.document(doc).expect("info").binary);
    app.open_document(project, &text).expect("open text");
    app.close_project(project, scode_app::DirtyPolicy::Discard)
        .expect("close project");
    let project2 = open_untrusted(&app, &fx.root);
    let docs = app.documents(project2);
    assert_eq!(docs.len(), 1, "only the text tab restored: {docs:?}");
    assert!(!docs[0].binary, "restored tab is the text one: {docs:?}");
    assert!(
        app.document_text(docs[0].handle).expect("text") == "kept\n",
        "{docs:?}"
    );
}

#[test]
fn w32_g9_tab_state_and_window_layout_roundtrip() {
    let fx = make_fixture("w32-g9-");
    let path = write_file(&fx.root, "a.txt", "one\ntwo\nthree\nfour\n");
    let state = TabState {
        cursor: Some(LineCol::new(3, 5)),
        anchor: Some(LineCol::new(1, 2)),
        scroll_top: Some(12.5),
        language_override: Some("rust".to_string()),
        preview: true,
    };
    {
        let app = plain_app(&fx.storage);
        let project = open_untrusted(&app, &fx.root);
        let doc = app.open_document(project, &path).expect("open");
        assert_eq!(
            app.tab_state(doc).expect("default tab"),
            TabState::default()
        );
        assert_eq!(app.window_layout(project).expect("default layout"), None);
        app.set_tab_state(project, doc, state.clone())
            .expect("set tab");
        let newer = TabState {
            cursor: Some(LineCol::new(0, 1)),
            ..state.clone()
        };
        app.set_tab_state(project, doc, newer.clone())
            .expect("set tab newer");
        assert_eq!(app.tab_state(doc).expect("tab"), newer);
        assert_eq!(app.document(doc).expect("info").tab_state, newer);
        app.set_window_layout(project, "{\"split\":[0.5]}".to_string())
            .expect("set layout");
        let big = "x".repeat(65_537);
        let cap_err = app
            .set_window_layout(project, big)
            .expect_err("oversize layout must fail");
        assert_eq!(cap_err.code, ErrorCode::Parse, "{cap_err:?}");
        assert_eq!(
            app.window_layout(project).expect("layout kept"),
            Some("{\"split\":[0.5]}".to_string())
        );
        let bad_doc = app
            .set_tab_state(project, DocHandle::new(9999), TabState::default())
            .expect_err("bad doc tab");
        assert_eq!(bad_doc.code, ErrorCode::NotFound, "{bad_doc:?}");
        let bad_layout = app
            .set_window_layout(ProjectHandle::new(9999), "x".to_string())
            .expect_err("bad project layout");
        assert_eq!(bad_layout.code, ErrorCode::NotFound, "{bad_layout:?}");
    }
    let later = TabState {
        cursor: Some(LineCol::new(0, 1)),
        ..state
    };
    let app2 = plain_app(&fx.storage);
    let project2 = open_untrusted(&app2, &fx.root);
    let events = collect_until(&app2, Duration::from_secs(5), |ev| {
        matches!(ev, AppEvent::SessionRestored { .. })
    });
    let (tabs, tab_states) = events
        .iter()
        .find_map(|ev| match ev {
            AppEvent::SessionRestored {
                tabs, tab_states, ..
            } => Some((tabs.clone(), tab_states.clone())),
            _ => None,
        })
        .expect("session restored event");
    assert_eq!(tabs, vec![canon(&path)]);
    assert_eq!(tab_states, vec![later.clone()], "restored tab states");
    let docs = app2.documents(project2);
    assert_eq!(docs.len(), 1, "{docs:?}");
    assert_eq!(docs[0].tab_state, later);
    assert_eq!(app2.tab_state(docs[0].handle).expect("restored tab"), later);
    assert_eq!(
        app2.window_layout(project2).expect("restored layout"),
        Some("{\"split\":[0.5]}".to_string())
    );
    let exact = "y".repeat(65_536);
    app2.set_window_layout(project2, exact)
        .expect("exact cap ok");
    assert_eq!(
        app2.window_layout(project2)
            .expect("exact layout")
            .map(|s| s.len()),
        Some(65_536)
    );
}

#[test]
fn w32_g10_recent_projects_cap_order_persistence() {
    let fx = make_fixture("w32-g10-");
    let mut roots = Vec::new();
    for i in 0..21 {
        let dir = fx.root.join(format!("p{i}"));
        std::fs::create_dir_all(&dir).expect("recent dir");
        roots.push(canon(&dir));
    }
    {
        let app = plain_app(&fx.storage);
        assert!(app.recent_projects().is_empty());
        for (i, root) in roots.iter().enumerate() {
            let project = app
                .open_project(root, TrustDecision::Untrusted)
                .expect("open recent");
            let recents = app.recent_projects();
            assert_eq!(recents[0].root, *root, "newest first at {i}: {recents:?}");
            assert!(recents[0].last_opened_ms.is_some());
            app.close_project(project, scode_app::DirtyPolicy::Discard)
                .expect("close recent");
            let _ = i;
        }
        let recents = app.recent_projects();
        assert_eq!(recents.len(), 20, "capped at 20: {recents:?}");
        assert_eq!(recents[0].root, roots[20]);
        assert_eq!(recents[19].root, roots[1], "oldest root evicted");
        assert!(recents.iter().all(|r| r.last_opened_ms.is_some()));
        let stamps: Vec<u64> = recents
            .iter()
            .map(|r| r.last_opened_ms.expect("stamp"))
            .collect();
        assert!(
            stamps.windows(2).all(|w| w[0] >= w[1]),
            "stamps newest first: {stamps:?}"
        );
    }
    let app2 = plain_app(&fx.storage);
    let recents2: Vec<RecentProject> = app2.recent_projects();
    assert_eq!(recents2.len(), 20, "persisted recents: {recents2:?}");
    assert_eq!(recents2[0].root, roots[20]);
    assert_eq!(recents2[19].root, roots[1]);
}

#[test]
fn w32_g11_trust_state_three_states() {
    let fx = make_fixture("w32-g11-");
    let a = fx.root.join("a");
    let b = a.join("b");
    let c = b.join("c");
    std::fs::create_dir_all(&c).expect("nested dirs");
    let app = plain_app(&fx.storage);
    assert_eq!(app.trust_state(&c), TrustState::Undecided);
    app.trust(&a, false).expect("trust a");
    assert_eq!(
        app.trust_state(&c),
        TrustState::Trusted { parent: canon(&a) }
    );
    assert_eq!(
        app.trust_state(&a),
        TrustState::Trusted { parent: canon(&a) }
    );
    app.revoke_trust(&b).expect("revoke b");
    assert_eq!(app.trust_state(&c), TrustState::Untrusted);
    assert_eq!(
        app.trust_state(&a),
        TrustState::Trusted { parent: canon(&a) }
    );
    app.trust(&c, false).expect("trust c exact");
    assert_eq!(
        app.trust_state(&c),
        TrustState::Trusted { parent: canon(&c) }
    );
}

fn mock_recipes(record: &Path, script: &str) -> Recipes {
    let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), script.into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into_boxed_str(),
    );
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    recipes
}

#[test]
fn w32_g12_shutdown_no_servers_and_bounded_kill() {
    let fx = make_fixture("w32-g12-");
    let plain = plain_app(&fx.storage.join("plain-storage"));
    let report: ShutdownReport = plain.shutdown(Duration::from_secs(5));
    assert_eq!(report.servers_stopped, 0, "{report:?}");
    assert_eq!(report.killed, 0, "{report:?}");
    assert!(report.elapsed_ms < 100, "empty shutdown fast: {report:?}");
    let record = fx.root.join("record.txt");
    let config = AppConfig::with_storage_root(fx.storage.clone())
        .with_recipes(mock_recipes(&record, "default"));
    let app = App::new(config).expect("mock app");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let rs = write_file(&fx.root, "m.rs", "fn main() {}\n");
    let _doc = app
        .open_document(project, &rs)
        .expect("open rs spawns mock");
    let stopped = app.shutdown(Duration::from_secs(10));
    assert_eq!(stopped.servers_stopped, 1, "{stopped:?}");
    assert_eq!(stopped.killed, 0, "{stopped:?}");
    let config2 = AppConfig::with_storage_root(fx.storage.join("s2"))
        .with_recipes(mock_recipes(&fx.root.join("record2.txt"), "default"));
    let app2 = App::new(config2).expect("mock app2");
    let project2 = app2
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted2");
    let _doc2 = app2.open_document(project2, &rs).expect("open rs2");
    let start = Instant::now();
    let killed = app2.shutdown(Duration::ZERO);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "bounded kill: {killed:?}"
    );
    assert_eq!(killed.servers_stopped, 0, "{killed:?}");
    assert_eq!(killed.killed, 1, "{killed:?}");
}
