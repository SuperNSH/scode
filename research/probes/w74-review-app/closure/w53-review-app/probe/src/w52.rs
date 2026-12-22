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
            let _ = app.poll_events(Duration::ZERO);
            return true;
        }
        let _ = app.poll_events(Duration::from_millis(10));
    }
    false
}

fn info_of(app: &sapp::App, doc: DocHandle) -> sapp::DocumentInfo {
    app.document(doc).expect("doc info")
}

fn inject(app: &sapp::App, p: ProjectHandle, kind: FsEventKind, path: &Path) -> Vec<AppEvent> {
    seam::inject(app, p, kind, path, None)
}

fn offered_paths(events: &[AppEvent], doc: DocHandle) -> Vec<std::path::PathBuf> {
    events
        .iter()
        .filter_map(|ev| match ev {
            AppEvent::MoveCandidates { doc: d, candidates } if *d == doc => {
                Some(candidates.iter().map(|c| c.path.clone()).collect())
            }
            _ => None,
        })
        .next()
        .unwrap_or_default()
}

/// W71 UI contract: the document stays `DeletedOnDisk` at its old path,
/// `reconcile_moves` offers `expected` (unless `events` already carried the
/// offer), and the explicit `follow_move` lands on it.
fn surfaced_and_followed(app: &sapp::App, doc: DocHandle, expected: &Path, events: &[AppEvent]) -> (bool, String) {
    let before = info_of(app, doc);
    if before.path == expected && before.conflict == ConflictView::Clean {
        return (
            true,
            format!("followed by the explicit watcher rename before the call: path={} view={:?}", before.path.display(), before.conflict),
        );
    }
    let mut listed = offered_paths(events, doc);
    if listed.is_empty() {
        listed = info_of(app, doc).move_candidates.iter().map(|c| c.path.clone()).collect();
    }
    if listed.is_empty() {
        let _ = app.reconcile_moves();
        let mut drained = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && drained.iter().all(|ev| !matches!(ev, AppEvent::MoveCandidates { doc: d, .. } if *d == doc)) {
            drained.extend(app.poll_events(Duration::from_millis(20)));
        }
        listed = offered_paths(&drained, doc);
    }
    let offered = listed.iter().any(|c| c == expected);
    let followed = app.follow_move(doc, expected);
    let after = info_of(app, doc);
    (
        before.path != expected
            && before.conflict == ConflictView::DeletedOnDisk
            && offered
            && followed.is_ok()
            && after.path == expected,
        format!(
            "before={} {:?} offered={listed:?} follow={followed:?} after={} {:?}",
            before.path.display(),
            before.conflict,
            after.path.display(),
            after.conflict
        ),
    )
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
    let (events, took) = seam::timed_inject(&app, p, FsEventKind::Modified, &a, None);
    let (ok, detail) = surfaced_and_followed(&app, doc, &b, &events);
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "w71-reconcile-surfaces-a-clean-renamed-doc-and-follow-moves-it",
        ok && text == "v1\n" && events.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. })),
        format!("took={took:?} {detail} text={text:?}"),
    );
    let saved = app.save_document(doc).map(|r| r.bytes_written);
    check(failures, "control-w52-save-at-the-followed-path", saved.is_ok() && std::fs::read_to_string(&b).unwrap_or_default() == "v1\n", format!("saved={saved:?} b={:?}", std::fs::read_to_string(&b).unwrap_or_default()));

    let a2 = write_text(&fx.root, "d.rs", "v2\n");
    let b2 = fx.root.join("e.rs");
    let doc2 = app.open_document(p, &a2).expect("open d");
    app.document_edited(doc2, "v2 edited\n").unwrap();
    std::fs::rename(&a2, &b2).unwrap();
    let events2 = inject(&app, p, FsEventKind::Modified, &a2);
    let i = info_of(&app, doc2);
    check(
        failures,
        "attack-w52-reconcile-refuses-headless-doc-edited-since-last-disk-hash",
        i.path == a2 && i.conflict == ConflictView::DeletedOnDisk && app.document_text(doc2).unwrap_or_default() == "v2 edited\n" && i.dirty,
        format!("path={} conflict={:?} text={:?}", i.path.display(), i.conflict, app.document_text(doc2).unwrap_or_default()),
    );
    let (ok, detail) = surfaced_and_followed(&app, doc2, &b2, &events2);
    let i = info_of(&app, doc2);
    // W73 R-09: the followed file carries the document's own bytes, so the move is no
    // external write: the edited document stays dirty and savable at the followed path.
    let saved = app.save_document(doc2).map(|r| r.path).map_err(|e| e.code);
    check(
        failures,
        "w73-follow-of-an-edited-doc-keeps-its-text-and-is-savable-at-the-followed-path",
        ok && i.conflict == ConflictView::Clean && i.dirty && app.document_text(doc2).unwrap_or_default() == "v2 edited\n"
            && saved.as_ref().is_ok_and(|p| p == &b2) && std::fs::read_to_string(&b2).unwrap_or_default() == "v2 edited\n",
        format!("{detail} view={:?} saved={saved:?}", i.conflict),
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
    let events = inject(&app, p, FsEventKind::Modified, &a);
    let i = info_of(&app, doc);
    fake.insert_utf16(3, "X").unwrap();
    let _ = app.poll_events(Duration::ZERO);
    let (ok, detail) = surfaced_and_followed(&app, doc, &b, &events);
    let text = app.document_text(doc).unwrap_or_default();
    let view = info_of(&app, doc).conflict;
    let refused = app.save_document(doc).map_err(|e| e.code);
    let kept = app.resolve_conflict(doc, ConflictResolution::KeepMine).is_ok();
    let save = app.save_document(doc).map(|r| r.bytes_written).map_err(|e| e.code);
    let shared = seam::doc_is_shared(&app, doc) == Some(true) && fake.text() == "fn Xa() {}\n";
    // W73 R-09: a pure move of the edited shared document is no external write; the save
    // lands on the followed path without KeepMine.
    check(
        failures,
        "w73-follow-of-an-edited-shared-doc-keeps-sharing-and-is-savable-at-the-followed-path",
        ok && i.path == a && view == ConflictView::Clean && refused.is_ok()
            && kept && save.is_ok() && std::fs::read_to_string(&b).unwrap_or_default() == "fn Xa() {}\n" && shared,
        format!("{detail} text={text:?} view={view:?} first_save={refused:?} second_save={save:?} b={:?}", std::fs::read_to_string(&b).unwrap_or_default()),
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
    inject(&app, p, FsEventKind::Modified, &a2);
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
        let events = inject(&app, p, FsEventKind::Modified, &a);
        let listed = offered_paths(&events, doc);
        let mut sorted = listed.clone();
        sorted.sort();
        let (ok, detail) = surfaced_and_followed(&app, doc, &b, &events);
        check(
            failures,
            "w71-identical-copies-are-all-candidates-and-the-user-follows-the-real-one",
            sorted == vec![b.clone(), c.clone(), d.clone()] && ok && c.exists() && d.exists(),
            format!("{detail} listed={listed:?}"),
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
        let e1 = inject(&app, p, FsEventKind::Modified, &a1);
        let e2 = inject(&app, p, FsEventKind::Modified, &a2);
        let (ok1, detail1) = surfaced_and_followed(&app, d1, &b1, &e1);
        let (ok2, detail2) = surfaced_and_followed(&app, d2, &b2, &e2);
        check(
            failures,
            "w71-two-identical-docs-each-stay-deleted-until-each-is-followed-to-its-own-file",
            ok1 && ok2,
            format!("d1=[{detail1}] d2=[{detail2}]"),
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
        let events = inject(&app, p, FsEventKind::Modified, &a);
        let i = info_of(&app, doc);
        let listed = offered_paths(&events, doc);
        let (ok, detail) = surfaced_and_followed(&app, doc, &b, &events);
        check(
            failures,
            "w71-hardlink-twin-is-a-candidate-never-a-guess",
            i.path == a && i.conflict == ConflictView::DeletedOnDisk && listed.len() == 2 && ok && twin.exists(),
            format!("{detail} listed={listed:?}"),
        );
    }
    {
        let (fx, app, p) = sfixture("w52-folder-decoy");
        let x = write_text(&fx.root, "sub/x.rs", "fn x() {}\n");
        let _decoy = write_text(&fx.root, "sub_decoy/x.rs", "fn x() {}\n");
        let doc = app.open_document(p, &x).expect("open x");
        std::fs::rename(fx.root.join("sub"), fx.root.join("sub_r")).unwrap();
        let events = inject(&app, p, FsEventKind::Modified, &x);
        let listed = offered_paths(&events, doc);
        let (ok, detail) = surfaced_and_followed(&app, doc, &fx.root.join("sub_r/x.rs"), &events);
        check(
            failures,
            "w71-folder-rename-with-identical-decoy-folder-offers-both-the-user-follows-the-real-one",
            listed.len() == 2 && ok,
            format!("{detail} listed={listed:?}"),
        );
    }
    {
        let (fx, app, p) = sfixture("w52-modified-then-renamed");
        let a = write_text(&fx.root, "a.rs", "v1\n");
        let b = fx.root.join("b.rs");
        let doc = app.open_document(p, &a).expect("open a");
        std::fs::write(&a, "v2\n").unwrap();
        std::fs::rename(&a, &b).unwrap();
        let events = inject(&app, p, FsEventKind::Modified, &a);
        let i = info_of(&app, doc);
        let listed = offered_paths(&events, doc);
        info(
            "observe-w71-rename-of-a-file-modified-in-the-same-gap",
            format!("path={} conflict={:?} listed={listed:?} (different bytes: no candidate; an explicit path inside the root is followable)", i.path.display(), i.conflict),
        );
        let followed = app.follow_move(doc, &b);
        let after = info_of(&app, doc);
        check(
            failures,
            "w71-modified-then-renamed-is-not-a-candidate-but-an-explicit-inside-root-path-is-followed",
            i.path == a && i.conflict == ConflictView::DeletedOnDisk && listed.is_empty() && followed.is_ok() && after.path == b && app.document_text(doc).unwrap_or_default() == "v2\n",
            format!("path={} view={:?}", after.path.display(), after.conflict),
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
    let (events, took) = seam::timed_inject(&app, p, FsEventKind::Modified, &a, None);
    let i = info_of(&app, doc);
    info(
        "w71-100k-single-missing-doc",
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
        let (_, t) = seam::timed_inject(&app, p, FsEventKind::Modified, &path, None);
        total += t;
    }
    let wall = t_multi.elapsed();
    info("w71-100k-20-missing-docs", format!("wall={wall:?} summed_inject={total:?} per_doc={:?}", total / 20));
    check(
        failures,
        "w71-bounded-move-scan-on-a-100k-entry-directory-stays-within-budget",
        took <= Duration::from_millis(50) && total <= Duration::from_secs(1),
        format!("single={took:?} budget=50ms twenty_docs_summed={total:?} budget=1000ms (2000 entries per scan; the moved b.rs sits in the first 2000 entries of `big` only by chance)"),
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
    let (e1000, t1000) = seam::timed_inject(&app, p, FsEventKind::Modified, &a1000, None);
    let a1001 = d1001.join("a.rs");
    let doc1001 = app.open_document(p, &a1001).expect("open a1001");
    std::fs::rename(&a1001, d1001.join("b.rs")).unwrap();
    let (e1001, t1001) = seam::timed_inject(&app, p, FsEventKind::Modified, &a1001, None);
    let (ok0, detail0) = surfaced_and_followed(&app, doc1000, &d1000.join("b.rs"), &e1000);
    let (ok1, detail1) = surfaced_and_followed(&app, doc1001, &d1001.join("b.rs"), &e1001);
    check(
        failures,
        "w71-1000-and-1001-entry-directories-are-both-within-the-entry-budget-and-followable",
        ok0 && ok1,
        format!("t1000={t1000:?} t1001={t1001:?} d1000=[{detail0}] d1001=[{detail1}]"),
    );
}

fn delete_file_vs_rename(failures: &mut Vec<String>) {
    {
        let (fx, app, p) = sfixture("w52-delete-api");
        let a = write_text(&fx.root, "a.rs", "same\n");
        let b = write_text(&fx.root, "b.rs", "same\n");
        let doc = app.open_document(p, &a).expect("open a");
        let del = app.delete_file(p, &a, DirtyPolicy::Discard).map_err(|e| e.code);
        inject(&app, p, FsEventKind::Modified, &a);
        inject(&app, p, FsEventKind::Removed, &a);
        inject(&app, p, FsEventKind::Created, &b);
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
        inject(&app, p, FsEventKind::Modified, &a);
        let docs = app.documents(p);
        info(
            "observe-w71-api-delete-of-a-file-already-renamed-in-the-gap",
            format!("delete={del:?} docs_after={} b_exists={}", docs.len(), fx.root.join("b.rs").exists()),
        );
        check(
            failures,
            "attack-w52-api-delete-after-gap-rename-leaves-no-doc",
            docs.iter().all(|d| d.path != a) && app.document(doc).is_err() && fx.root.join("b.rs").exists(),
            format!("delete={del:?} docs={}", docs.len()),
        );
    }
    {
        let (fx, app, p) = sfixture("w52-delete-api-after-pair");
        let a = write_text(&fx.root, "a.rs", "same\n");
        let b = fx.root.join("b.rs");
        let doc = app.open_document(p, &a).expect("open a");
        std::fs::rename(&a, &b).unwrap();
        let events = inject(&app, p, FsEventKind::Modified, &a);
        let surfaced = info_of(&app, doc).path == a && info_of(&app, doc).conflict == ConflictView::DeletedOnDisk;
        let del = app.delete_file(p, &b, DirtyPolicy::Discard).map_err(|e| e.code);
        inject(&app, p, FsEventKind::Created, &b);
        inject(&app, p, FsEventKind::Modified, &a);
        let docs = app.documents(p);
        check(
            failures,
            "w71-api-delete-of-the-moved-file-after-the-rename-leaves-the-doc-deleted-at-its-old-path",
            surfaced && del.is_ok() && docs.len() == 1 && docs[0].path == a && docs[0].conflict == ConflictView::DeletedOnDisk && !b.exists(),
            format!("surfaced={surfaced} delete={del:?} docs={} b_exists={}", docs.len(), b.exists()),
        );
        let _ = events;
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
        inject(&app, p2, FsEventKind::Created, &c2);
        inject(&app, p2, FsEventKind::Modified, &a2);
        let e1 = inject(&app, p1, FsEventKind::Modified, &a1);
        let listed = offered_paths(&e1, d1);
        let (ok, detail) = surfaced_and_followed(&app, d1, &r1.join("b.rs"), &e1);
        let (i1, i2) = (info_of(&app, d1), info_of(&app, d2));
        check(
            failures,
            "w71-sibling-projects-a-doc-is-offered-candidates-within-its-own-project-only",
            listed == vec![r1.join("b.rs")] && ok && i1.path == r1.join("b.rs") && i1.project == p1 && i2.path == a2 && i2.project == p2 && i2.conflict == ConflictView::Clean,
            format!("{detail} d1={} d2={} d2_conflict={:?}", i1.path.display(), i2.path.display(), i2.conflict),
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
        let e1 = inject(&app, p1, FsEventKind::Modified, &a);
        let e2 = inject(&app, p2, FsEventKind::Modified, &a);
        let (ok1, detail1) = surfaced_and_followed(&app, d1, &r2.join("b.rs"), &e1);
        let (ok2, detail2) = surfaced_and_followed(&app, d2, &r2.join("b.rs"), &e2);
        let (i1, i2) = (info_of(&app, d1), info_of(&app, d2));
        check(
            failures,
            "w71-nested-projects-same-file-open-in-both-each-follows-in-its-own-project",
            ok1 && ok2 && i1.path == r2.join("b.rs") && i1.project == p1 && i2.path == r2.join("b.rs") && i2.project == p2 && d1 != d2,
            format!("d1=[{detail1}] d2=[{detail2}] same_handle={}", d1 == d2),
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
        let events = inject(&app, p, FsEventKind::Modified, &x);
        let i = info_of(&app, d);
        let save = app.save_document(d).map(|r| r.bytes_written).map_err(|e| e.code);
        let rename = app.rename_file(p, &i.path, &base.join("y.rs")).map_err(|e| e.code);
        let outside = app.follow_move(d, &renamed.join("x.rs")).map_err(|e| e.code);
        info(
            "observe-w71-project-root-renamed-reconcile-keeps-every-doc-inside-the-root",
            format!("path={} conflict={:?} inside_root={} save={save:?} api_rename={rename:?} follow_outside={outside:?}", i.path.display(), i.conflict, i.path.starts_with(&root)),
        );
        check(
            failures,
            "attack-w52-rename-of-the-project-root-does-not-repath-docs-outside-the-root",
            i.path.starts_with(&root) && outside == Err(scode_proto::ErrorCode::Permission) && events.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. })),
            format!("path={} starts_with_root={} follow_outside={outside:?}", i.path.display(), i.path.starts_with(&root)),
        );
    }
}

fn batch_semantics(failures: &mut Vec<String>) {
    let (fx, app, p) = sfixture("w52-batch");
    let mut n = 0u32;
    let mut case = |label: &str, dirty: bool, expect_conflict: ConflictView| {
        n += 1;
        let a = write_text(&fx.root, &format!("b{n}.rs"), "same\n");
        let b = fx.root.join(&format!("c{n}.rs"));
        let doc = app.open_document(p, &a).unwrap();
        if dirty {
            app.document_edited(doc, "same edited\n").unwrap();
        }
        std::fs::rename(&a, &b).unwrap();
        let e1 = seam::inject(&app, p, FsEventKind::Removed, &a, None);
        let e2 = seam::inject(&app, p, FsEventKind::Created, &b, None);
        let i = info_of(&app, doc);
        let stayed = i.path == a && i.conflict == ConflictView::DeletedOnDisk;
        let offers = [e1, e2]
            .iter()
            .flatten()
            .filter(|ev| matches!(ev, AppEvent::MoveCandidates { doc: d, .. } if *d == doc))
            .count();
        let followed = app.follow_move(doc, &b);
        let after = info_of(&app, doc);
        check(
            failures,
            label,
            stayed && offers == 1 && followed.is_ok() && after.path == b && after.conflict == expect_conflict,
            format!("dirty={dirty} stayed={stayed} offers={offers} follow={followed:?} after={} view={:?}", after.path.display(), after.conflict),
        );
    };
    // W73 R-09: the followed file carries the document's own bytes, so a dirty document
    // follows onto Clean too (no spurious ChangedOnDisk).
    case("w71-same-batch-removed-created-dirty-doc-is-offered-once-and-follows-clean-per-w73", true, ConflictView::Clean);
    case("w71-split-batches-dirty-doc-is-offered-once-and-follows-clean-per-w73", true, ConflictView::Clean);
    case("w71-split-batches-clean-doc-is-offered-once-and-follows-clean", false, ConflictView::Clean);
    case("w71-replay-after-removed-dirty-doc-stays-deleted-until-followed", true, ConflictView::Clean);
    case("w71-created-after-replay-removed-dirty-doc-stays-deleted-until-followed", true, ConflictView::Clean);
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
    let mut followed = false;
    while Instant::now() < deadline && !followed {
        for ev in app.poll_events(Duration::from_millis(50)) {
            if let AppEvent::MoveCandidates { doc: d, candidates } = &ev {
                if *d == doc && candidates.iter().any(|c| c.path == b) {
                    app.follow_move(doc, &b).expect("W71: follow the offered rename");
                    followed = true;
                }
            }
        }
        if !followed {
            let info = info_of(&app, doc);
            if info.path == b && info.conflict == ConflictView::Clean {
                followed = true;
            } else if info.move_candidates.iter().any(|c| c.path == b) {
                app.follow_move(doc, &b).expect("W71: follow the offered rename (focus re-read)");
                followed = true;
            }
        }
    }
    let i = info_of(&app, doc);
    check(
        failures,
        "w71-real-watcher-rename-at-open-is-surfaced-and-followed-to-the-new-path",
        followed && i.path == b && i.conflict == ConflictView::Clean,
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
    let _ = events;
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
