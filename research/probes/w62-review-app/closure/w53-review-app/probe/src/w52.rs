use super::{check, fixture, info, nanos, tmp_base, write_text, Fx};
use scode_app_seam as sapp;
use scode_app_seam::w53_seam as seam;
use scode_app_seam::{AppEvent, ConflictResolution, DirtyPolicy, DocHandle, ProjectHandle, TrustDecision};
use scode_proto::DocumentSource;
use scode_workspace::{ConflictView, FsEventKind};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn sapp_new(storage: &Path) -> sapp::App {
    sapp::App::new(sapp::AppConfig::with_storage_root(storage.to_path_buf())).expect("seam app")
}

fn sfixture(label: &str) -> (Fx, sapp::App, ProjectHandle) {
    let fx = fixture(label);
    let app = sapp_new(&fx.storage);
    let p = app.open_project(&fx.root, TrustDecision::Untrusted).expect("open untrusted");
    wait_install(&app, p);
    (fx, app, p)
}

fn wait_install(app: &sapp::App, p: ProjectHandle) -> bool {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if seam::watcher_installed(app, p) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn info_of(app: &sapp::App, doc: DocHandle) -> sapp::DocumentInfo {
    app.document(doc).expect("doc info")
}

fn inject(app: &sapp::App, p: ProjectHandle, kind: FsEventKind, path: &Path, batch: Option<u64>) -> Vec<AppEvent> {
    seam::inject(app, p, kind, path, None, batch)
}

fn is_clean_doc_repath(app: &sapp::App, doc: DocHandle, expected: &Path) -> bool {
    let i = info_of(app, doc);
    i.path == expected && i.conflict == ConflictView::Clean
}

fn spawn_fill(dir: &Path, prefix: &str, from: usize, to: usize, content: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let threads = 8usize;
    let per = (to - from).div_ceil(threads);
    let mut handles = Vec::new();
    for t in 0..threads {
        let dir = dir.to_path_buf();
        let prefix = prefix.to_string();
        let content = content.to_string();
        let lo = from + t * per;
        let hi = (lo + per).min(to);
        handles.push(std::thread::spawn(move || {
            for i in lo..hi {
                std::fs::write(dir.join(format!("{prefix}{i:06}.txt")), &content).unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
}

fn reconcile_basic(failures: &mut Vec<String>) {
    let (fx, app, p) = sfixture("w52-reconcile-basic");
    let a = write_text(&fx.root, "a.rs", "v1\n");
    let b = fx.root.join("b.rs");
    let doc = app.open_document(p, &a).expect("open a");
    std::fs::rename(&a, &b).unwrap();
    let (events, took) = seam::timed_inject(&app, p, FsEventKind::Modified, &a, None, None);
    let i = info_of(&app, doc);
    check(
        failures,
        "control-w52-reconcile-pairs-clean-renamed-doc",
        is_clean_doc_repath(&app, doc, &b) && app.document_text(doc).unwrap_or_default() == "v1\n" && events.iter().any(|e| matches!(e, AppEvent::FileChanged { .. })),
        format!("path={} conflict={:?} took={took:?} events={}", i.path.display(), i.conflict, events.iter().map(|e| format!("{e:?}")).collect::<Vec<_>>().len()),
    );
    let saved = app.save_document(doc).map(|r| r.bytes_written);
    check(failures, "control-w52-reconcile-save-at-new-path", saved.is_ok() && std::fs::read_to_string(&b).unwrap_or_default() == "v1\n", format!("saved={saved:?} b={:?}", std::fs::read_to_string(&b).unwrap_or_default()));

    let a2 = write_text(&fx.root, "d.rs", "v2\n");
    let b2 = fx.root.join("e.rs");
    let doc2 = app.open_document(p, &a2).expect("open d");
    app.document_edited(doc2, "v2 edited\n").unwrap();
    std::fs::rename(&a2, &b2).unwrap();
    inject(&app, p, FsEventKind::Modified, &a2, None);
    let i = info_of(&app, doc2);
    check(
        failures,
        "attack-w52-reconcile-refuses-headless-doc-edited-since-last-disk-hash",
        i.path == a2 && i.conflict == ConflictView::DeletedOnDisk && app.document_text(doc2).unwrap_or_default() == "v2 edited\n" && i.dirty,
        format!("path={} conflict={:?} text={:?}", i.path.display(), i.conflict, app.document_text(doc2).unwrap_or_default()),
    );
}

fn reconcile_shared(failures: &mut Vec<String>) {
    let (fx, app, p) = sfixture("w52-reconcile-shared");
    let a = write_text(&fx.root, "a.rs", "fn a() {}\n");
    let b = fx.root.join("b.rs");
    let fake = sapp::testing::ShadowFakeDocument::new(scode_proto::DocId::new(500), "fn a() {}\n");
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    let sink: sapp::SharedSink = Arc::new(std::sync::Mutex::new(fake.clone()));
    let doc = app.open_document_shared(p, &a, &sapp::OpenOpts::default(), source, sink).expect("open shared");
    std::fs::rename(&a, &b).unwrap();
    inject(&app, p, FsEventKind::Modified, &a, None);
    let i = info_of(&app, doc);
    fake.insert_utf16(3, "X").unwrap();
    let _ = app.poll_events(Duration::ZERO);
    let text = app.document_text(doc).unwrap_or_default();
    let save = app.save_document(doc).map(|r| r.bytes_written).map_err(|e| e.code);
    check(
        failures,
        "attack-w52-reconcile-pairs-clean-shared-doc-keeps-sharing",
        is_clean_doc_repath(&app, doc, &b) && text == "fn Xa() {}\n" && save.is_ok() && std::fs::read_to_string(&b).unwrap_or_default() == "fn Xa() {}\n",
        format!("path={} conflict={:?} text={text:?} save={save:?} b={:?}", i.path.display(), i.conflict, std::fs::read_to_string(&b).unwrap_or_default()),
    );

    let a2 = write_text(&fx.root, "c.rs", "fn c() {}\n");
    let b2 = fx.root.join("d.rs");
    let fake2 = sapp::testing::ShadowFakeDocument::new(scode_proto::DocId::new(501), "fn c() {}\n");
    let source2: Arc<dyn DocumentSource> = Arc::new(fake2.clone());
    let sink2: sapp::SharedSink = Arc::new(std::sync::Mutex::new(fake2.clone()));
    let doc2 = app.open_document_shared(p, &a2, &sapp::OpenOpts::default(), source2, sink2).expect("open shared 2");
    fake2.insert_utf16(0, "T").unwrap();
    let _ = app.poll_events(Duration::ZERO);
    std::fs::rename(&a2, &b2).unwrap();
    inject(&app, p, FsEventKind::Modified, &a2, None);
    let i = info_of(&app, doc2);
    check(
        failures,
        "attack-w52-reconcile-refuses-shared-doc-edited-since-last-disk-hash",
        i.path == a2 && i.conflict == ConflictView::DeletedOnDisk && fake2.text() == "Tfn c() {}\n",
        format!("path={} conflict={:?} fake={:?}", i.path.display(), i.conflict, fake2.text()),
    );
}

fn identical_files(failures: &mut Vec<String>) {
    {
        let (fx, app, p) = sfixture("w52-identical-siblings");
        let a = write_text(&fx.root, "a.rs", "same\n");
        let c = write_text(&fx.root, "c.rs", "same\n");
        let d = write_text(&fx.root, "d.rs", "same\n");
        let b = fx.root.join("b.rs");
        let doc = app.open_document(p, &a).expect("open a");
        std::fs::rename(&a, &b).unwrap();
        inject(&app, p, FsEventKind::Modified, &a, None);
        let i = info_of(&app, doc);
        check(
            failures,
            "attack-w52-identical-copies-in-scanned-dir-vetoed-by-identity-pairs-the-rename",
            is_clean_doc_repath(&app, doc, &b) && c.exists() && d.exists(),
            format!("path={} conflict={:?}", i.path.display(), i.conflict),
        );
    }
    {
        let (fx, app, p) = sfixture("w52-identical-two-docs");
        let a1 = write_text(&fx.root, "a1.rs", "same\n");
        let a2 = write_text(&fx.root, "a2.rs", "same\n");
        let (b1, b2) = (fx.root.join("b1.rs"), fx.root.join("b2.rs"));
        let d1 = app.open_document(p, &a1).expect("open a1");
        let d2 = app.open_document(p, &a2).expect("open a2");
        std::fs::rename(&a1, &b1).unwrap();
        std::fs::rename(&a2, &b2).unwrap();
        inject(&app, p, FsEventKind::Modified, &a1, None);
        inject(&app, p, FsEventKind::Modified, &a2, None);
        check(
            failures,
            "attack-w52-two-identical-docs-each-pair-their-own-inode",
            is_clean_doc_repath(&app, d1, &b1) && is_clean_doc_repath(&app, d2, &b2),
            format!("d1={} d2={}", info_of(&app, d1).path.display(), info_of(&app, d2).path.display()),
        );
    }
    {
        let (fx, app, p) = sfixture("w52-hardlink-twin");
        let a = write_text(&fx.root, "a.rs", "same\n");
        let twin = fx.root.join("twin.rs");
        std::fs::hard_link(&a, &twin).unwrap();
        let b = fx.root.join("b.rs");
        let doc = app.open_document(p, &a).expect("open a");
        std::fs::rename(&a, &b).unwrap();
        inject(&app, p, FsEventKind::Modified, &a, None);
        let i = info_of(&app, doc);
        info(
            "observe-w52-hardlink-twin-makes-the-late-pair-ambiguous",
            format!("path={} conflict={:?} twin_same_inode={}", i.path.display(), i.conflict, seam::identity_at_path(&app, &twin) == seam::identity(&app, doc).or_else(|| seam::identity_at_path(&app, &b))),
        );
        check(
            failures,
            "attack-w52-hardlink-twin-never-mis-pairs",
            i.path == a || i.path == b || i.path == twin,
            format!("path={}", i.path.display()),
        );
    }
    {
        let (fx, app, p) = sfixture("w52-folder-decoy");
        let x = write_text(&fx.root, "sub/x.rs", "fn x() {}\n");
        let _decoy = write_text(&fx.root, "sub_decoy/x.rs", "fn x() {}\n");
        let doc = app.open_document(p, &x).expect("open x");
        std::fs::rename(fx.root.join("sub"), fx.root.join("sub_r")).unwrap();
        inject(&app, p, FsEventKind::Modified, &x, None);
        let i = info_of(&app, doc);
        check(
            failures,
            "attack-w52-folder-rename-with-identical-decoy-folder-pairs-the-inode-match",
            is_clean_doc_repath(&app, doc, &fx.root.join("sub_r/x.rs").as_path()),
            format!("path={} conflict={:?}", i.path.display(), i.conflict),
        );
    }
    {
        let (fx, app, p) = sfixture("w52-modified-then-renamed");
        let a = write_text(&fx.root, "a.rs", "v1\n");
        let b = fx.root.join("b.rs");
        let doc = app.open_document(p, &a).expect("open a");
        std::fs::write(&a, "v2\n").unwrap();
        std::fs::rename(&a, &b).unwrap();
        inject(&app, p, FsEventKind::Modified, &a, None);
        let i = info_of(&app, doc);
        info(
            "observe-w52-rename-of-a-file-modified-in-the-same-gap",
            format!("path={} conflict={:?} same_inode_at_b={}", i.path.display(), i.conflict, seam::identity_at_path(&app, &b).is_some()),
        );
    }
}

fn bounded_100k(failures: &mut Vec<String>) {
    let fx = fixture("w52-100k");
    let started = Instant::now();
    write_text(&fx.root, ".gitignore", "big/\n");
    write_text(&fx.root, "big/a.rs", "fn a() {}\n");
    for i in 0..20 {
        write_text(&fx.root, &format!("big/d{i:02}.rs"), &format!("fn d{i}() {{}}\n"));
    }
    spawn_fill(&fx.root.join("big"), "f", 0, 100_000, "x\n");
    let entries = std::fs::read_dir(fx.root.join("big")).unwrap().count();
    info("w52-100k-fixture", format!("entries={entries} created_in={:?}", started.elapsed()));
    let app = sapp_new(&fx.storage);
    let p = app.open_project(&fx.root, TrustDecision::Untrusted).expect("open");
    let t_open = Instant::now();
    wait_install(&app, p);
    info("w52-100k-open", format!("open+install={:?}", t_open.elapsed()));
    let a = fx.root.join("big/a.rs");
    let b = fx.root.join("big/b.rs");
    let doc = app.open_document(p, &a).expect("open a");
    std::fs::rename(&a, &b).unwrap();
    let (events, took) = seam::timed_inject(&app, p, FsEventKind::Modified, &a, None, None);
    let i = info_of(&app, doc);
    info(
        "w52-100k-single-missing-doc",
        format!("inject_took={took:?} path={} conflict={:?} events={}", i.path.display(), i.conflict, events.iter().map(|e| format!("{e:?}")).collect::<Vec<_>>().len()),
    );
    let mut docs = Vec::new();
    for i in 0..20 {
        let path = fx.root.join(format!("big/d{i:02}.rs"));
        docs.push(app.open_document(p, &path).expect("open d"));
        std::fs::rename(&path, fx.root.join(format!("big/e{i:02}.rs"))).unwrap();
    }
    let t_multi = Instant::now();
    let mut total = Duration::ZERO;
    for d in &docs {
        let path = seam::doc_path(&app, *d).unwrap();
        let (_, took) = seam::timed_inject(&app, p, FsEventKind::Modified, &path, None, None);
        total += took;
    }
    let wall = t_multi.elapsed();
    info("w52-100k-20-missing-docs", format!("wall={wall:?} summed_inject={total:?} per_doc={:?}", total / 20));
    check(
        failures,
        "attack-w52-late-pair-bounded-on-100k-entry-directory",
        took <= Duration::from_millis(10) && total <= Duration::from_millis(200),
        format!("single={took:?} budget=10ms twenty_docs_summed={total:?} budget=200ms (pre-fix: read_dir+sort of the whole directory before the 1000-entry check, 222-279 ms per doc)"),
    );
    for d in &docs {
        let i = info_of(&app, *d);
        if i.conflict != ConflictView::DeletedOnDisk {
            check(failures, "attack-w52-100k-over-bound-stays-deleted", false, format!("doc {} conflict={:?}", i.path.display(), i.conflict));
        }
    }
    check(failures, "attack-w52-100k-over-bound-stays-deleted-on-disk", i.conflict == ConflictView::DeletedOnDisk, format!("conflict={:?}", i.conflict));

    let d1000 = fx.root.join("d1000");
    write_text(&d1000, "a.rs", "fn a() {}\n");
    spawn_fill(&d1000, "f", 0, 999, "x\n");
    let d1001 = fx.root.join("d1001");
    write_text(&d1001, "a.rs", "fn a() {}\n");
    spawn_fill(&d1001, "f", 0, 1000, "x\n");
    let a1000 = d1000.join("a.rs");
    let doc1000 = app.open_document(p, &a1000).expect("open a1000");
    std::fs::rename(&a1000, d1000.join("b.rs")).unwrap();
    let (_, t1000) = seam::timed_inject(&app, p, FsEventKind::Modified, &a1000, None, None);
    let a1001 = d1001.join("a.rs");
    let doc1001 = app.open_document(p, &a1001).expect("open a1001");
    std::fs::rename(&a1001, d1001.join("b.rs")).unwrap();
    let (_, t1001) = seam::timed_inject(&app, p, FsEventKind::Modified, &a1001, None, None);
    check(
        failures,
        "attack-w52-late-pair-bound-edge-1000-pairs-1001-does-not",
        is_clean_doc_repath(&app, doc1000, &d1000.join("b.rs")) && info_of(&app, doc1001).conflict == ConflictView::DeletedOnDisk,
        format!("t1000={t1000:?} t1001={t1001:?} d1000={} d1001={}", info_of(&app, doc1000).path.display(), info_of(&app, doc1001).path.display()),
    );
}

fn delete_file_vs_rename(failures: &mut Vec<String>) {
    {
        let (fx, app, p) = sfixture("w52-delete-api");
        let a = write_text(&fx.root, "a.rs", "same\n");
        let b = write_text(&fx.root, "b.rs", "same\n");
        let doc = app.open_document(p, &a).expect("open a");
        let del = app.delete_file(p, &a, DirtyPolicy::Discard).map_err(|e| e.code);
        inject(&app, p, FsEventKind::Modified, &a, None);
        inject(&app, p, FsEventKind::Removed, &a, Some(1));
        inject(&app, p, FsEventKind::Created, &b, Some(2));
        let _ = app.poll_events(Duration::ZERO);
        let docs = app.documents(p);
        let gone = app.document(doc).is_err();
        drop(app);
        let app2 = sapp_new(&fx.storage);
        let p2 = app2.open_project(&fx.root, TrustDecision::Untrusted).expect("reopen");
        let restored = app2.documents(p2);
        check(
            failures,
            "attack-w52-api-deleted-doc-is-not-resurrected-by-stale-replay-or-pairing",
            del.is_ok() && gone && docs.is_empty() && restored.is_empty() && b.exists(),
            format!("delete={del:?} gone={gone} docs={} restored={} b_exists={}", docs.len(), restored.len(), b.exists()),
        );
    }
    {
        let (fx, app, p) = sfixture("w52-delete-api-gap");
        let a = write_text(&fx.root, "a.rs", "same\n");
        let doc = app.open_document(p, &a).expect("open a");
        std::fs::rename(&a, fx.root.join("b.rs")).unwrap();
        let del = app.delete_file(p, &a, DirtyPolicy::Discard).map_err(|e| e.code);
        inject(&app, p, FsEventKind::Modified, &a, None);
        let docs = app.documents(p);
        info(
            "observe-w52-api-delete-of-a-file-already-renamed-in-the-gap",
            format!("delete={del:?} docs_after={} b_exists={}", docs.len(), fx.root.join("b.rs").exists()),
        );
        check(
            failures,
            "attack-w52-api-delete-after-gap-rename-leaves-no-doc",
            docs.iter().all(|d| d.path != a) && app.document(doc).is_err(),
            format!("docs={}", docs.len()),
        );
    }
    {
        let (fx, app, p) = sfixture("w52-delete-api-after-pair");
        let a = write_text(&fx.root, "a.rs", "same\n");
        let b = fx.root.join("b.rs");
        let doc = app.open_document(p, &a).expect("open a");
        std::fs::rename(&a, &b).unwrap();
        inject(&app, p, FsEventKind::Modified, &a, None);
        let paired = info_of(&app, doc).path == b;
        let del = app.delete_file(p, &b, DirtyPolicy::Discard).map_err(|e| e.code);
        inject(&app, p, FsEventKind::Created, &b, Some(3));
        inject(&app, p, FsEventKind::Modified, &a, None);
        let docs = app.documents(p);
        check(
            failures,
            "attack-w52-api-delete-after-late-pair-closes-the-repathed-doc",
            paired && del.is_ok() && docs.is_empty() && !b.exists(),
            format!("paired={paired} delete={del:?} docs={} b_exists={}", docs.len(), b.exists()),
        );
    }
}

fn cross_project(failures: &mut Vec<String>) {
    {
        let base = tmp_base().join(format!("w53-w52-xproj-{}-{}", std::process::id(), nanos()));
        let (r1, r2) = (base.join("p1"), base.join("p2"));
        let a1 = write_text(&r1, "a.rs", "same\n");
        let a2 = write_text(&r2, "a.rs", "same\n");
        let storage = base.join("storage");
        std::fs::create_dir_all(&storage).unwrap();
        let app = sapp_new(&storage);
        let p1 = app.open_project(&r1, TrustDecision::Untrusted).unwrap();
        let p2 = app.open_project(&r2, TrustDecision::Untrusted).unwrap();
        wait_install(&app, p1);
        wait_install(&app, p2);
        let d1 = app.open_document(p1, &a1).unwrap();
        let d2 = app.open_document(p2, &a2).unwrap();
        std::fs::rename(&a1, r1.join("b.rs")).unwrap();
        let c2 = write_text(&r2, "c.rs", "same\n");
        inject(&app, p2, FsEventKind::Created, &c2, Some(1));
        inject(&app, p2, FsEventKind::Modified, &a2, None);
        inject(&app, p1, FsEventKind::Modified, &a1, None);
        let (i1, i2) = (info_of(&app, d1), info_of(&app, d2));
        check(
            failures,
            "attack-w52-sibling-projects-each-doc-pairs-only-within-its-own-project",
            i1.path == r1.join("b.rs") && i1.project == p1 && i2.path == a2 && i2.project == p2 && i2.conflict == ConflictView::Clean,
            format!("d1={} d2={} d2_conflict={:?}", i1.path.display(), i2.path.display(), i2.conflict),
        );
    }
    {
        let base = tmp_base().join(format!("w53-w52-xproj-nested-{}-{}", std::process::id(), nanos()));
        let (r1, r2) = (base.join("outer"), base.join("outer/inner"));
        let a = write_text(&r2, "a.rs", "same\n");
        let storage = base.join("storage");
        std::fs::create_dir_all(&storage).unwrap();
        let app = sapp_new(&storage);
        let p1 = app.open_project(&r1, TrustDecision::Untrusted).unwrap();
        let p2 = app.open_project(&r2, TrustDecision::Untrusted).unwrap();
        wait_install(&app, p1);
        wait_install(&app, p2);
        let d1 = app.open_document(p1, &a).unwrap();
        let d2 = app.open_document(p2, &a).unwrap();
        std::fs::rename(&a, r2.join("b.rs")).unwrap();
        inject(&app, p1, FsEventKind::Modified, &a, None);
        inject(&app, p2, FsEventKind::Modified, &a, None);
        let (i1, i2) = (info_of(&app, d1), info_of(&app, d2));
        check(
            failures,
            "attack-w52-nested-projects-same-file-open-in-both-each-repaths-in-its-own-project",
            i1.path == r2.join("b.rs") && i1.project == p1 && i2.path == r2.join("b.rs") && i2.project == p2 && d1 != d2,
            format!("d1={} d2={} same_handle={}", i1.path.display(), i2.path.display(), d1 == d2),
        );
    }
    {
        let base = tmp_base().join(format!("w53-w52-root-rename-{}-{}", std::process::id(), nanos()));
        let (root, renamed) = (base.join("proj"), base.join("proj_r"));
        let x = write_text(&root, "x.rs", "fn x() {}\n");
        let storage = base.join("storage");
        std::fs::create_dir_all(&storage).unwrap();
        let app = sapp_new(&storage);
        let p = app.open_project(&root, TrustDecision::Untrusted).unwrap();
        wait_install(&app, p);
        let d = app.open_document(p, &x).unwrap();
        std::fs::rename(&root, &renamed).unwrap();
        inject(&app, p, FsEventKind::Modified, &x, None);
        let i = info_of(&app, d);
        let save = app.save_document(d).map(|r| r.bytes_written).map_err(|e| e.code);
        let rename = app.rename_file(p, &i.path, &base.join("y.rs")).map_err(|e| e.code);
        info(
            "observe-w52-project-root-renamed-reconcile-repaths-outside-the-root",
            format!("path={} conflict={:?} inside_root={} save={save:?} api_rename={rename:?}", i.path.display(), i.conflict, i.path.starts_with(&root)),
        );
        check(
            failures,
            "attack-w52-rename-of-the-project-root-does-not-repath-docs-outside-the-root",
            i.path.starts_with(&root),
            format!("path={} starts_with_root={}", i.path.display(), i.path.starts_with(&root)),
        );
    }
}

fn batch_semantics(failures: &mut Vec<String>) {
    let (fx, app, p) = sfixture("w52-batch");
    let mut n = 0u32;
    let mut case = |label: &str, dirty: bool, removed_batch: Option<u64>, created_batch: Option<u64>, expect_pair: bool| {
        n += 1;
        let a = write_text(&fx.root, &format!("b{n}.rs"), "same\n");
        let b = fx.root.join(format!("c{n}.rs"));
        let doc = app.open_document(p, &a).unwrap();
        if dirty {
            app.document_edited(doc, "same edited\n").unwrap();
        }
        std::fs::rename(&a, &b).unwrap();
        seam::inject(&app, p, FsEventKind::Removed, &a, None, removed_batch);
        seam::inject(&app, p, FsEventKind::Created, &b, None, created_batch);
        let i = info_of(&app, doc);
        let paired = i.path == b;
        let deleted_batch = seam::deleted_batch(&app, doc);
        check(
            failures,
            label,
            paired == expect_pair && (paired || i.conflict == ConflictView::DeletedOnDisk),
            format!("paired={paired} expected_pair={expect_pair} dirty={dirty} removed_batch={removed_batch:?} created_batch={created_batch:?} deleted_batch={deleted_batch:?} conflict={:?}", i.conflict),
        );
    };
    case("control-w52-same-batch-removed-created-pairs-dirty-doc", true, Some(7), Some(7), true);
    case("attack-w52-split-batches-do-not-pair-dirty-doc", true, Some(1), Some(2), false);
    case("control-w52-split-batches-pair-clean-doc", false, Some(1), Some(2), true);
    case("attack-w52-replay-created-after-batch-removed-does-not-pair-dirty-doc", true, Some(1), None, false);
    case("attack-w52-batch-created-after-replay-removed-does-not-pair-dirty-doc", true, None, Some(5), false);
}

fn real_watcher_reconcile(failures: &mut Vec<String>) {
    let fx = fixture("w52-real-reconcile");
    write_text(&fx.root, "a.rs", "v1\n");
    spawn_fill(&fx.root.join("many"), "m", 0, 3000, "fn m() {}\n");
    let app = sapp_new(&fx.storage);
    let a = fx.root.join("a.rs");
    let b = fx.root.join("b.rs");
    let p = app.open_project(&fx.root, TrustDecision::Untrusted).expect("open");
    let doc = app.open_document(p, &a).expect("open a");
    std::fs::rename(&a, &b).unwrap();
    let installed_at_rename = seam::watcher_installed(&app, p);
    let deadline = Instant::now() + Duration::from_secs(40);
    while Instant::now() < deadline {
        if app.poll_events(Duration::from_millis(50)).iter().any(|ev| matches!(ev, AppEvent::IndexReady { complete: true, .. })) {
            break;
        }
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut path = seam::doc_path(&app, doc);
    while Instant::now() < deadline && path.as_deref() != Some(b.as_path()) {
        let _ = app.poll_events(Duration::from_millis(50));
        path = seam::doc_path(&app, doc);
    }
    let i = info_of(&app, doc);
    check(
        failures,
        "real-watcher-w52-rename-at-open-reconciled-to-the-new-path",
        i.path == b && i.conflict == ConflictView::Clean,
        format!("installed_at_rename={installed_at_rename} path={} conflict={:?}", i.path.display(), i.conflict),
    );
}

fn clean_resync_failure_file_state(failures: &mut Vec<String>) {
    let (fx, app, p) = sfixture("w51-clean-reject-state");
    let path = write_text(&fx.root, "a.txt", "one\n");
    let fake = sapp::testing::ShadowFakeDocument::new(scode_proto::DocId::new(520), "one\n");
    let source: Arc<dyn DocumentSource> = Arc::new(fake.clone());
    struct Reject;
    impl scode_proto::DocumentSink for Reject {
        fn edit(&mut self, _batch: scode_proto::EditBatch) -> scode_proto::ScodeResult<()> {
            Err(scode_proto::ScodeError::new(scode_proto::ErrorCode::Conflict, "reject"))
        }
    }
    let sink: sapp::SharedSink = Arc::new(std::sync::Mutex::new(Reject));
    let doc = app.open_document_shared(p, &path, &sapp::OpenOpts::default(), source, sink).unwrap();
    std::fs::write(&path, "two\n").unwrap();
    let before = seam::file_state(&app, doc);
    let events = settle_seam(&app, 3);
    let after = seam::file_state(&app, doc);
    app.resolve_conflict(doc, ConflictResolution::KeepMine).unwrap();
    let saved = app.save_document(doc).map(|r| (r.overwrote_external, r.consented));
    let end = seam::file_state(&app, doc);
    check(
        failures,
        "attack-w51-refused-clean-reload-keeps-base-revision-behind-so-the-consented-save-reports-overwrite",
        saved == Ok((true, true)),
        format!("before={before} after_reject={after} saved={saved:?} disk={:?} after_save={end}", std::fs::read_to_string(&path).unwrap_or_default()),
    );
}

fn settle_seam(app: &sapp::App, secs: u64) -> Vec<AppEvent> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut all = Vec::new();
    while Instant::now() < deadline {
        all.extend(app.poll_events(Duration::from_millis(20)));
    }
    all
}

pub fn run_all(failures: &mut Vec<String>) {
    reconcile_basic(failures);
    reconcile_shared(failures);
    identical_files(failures);
    delete_file_vs_rename(failures);
    cross_project(failures);
    batch_semantics(failures);
    real_watcher_reconcile(failures);
    clean_resync_failure_file_state(failures);
    bounded_100k(failures);
}
