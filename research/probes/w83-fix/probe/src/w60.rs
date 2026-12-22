use super::*;
use scode_workspace::{FsEventKind, WatchEvent, Watcher};

const SHAPES: [&str; 11] = [
    "tilde", "orig", "bak", "hash", "swp", "swo", "swx", "emacs", "ts", "ts_orig", "ts_us",
];

fn backup_dest(src: &str, shape: &str) -> String {
    match shape {
        "tilde" => format!("{src}~"),
        "orig" => format!("{src}.orig"),
        "bak" => format!("{src}.bak"),
        "hash" => format!("#{src}#"),
        "swp" => format!(".{src}.swp"),
        "swo" => format!(".{src}.swo"),
        "swx" => format!(".{src}.swx"),
        "emacs" => format!("{src}.~1~"),
        "ts" => format!("{src}.20261216-120000"),
        "ts_orig" => format!("{src}.orig.20261216-120000"),
        "ts_us" => format!("{src}-20261216"),
        _ => unreachable!("shape {shape}"),
    }
}

fn wait_settled(app: &App, p: ProjectHandle) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if seam::watcher_installed(app, p) {
            let _ = settle_ms(app, 120);
            return true;
        }
        let _ = app.poll_events(Duration::from_millis(20));
    }
    false
}

fn settled_project(label: &str, files: &[(String, String)]) -> (Fx, App, ProjectHandle) {
    let fx = fixture(label);
    for (rel, text) in files {
        write_text(&fx.root, rel, text);
    }
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    wait_settled(&app, p);
    (fx, app, p)
}

fn settled_docs(
    label: &str,
    files: &[(String, String)],
    dirty: &[bool],
) -> (Fx, App, ProjectHandle, Vec<DocHandle>) {
    let (fx, app, p) = settled_project(label, files);
    let mut docs = Vec::new();
    for (i, (rel, _)) in files.iter().enumerate() {
        let path = fx.root.join(rel);
        let doc = app.open_document(p, &path).expect("open doc");
        if dirty.get(i).copied().unwrap_or(false) {
            app.document_edited(doc, &format!("USER EDITS {i}\n")).unwrap();
        }
        docs.push(doc);
    }
    (fx, app, p, docs)
}

fn inject(app: &App, p: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>, batch: u64) -> Vec<AppEvent> {
    let _ = batch;
    seam::inject(app, p, kind, path, old)
}

fn wait_watcher(app: &App, p: ProjectHandle) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if seam::watcher_installed(app, p) {
            return true;
        }
        let _ = app.poll_events(Duration::from_millis(20));
    }
    false
}

struct TSource {
    fake: sapp::testing::ShadowFakeDocument,
    calls: Arc<AtomicUsize>,
    fires: Vec<(usize, char)>,
    fired: Arc<AtomicUsize>,
}

impl DocumentSource for TSource {
    fn id(&self) -> u64 { self.fake.id() }
    fn revision(&self) -> Revision {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        for (idx, ch) in &self.fires {
            if *idx == n {
                let text = self.fake.text();
                let at = u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX);
                let _ = self.fake.insert_utf16(at, &ch.to_string());
                self.fired.fetch_add(1, Ordering::SeqCst);
            }
        }
        self.fake.revision()
    }
    fn snapshot(&self) -> TextSnapshot { self.fake.snapshot() }
    fn subscribe(&self, callback: Box<dyn Fn(&EditBatch) + Send + Sync>) -> Subscription {
        self.fake.subscribe(callback)
    }
    fn is_dirty(&self) -> bool { self.fake.is_dirty() }
    fn saved_revision(&self) -> Revision { self.fake.saved_revision() }
    fn note_saved(&self, rev: Revision) { self.fake.note_saved(rev) }
}

fn trigger_pair_w60(
    doc_id: u32,
    text: &str,
    fires: Vec<(usize, char)>,
) -> (
    sapp::testing::ShadowFakeDocument,
    Arc<TSource>,
    SharedSink,
    Arc<AtomicUsize>,
) {
    let fake = sapp::testing::ShadowFakeDocument::new(DocId::new(doc_id), text);
    let calls = Arc::new(AtomicUsize::new(0));
    let fired = Arc::new(AtomicUsize::new(0));
    let source = Arc::new(TSource {
        fake: fake.clone(),
        calls,
        fires,
        fired: fired.clone(),
    });
    let sink: SharedSink = Arc::new(Mutex::new(fake.clone()));
    (fake, source, sink, fired)
}

#[derive(Debug)]
struct CaseBad(String);

fn check_backup_case(
    app: &App,
    doc: DocHandle,
    expect_path: &Path,
    backup: &Path,
    old_text: &str,
    backup_expected: &str,
    new_text: &str,
    dirty: bool,
    phase: &str,
) -> Option<String> {
    let i = app.document(doc).ok()?;
    let text = app.document_text(doc).unwrap_or_default();
    let backup_text = disk_text(backup);
    let save = app.save_document(doc).map_err(|e| e.code);
    let bad = match phase {
        "mid" => {
            i.path != expect_path
                || i.conflict != ConflictView::DeletedOnDisk
                || i.dirty != dirty
                || text != old_text
                || backup_text != backup_expected
                || save != Err(ErrorCode::Conflict)
        }
        "final" => {
            if dirty {
                i.path != expect_path
                    || i.conflict != ConflictView::ChangedOnDisk
                    || !i.dirty
                    || text != old_text
                    || disk_text(expect_path) != new_text
                    || backup_text != backup_expected
                    || save != Err(ErrorCode::Conflict)
            } else {
                i.path != expect_path
                    || i.conflict != ConflictView::Clean
                    || i.dirty
                    || text != new_text
                    || disk_text(expect_path) != new_text
                    || backup_text != old_text
            }
        }
        _ => unreachable!(),
    };
    bad.then(|| {
        format!(
            "path={} view={:?} dirty={} text={text:?} disk={:?} backup={:?} save={save:?}",
            i.path.file_name().unwrap_or_default().to_string_lossy(),
            i.conflict,
            i.dirty,
            disk_text(expect_path),
            backup_text
        )
    })
}

fn exact_renamed_backup_matrix(failures: &mut Vec<String>) {
    // source already rewritten, backup Renamed processed before source events
    let n = SHAPES.len() * 2;
    let mut files = Vec::new();
    let mut dirty_flags = Vec::new();
    let mut srcs = Vec::new();
    let mut backups = Vec::new();
    let mut old_texts = Vec::new();
    let mut new_texts = Vec::new();
    for (si, shape) in SHAPES.iter().enumerate() {
        for d in [false, true] {
            let idx = si * 2 + usize::from(d);
            let name = format!("f{idx}.txt");
            let old = format!("v{idx}\n");
            let user = format!("USER EDITS {idx}\n");
            files.push((name.clone(), old.clone()));
            dirty_flags.push(d);
            srcs.push(name.clone());
            backups.push(backup_dest(&name, shape));
            old_texts.push(if d { user } else { old.clone() });
            new_texts.push(format!("EXTERNAL {idx}\n"));
        }
    }
    let (fx, app, p, docs) = settled_docs("w60-exact-rewrite-before", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
        std::fs::write(&src, &new_texts[i]).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Renamed, &bak, Some(&src), 1);
        inject(&app, p, FsEventKind::Created, &src, None, 1);
        inject(&app, p, FsEventKind::Modified, &src, None, 1);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-exact-renamed-backup-shapes-source-rewritten-before-backup-event",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );
    // dirty KeepMine saves the real source and leaves every backup untouched
    let mut bad_keep = Vec::new();
    for i in 0..n {
        if !dirty_flags[i] { continue; }
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        let kept = app.resolve_conflict(docs[i], ConflictResolution::KeepMine).is_ok();
        let saved = app.save_document(docs[i]).map(|r| r.path).map_err(|e| e.code);
        let info = app.document(docs[i]).unwrap();
        if !kept || saved.as_ref().map(|q| q == &src) != Ok(true) || info.path != src || info.dirty || disk_text(&src) != old_texts[i] || disk_text(&bak) != files[i].1 {
            bad_keep.push(format!("{}/dirty=true path={} view={:?} dirty={} kept={kept} saved={saved:?} real={:?} backup={:?}", SHAPES[i / 2], info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict, info.dirty, disk_text(&src), disk_text(&bak)));
        }
    }
    check(failures, "w60-backup-dirty-keepmine-saves-source-leaves-backup-all-shapes", bad_keep.is_empty(), format!("failures={bad_keep:?}"));

    // source absent when Renamed processed, rewrite in following batch
    let (fx, app, p, docs) = settled_docs("w60-exact-absent", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Renamed, &bak, Some(&src), 1);
    }
    let mut bad_mid = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "mid") {
            bad_mid.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-exact-renamed-backup-shapes-source-absent-stays-deleted-at-source",
        bad_mid.is_empty(),
        format!("failures={bad_mid:?}"),
    );
    for i in 0..n {
        std::fs::write(fx.root.join(&srcs[i]), &new_texts[i]).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        inject(&app, p, FsEventKind::Created, &src, None, 2);
        inject(&app, p, FsEventKind::Modified, &src, None, 2);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-exact-renamed-backup-shapes-source-rewritten-after-backup-event",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );

    // rewrite-first event order in the same batch (events reversed)
    let (fx, app, p, docs) = settled_docs("w60-exact-rewrite-first", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
        std::fs::write(&src, &new_texts[i]).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Created, &src, None, 1);
        inject(&app, p, FsEventKind::Modified, &src, None, 1);
        inject(&app, p, FsEventKind::Renamed, &bak, Some(&src), 1);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-exact-renamed-backup-shapes-rewrite-event-before-backup-event",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );
}

fn unpaired_same_batch_backup_matrix(failures: &mut Vec<String>) {
    let n = SHAPES.len() * 2;
    let mut files = Vec::new();
    let mut dirty_flags = Vec::new();
    let mut srcs = Vec::new();
    let mut backups = Vec::new();
    let mut old_texts = Vec::new();
    let mut new_texts = Vec::new();
    for (si, shape) in SHAPES.iter().enumerate() {
        for d in [false, true] {
            let idx = si * 2 + usize::from(d);
            let name = format!("u{idx}.txt");
            let old = format!("old{idx}\n");
            let user = format!("USER EDITS {idx}\n");
            files.push((name.clone(), old.clone()));
            dirty_flags.push(d);
            srcs.push(name.clone());
            backups.push(backup_dest(&name, shape));
            old_texts.push(if d { user } else { old.clone() });
            new_texts.push(format!("NEW {idx}\n"));
        }
    }
    // source rewritten before batch, backup event after Removed
    let (fx, app, p, docs) = settled_docs("w60-unpaired-same-rewrite", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
        std::fs::write(&src, &new_texts[i]).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Removed, &src, None, 1);
        inject(&app, p, FsEventKind::Created, &bak, None, 1);
        inject(&app, p, FsEventKind::Created, &src, None, 1);
        inject(&app, p, FsEventKind::Modified, &src, None, 1);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-unpaired-same-batch-backup-shapes-source-rewritten-before-events",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );

    // source absent during Removed+Created(backup), then rewritten in a following batch
    let (fx, app, p, docs) = settled_docs("w60-unpaired-same-absent", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Removed, &src, None, 1);
        inject(&app, p, FsEventKind::Created, &bak, None, 1);
    }
    let mut bad_mid = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "mid") {
            bad_mid.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-unpaired-same-batch-backup-shapes-source-absent-stays-deleted-at-source",
        bad_mid.is_empty(),
        format!("failures={bad_mid:?}"),
    );
    for i in 0..n {
        std::fs::write(fx.root.join(&srcs[i]), &new_texts[i]).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        inject(&app, p, FsEventKind::Created, &src, None, 2);
        inject(&app, p, FsEventKind::Modified, &src, None, 2);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-unpaired-same-batch-backup-shapes-source-rewritten-after-events",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );

    // backup Created event before Removed(source), source absent then rewritten
    let (fx, app, p, docs) = settled_docs("w60-unpaired-same-createdfirst", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Created, &bak, None, 1);
        inject(&app, p, FsEventKind::Removed, &src, None, 1);
    }
    let mut bad_mid = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "mid") {
            bad_mid.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-unpaired-same-batch-backup-created-before-removed-stays-deleted-at-source",
        bad_mid.is_empty(),
        format!("failures={bad_mid:?}"),
    );
    for i in 0..n {
        std::fs::write(fx.root.join(&srcs[i]), &new_texts[i]).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        inject(&app, p, FsEventKind::Created, &src, None, 2);
        inject(&app, p, FsEventKind::Modified, &src, None, 2);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-unpaired-same-batch-backup-created-before-removed-then-source-rewrite",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );
}

fn unpaired_cross_batch_backup_matrix(failures: &mut Vec<String>) {
    let n = SHAPES.len() * 2;
    let mut files = Vec::new();
    let mut dirty_flags = Vec::new();
    let mut srcs = Vec::new();
    let mut backups = Vec::new();
    let mut old_texts = Vec::new();
    let mut new_texts = Vec::new();
    for (si, shape) in SHAPES.iter().enumerate() {
        for d in [false, true] {
            let idx = si * 2 + usize::from(d);
            let name = format!("c{idx}.txt");
            let old = format!("cold{idx}\n");
            let user = format!("USER EDITS {idx}\n");
            files.push((name.clone(), old.clone()));
            dirty_flags.push(d);
            srcs.push(name.clone());
            backups.push(backup_dest(&name, shape));
            old_texts.push(if d { user } else { old.clone() });
            new_texts.push(format!("CNEW {idx}\n"));
        }
    }
    // reset removed batch1, backup Created batch2, source rewrite batch3
    let (fx, app, p, docs) = settled_docs("w60-cross-removed-backup", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        inject(&app, p, FsEventKind::Removed, &src, None, 1);
    }
    for i in 0..n {
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Created, &bak, None, 2);
    }
    let mut bad_mid = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "mid") {
            bad_mid.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-unpaired-cross-batch-backup-shapes-stay-deleted-at-source",
        bad_mid.is_empty(),
        format!("failures={bad_mid:?}"),
    );
    for i in 0..n {
        std::fs::write(fx.root.join(&srcs[i]), &new_texts[i]).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        inject(&app, p, FsEventKind::Created, &src, None, 3);
        inject(&app, p, FsEventKind::Modified, &src, None, 3);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-unpaired-cross-batch-backup-shapes-source-rewritten-after",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );

    // backup Created batch1 before Removed batch2; source absent then rewritten batch3
    let (fx, app, p, docs) = settled_docs("w60-cross-backup-removed", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Created, &bak, None, 1);
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        inject(&app, p, FsEventKind::Removed, &src, None, 2);
    }
    let mut bad_mid = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "mid") {
            bad_mid.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-unpaired-cross-batch-backup-created-before-removed-stays-deleted-at-source",
        bad_mid.is_empty(),
        format!("failures={bad_mid:?}"),
    );
    for i in 0..n {
        std::fs::write(fx.root.join(&srcs[i]), &new_texts[i]).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        inject(&app, p, FsEventKind::Created, &src, None, 3);
        inject(&app, p, FsEventKind::Modified, &src, None, 3);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-unpaired-cross-batch-backup-created-before-removed-then-source-rewrite",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );

    // source rewritten before any event; backup event in a later batch
    let (fx, app, p, docs) = settled_docs("w60-cross-rewrite-first", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
        std::fs::write(&src, &new_texts[i]).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        inject(&app, p, FsEventKind::Removed, &src, None, 1);
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        inject(&app, p, FsEventKind::Created, &src, None, 2);
        inject(&app, p, FsEventKind::Modified, &src, None, 2);
    }
    for i in 0..n {
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Created, &bak, None, 3);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-unpaired-cross-batch-backup-shapes-source-rewrite-events-before-backup-event",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );
}

fn find_late_pair_backup_matrix(failures: &mut Vec<String>) {
    let n = SHAPES.len() * 2;
    let mut files = Vec::new();
    let mut dirty_flags = Vec::new();
    let mut srcs = Vec::new();
    let mut backups = Vec::new();
    let mut old_texts = Vec::new();
    let mut new_texts = Vec::new();
    for (si, shape) in SHAPES.iter().enumerate() {
        for d in [false, true] {
            let idx = si * 2 + usize::from(d);
            let name = format!("l{idx}.txt");
            let old = format!("late{idx}\n");
            let user = format!("USER EDITS {idx}\n");
            files.push((name.clone(), old.clone()));
            dirty_flags.push(d);
            srcs.push(name.clone());
            backups.push(backup_dest(&name, shape));
            old_texts.push(if d { user } else { old.clone() });
            new_texts.push(format!("LNEW {idx}\n"));
        }
    }
    let (fx, app, p, docs) = settled_docs("w60-late-pair", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        inject(&app, p, FsEventKind::Modified, &src, None, 1);
    }
    let mut bad_mid = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "mid") {
            bad_mid.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-find-late-pair-backup-shapes-skipped-clean-and-dirty",
        bad_mid.is_empty(),
        format!("failures={bad_mid:?}"),
    );
    for i in 0..n {
        std::fs::write(fx.root.join(&srcs[i]), &new_texts[i]).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        inject(&app, p, FsEventKind::Created, &src, None, 2);
        inject(&app, p, FsEventKind::Modified, &src, None, 2);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&srcs[i]);
        let bak = fx.root.join(&backups[i]);
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &old_texts[i], &files[i].1, &new_texts[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-find-late-pair-backup-shapes-source-rewritten-after",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );
}

fn dir_pairing_backup_matrix(failures: &mut Vec<String>) {
    let n = SHAPES.len() * 2;
    let mut files = Vec::new();
    let mut dirty_flags = Vec::new();
    let mut dirs = Vec::new();
    let mut bdirs = Vec::new();
    let mut olds = Vec::new();
    let mut users = Vec::new();
    let mut news = Vec::new();
    for (si, shape) in SHAPES.iter().enumerate() {
        for d in [false, true] {
            let idx = si * 2 + usize::from(d);
            let dir = format!("d{idx}");
            let old = format!("dold{idx}\n");
            let user = format!("USER EDITS {idx}\n");
            files.push((format!("{dir}/a.txt"), old.clone()));
            dirty_flags.push(d);
            dirs.push(dir.clone());
            bdirs.push(backup_dest(&dir, shape));
            olds.push(if d { user } else { old });
            users.push(format!("dEXTERNAL {idx}\n"));
            news.push(format!("dEXTERNAL {idx}\n"));
        }
    }
    // unpaired same-batch Removed(dir)+Created(backup dir)
    let (fx, app, p, docs) = settled_docs("w60-dir-same", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&dirs[i]);
        let bak = fx.root.join(&bdirs[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&dirs[i]);
        let bak = fx.root.join(&bdirs[i]);
        inject(&app, p, FsEventKind::Removed, &src, None, 1);
        inject(&app, p, FsEventKind::Created, &bak, None, 1);
    }
    let mut bad_mid = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&dirs[i]).join("a.txt");
        let bak = fx.root.join(&bdirs[i]).join("a.txt");
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &olds[i], &files[i].1, &news[i], dirty_flags[i], "mid") {
            bad_mid.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-dir-pairing-same-batch-backup-shapes-stay-deleted-at-source",
        bad_mid.is_empty(),
        format!("failures={bad_mid:?}"),
    );
    for i in 0..n {
        let src_dir = fx.root.join(&dirs[i]);
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("a.txt"), &news[i]).unwrap();
    }
    for i in 0..n {
        let file = fx.root.join(&dirs[i]).join("a.txt");
        inject(&app, p, FsEventKind::Created, &file, None, 2);
        inject(&app, p, FsEventKind::Modified, &file, None, 2);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&dirs[i]).join("a.txt");
        let bak = fx.root.join(&bdirs[i]).join("a.txt");
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &olds[i], &files[i].1, &news[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-dir-pairing-same-batch-backup-shapes-source-rewritten-after",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );

    // unpaired cross-batch
    let (fx, app, p, docs) = settled_docs("w60-dir-cross", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&dirs[i]);
        let bak = fx.root.join(&bdirs[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&dirs[i]);
        inject(&app, p, FsEventKind::Removed, &src, None, 1);
    }
    for i in 0..n {
        let bak = fx.root.join(&bdirs[i]);
        inject(&app, p, FsEventKind::Created, &bak, None, 2);
    }
    let mut bad_mid = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&dirs[i]).join("a.txt");
        let bak = fx.root.join(&bdirs[i]).join("a.txt");
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &olds[i], &files[i].1, &news[i], dirty_flags[i], "mid") {
            bad_mid.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-dir-pairing-cross-batch-backup-shapes-stay-deleted-at-source",
        bad_mid.is_empty(),
        format!("failures={bad_mid:?}"),
    );

    // find_late_pair directory form
    let (fx, app, p, docs) = settled_docs("w60-dir-late", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&dirs[i]);
        let bak = fx.root.join(&bdirs[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let file = fx.root.join(&dirs[i]).join("a.txt");
        inject(&app, p, FsEventKind::Modified, &file, None, 1);
    }
    let mut bad_mid = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&dirs[i]).join("a.txt");
        let bak = fx.root.join(&bdirs[i]).join("a.txt");
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &olds[i], &files[i].1, &news[i], dirty_flags[i], "mid") {
            bad_mid.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-dir-find-late-pair-backup-shapes-stay-deleted-at-source",
        bad_mid.is_empty(),
        format!("failures={bad_mid:?}"),
    );

    // exact directory Renamed with source absent then rewritten
    let (fx, app, p, docs) = settled_docs("w60-dir-exact-absent", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&dirs[i]);
        let bak = fx.root.join(&bdirs[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&dirs[i]);
        let bak = fx.root.join(&bdirs[i]);
        inject(&app, p, FsEventKind::Renamed, &bak, Some(&src), 1);
    }
    let mut bad_mid = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&dirs[i]).join("a.txt");
        let bak = fx.root.join(&bdirs[i]).join("a.txt");
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &olds[i], &files[i].1, &news[i], dirty_flags[i], "mid") {
            bad_mid.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-dir-exact-renamed-backup-shapes-source-absent-stays-deleted",
        bad_mid.is_empty(),
        format!("failures={bad_mid:?}"),
    );
    for i in 0..n {
        let src_dir = fx.root.join(&dirs[i]);
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("a.txt"), &news[i]).unwrap();
    }
    for i in 0..n {
        let file = fx.root.join(&dirs[i]).join("a.txt");
        inject(&app, p, FsEventKind::Created, &file, None, 2);
        inject(&app, p, FsEventKind::Modified, &file, None, 2);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&dirs[i]).join("a.txt");
        let bak = fx.root.join(&bdirs[i]).join("a.txt");
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &olds[i], &files[i].1, &news[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-dir-exact-renamed-backup-shapes-source-rewritten-after",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );

    // exact directory Renamed with source already rewritten
    let (fx, app, p, docs) = settled_docs("w60-dir-exact-present", &files, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&dirs[i]);
        let bak = fx.root.join(&bdirs[i]);
        std::fs::rename(&src, &bak).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.txt"), &news[i]).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&dirs[i]);
        let bak = fx.root.join(&bdirs[i]);
        inject(&app, p, FsEventKind::Renamed, &bak, Some(&src), 1);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&dirs[i]).join("a.txt");
        let bak = fx.root.join(&bdirs[i]).join("a.txt");
        if let Some(b) = check_backup_case(&app, docs[i], &src, &bak, &olds[i], &files[i].1, &news[i], dirty_flags[i], "final") {
            bad.push(format!("{}/dirty={}: {b}", SHAPES[i / 2], dirty_flags[i]));
        }
    }
    check(
        failures,
        "w60-dir-exact-renamed-backup-shapes-source-rewritten-before",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );
}

fn genuine_rename_backup_shapes(failures: &mut Vec<String>) {
    let n = SHAPES.len() * 2;
    let mut files_plain = Vec::new();
    let mut files_dir = Vec::new();
    let mut dirty_flags = Vec::new();
    let mut names = Vec::new();
    let mut backups = Vec::new();
    let mut old_texts = Vec::new();
    for (si, shape) in SHAPES.iter().enumerate() {
        for d in [false, true] {
            let idx = si * 2 + usize::from(d);
            let name = format!("x{idx}");
            let old = format!("xold{idx}\n");
            let user = format!("USER EDITS {idx}\n");
            files_plain.push((name.clone(), old.clone()));
            files_dir.push((format!("{name}/a.txt"), old.clone()));
            dirty_flags.push(d);
            names.push(name);
            backups.push(backup_dest(&format!("x{idx}"), shape));
            old_texts.push(if d { user } else { old });
        }
    }
    // exact Renamed same-batch genuine user rename to backup-shaped name
    let (fx, app, p, docs) = settled_docs("w60-genuine-exact", &files_plain, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Renamed, &bak, Some(&src), 1);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        let bak = fx.root.join(&backups[i]);
        let info = app.document(docs[i]).unwrap();
        let text = app.document_text(docs[i]).unwrap_or_default();
        let save = app.save_document(docs[i]).map_err(|e| e.code);
        if info.path != src || info.conflict != ConflictView::DeletedOnDisk || info.dirty != dirty_flags[i] || text != old_texts[i] || disk_text(&bak) != files_plain[i].1 || save != Err(ErrorCode::Conflict) {
            bad.push(format!("{} dirty={} path={} view={:?} dirty_now={} text={text:?} backup={:?} save={save:?}", SHAPES[i / 2], dirty_flags[i], info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict, info.dirty, disk_text(&bak)));
        }
    }
    check(failures, "w60-genuine-user-rename-to-backup-shape-exact-tradeoff-all-shapes-clean-dirty", bad.is_empty(), format!("failures={bad:?}"));

    // unpaired same-batch Removed+Created(backup) genuine rename
    let (fx, app, p, docs) = settled_docs("w60-genuine-unpaired-same", &files_plain, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Removed, &src, None, 1);
        inject(&app, p, FsEventKind::Created, &bak, None, 1);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        let bak = fx.root.join(&backups[i]);
        let info = app.document(docs[i]).unwrap();
        let text = app.document_text(docs[i]).unwrap_or_default();
        let save = app.save_document(docs[i]).map_err(|e| e.code);
        if info.path != src || info.conflict != ConflictView::DeletedOnDisk || info.dirty != dirty_flags[i] || text != old_texts[i] || disk_text(&bak) != files_plain[i].1 || save != Err(ErrorCode::Conflict) {
            bad.push(format!("{} dirty={} path={} view={:?} text={text:?} backup={:?} save={save:?}", SHAPES[i / 2], dirty_flags[i], info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict, disk_text(&bak)));
        }
    }
    check(failures, "w60-genuine-user-rename-to-backup-shape-unpaired-same-batch-tradeoff-all-shapes", bad.is_empty(), format!("failures={bad:?}"));

    // cross-batch Removed batch1, Created(backup) batch2
    let (fx, app, p, docs) = settled_docs("w60-genuine-unpaired-cross", &files_plain, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        inject(&app, p, FsEventKind::Removed, &src, None, 1);
    }
    for i in 0..n {
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Created, &bak, None, 2);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        let bak = fx.root.join(&backups[i]);
        let info = app.document(docs[i]).unwrap();
        let text = app.document_text(docs[i]).unwrap_or_default();
        let save = app.save_document(docs[i]).map_err(|e| e.code);
        if info.path != src || info.conflict != ConflictView::DeletedOnDisk || info.dirty != dirty_flags[i] || text != old_texts[i] || disk_text(&bak) != files_plain[i].1 || save != Err(ErrorCode::Conflict) {
            bad.push(format!("{} dirty={} path={} view={:?} text={text:?} backup={:?} save={save:?}", SHAPES[i / 2], dirty_flags[i], info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict, disk_text(&bak)));
        }
    }
    check(failures, "w60-genuine-user-rename-to-backup-shape-unpaired-cross-batch-tradeoff-all-shapes", bad.is_empty(), format!("failures={bad:?}"));

    // find_late_pair
    let (fx, app, p, docs) = settled_docs("w60-genuine-late", &files_plain, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        inject(&app, p, FsEventKind::Modified, &src, None, 1);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        let bak = fx.root.join(&backups[i]);
        let info = app.document(docs[i]).unwrap();
        let text = app.document_text(docs[i]).unwrap_or_default();
        let save = app.save_document(docs[i]).map_err(|e| e.code);
        if info.path != src || info.conflict != ConflictView::DeletedOnDisk || info.dirty != dirty_flags[i] || text != old_texts[i] || disk_text(&bak) != files_plain[i].1 || save != Err(ErrorCode::Conflict) {
            bad.push(format!("{} dirty={} path={} view={:?} text={text:?} backup={:?} save={save:?}", SHAPES[i / 2], dirty_flags[i], info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict, disk_text(&bak)));
        }
    }
    check(failures, "w60-genuine-user-rename-to-backup-shape-find-late-pair-tradeoff-all-shapes", bad.is_empty(), format!("failures={bad:?}"));

    // directory pairing genuine rename of dir to backup-shaped dir
    let (fx, app, p, docs) = settled_docs("w60-genuine-dir", &files_dir, &dirty_flags);
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        let bak = fx.root.join(&backups[i]);
        std::fs::rename(&src, &bak).unwrap();
    }
    for i in 0..n {
        let src = fx.root.join(&names[i]);
        let bak = fx.root.join(&backups[i]);
        inject(&app, p, FsEventKind::Removed, &src, None, 1);
        inject(&app, p, FsEventKind::Created, &bak, None, 1);
    }
    let mut bad = Vec::new();
    for i in 0..n {
        let src = fx.root.join(&names[i]).join("a.txt");
        let bak = fx.root.join(&backups[i]).join("a.txt");
        let info = app.document(docs[i]).unwrap();
        let text = app.document_text(docs[i]).unwrap_or_default();
        let save = app.save_document(docs[i]).map_err(|e| e.code);
        if info.path != src || info.conflict != ConflictView::DeletedOnDisk || info.dirty != dirty_flags[i] || text != old_texts[i] || disk_text(&bak) != files_dir[i].1 || save != Err(ErrorCode::Conflict) {
            bad.push(format!("{} dirty={} path={} view={:?} text={text:?} backup={:?} save={save:?}", SHAPES[i / 2], dirty_flags[i], info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict, disk_text(&bak)));
        }
    }
    check(failures, "w60-genuine-user-dir-rename-to-backup-shape-dir-pairing-tradeoff-all-shapes", bad.is_empty(), format!("failures={bad:?}"));
}

fn controls(failures: &mut Vec<String>) {
    // ordinary non-backup file rename follows
    let files = vec![("a.txt".to_string(), "v1\n".to_string())];
    let (fx, app, p, docs) = settled_docs("w60-ctrl-follow", &files, &[false]);
    let src = fx.root.join("a.txt");
    let dst = fx.root.join("b.txt");
    std::fs::rename(&src, &dst).unwrap();
    inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
    let info = app.document(docs[0]).unwrap();
    check(failures, "control-w60-non-backup-rename-follows", info.path == dst && info.conflict == ConflictView::Clean && app.document_text(docs[0]).unwrap_or_default() == "v1\n", format!("path={:?} view={:?}", info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict));

    // names merely similar to backups are not treated as backups
    let similar = ["a.txt.orig2", "a.txt.bak2", "a.txt.2026", "a.txt.backup"];
    let mut bad = Vec::new();
    for (k, dest_name) in similar.iter().enumerate() {
        let name = format!("s{k}.txt");
        let files = vec![(name.clone(), format!("s{k}\n"))];
        let (fx, app, p, docs) = settled_docs(&format!("w60-ctrl-similar-{k}"), &files, &[false]);
        let src = fx.root.join(&name);
        let dst = fx.root.join(dest_name.replace("a.txt", &name));
        std::fs::rename(&src, &dst).unwrap();
        inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
        let info = app.document(docs[0]).unwrap();
        if info.path != dst || info.conflict != ConflictView::Clean {
            bad.push(format!("{dest_name}: path={:?} view={:?}", info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict));
        }
    }
    check(failures, "control-w60-similar-but-not-backup-names-follow", bad.is_empty(), format!("failures={bad:?}"));

    // W71: an unpaired non-backup cross-batch rename is not paired any more;
    // the document is surfaced DeletedOnDisk with a rescan (followed
    // explicitly in the w71 group).
    let files = vec![("p.txt".to_string(), "pair\n".to_string())];
    let (fx, app, p, docs) = settled_docs("w60-ctrl-unpaired-clean", &files, &[false]);
    let src = fx.root.join("p.txt");
    let dst = fx.root.join("q.txt");
    std::fs::rename(&src, &dst).unwrap();
    let out = inject(&app, p, FsEventKind::Removed, &src, None, 1);
    let out2 = inject(&app, p, FsEventKind::Created, &dst, None, 2);
    let info = app.document(docs[0]).unwrap();
    let rescan = out.iter().chain(out2.iter()).any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
    check(failures, "control-w60-unpaired-non-backup-cross-batch-clean-is-not-followed", info.path == src && info.conflict == ConflictView::DeletedOnDisk && rescan && app.document_text(docs[0]).unwrap_or_default() == "pair\n" && disk_text(&dst) == "pair\n", format!("path={:?} view={:?} rescan={rescan}", info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict));
    // W73 R-05 re-decided W60-01: a cross-directory rename to a backup-shaped name of the old
    // basename (vim `backupdir`) is the documented hold.
    let files = vec![("cd/a.txt".to_string(), "cdv1\n".to_string())];
    let (fx, app, p, docs) = settled_docs("w60-ctrl-cross-dir", &files, &[false]);
    std::fs::create_dir_all(fx.root.join("other")).unwrap();
    let src = fx.root.join("cd/a.txt");
    let dst = fx.root.join("other/a.txt~");
    std::fs::rename(&src, &dst).unwrap();
    inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
    let info = app.document(docs[0]).unwrap();
    check(failures, "control-w60-cross-directory-rename-to-backup-shaped-name-is-held-per-w73", info.path == src && info.conflict == ConflictView::DeletedOnDisk && disk_text(&dst) == "cdv1\n", format!("path={:?} view={:?}", info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict));
}

fn attack_dir_backup_per_file_events(failures: &mut Vec<String>) {
    for dirty in [false, true] {
        for order in ["dir-first", "file-first"] {
            let files = vec![("d/a.txt".to_string(), "v1\n".to_string())];
            let (_fx, app, p, docs) = settled_docs(&format!("w60-dir-perfile-{dirty}-{order}"), &files, &[dirty]);
            let d = _fx.root.join("d");
            let db = _fx.root.join("d~");
            let src = d.join("a.txt");
            let dst = db.join("a.txt");
            if dirty {
                // already dirty via settled_docs
            }
            std::fs::rename(&d, &db).unwrap();
            if order == "dir-first" {
                inject(&app, p, FsEventKind::Renamed, &db, Some(&d), 1);
                inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
            } else {
                inject(&app, p, FsEventKind::Renamed, &dst, Some(&src), 1);
                inject(&app, p, FsEventKind::Renamed, &db, Some(&d), 1);
            }
            let info = app.document(docs[0]).unwrap();
            let text = app.document_text(docs[0]).unwrap_or_default();
            check(
                failures,
                &format!("w60-attack-dir-backup-rename-with-per-file-event-{order}-dirty{dirty}"),
                info.path == src && info.conflict == ConflictView::DeletedOnDisk && info.dirty == dirty && text == if dirty { "USER EDITS 0\n".to_string() } else { "v1\n".to_string() } && disk_text(&dst) == "v1\n",
                format!("path={} view={:?} dirty={} text={text:?} backup={:?}", info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict, info.dirty, disk_text(&dst)),
            );
        }
    }
}

fn attack_dir_backup_unpaired_per_file(failures: &mut Vec<String>) {
    for dirty in [false, true] {
        let files = vec![("d/a.txt".to_string(), "v1\n".to_string())];
        let (fx, app, p, docs) = settled_docs(&format!("w60-dir-unpaired-perfile-{dirty}"), &files, &[dirty]);
        let d = fx.root.join("d");
        let db = fx.root.join("d~");
        let src = d.join("a.txt");
        let dst = db.join("a.txt");
        std::fs::rename(&d, &db).unwrap();
        inject(&app, p, FsEventKind::Removed, &d, None, 1);
        inject(&app, p, FsEventKind::Created, &db, None, 1);
        inject(&app, p, FsEventKind::Created, &dst, None, 1);
        let info = app.document(docs[0]).unwrap();
        let text = app.document_text(docs[0]).unwrap_or_default();
        let expected = if dirty { "USER EDITS 0\n".to_string() } else { "v1\n".to_string() };
        check(
            failures,
            &format!("w60-attack-dir-backup-unpaired-per-file-events-dirty{dirty}"),
            info.path == src && info.conflict == ConflictView::DeletedOnDisk && info.dirty == dirty && text == expected && disk_text(&dst) == "v1\n",
            format!("path={} (is_backup={}) view={:?} dirty={} text={text:?} backup={:?}", info.path.file_name().unwrap_or_default().to_string_lossy(), info.path == dst, info.conflict, info.dirty, disk_text(&dst)),
        );
    }
    // real watcher folder rename to backup-shaped dir
    let files = vec![("d/a.txt".to_string(), "v1\n".to_string())];
    let (fx, app, p, docs) = settled_docs("w60-dir-real-watcher", &files, &[false]);
    let d = fx.root.join("d");
    let db = fx.root.join("d~");
    std::fs::rename(&d, &db).unwrap();
    let ev = settle(&app, 2);
    let info = app.document(docs[0]).unwrap();
    let src = d.join("a.txt");
    check(
        failures,
        "w60-dir-backup-real-watcher-rename-stays-deleted-at-source",
        info.path == src && info.conflict == ConflictView::DeletedOnDisk && disk_text(&db.join("a.txt")) == "v1\n",
        format!("path={} view={:?} dirty={} backup={:?} events={}", info.path.file_name().unwrap_or_default().to_string_lossy(), info.conflict, info.dirty, disk_text(&db.join("a.txt")), short(&ev, docs[0])),
    );
}

fn attack_single_file_chain_and_atomic(failures: &mut Vec<String>) {
    // direct watcher: rename chain + write
    let fx = fixture("w60-chain-watch");
    let dir = fx.base.join("w");
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    let c = dir.join("c.txt");
    std::fs::write(&a, "v1\n").unwrap();
    let mut w = Watcher::new_single_file(&a, &[]).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let _ = w.poll();
    std::fs::rename(&a, &b).unwrap();
    std::fs::rename(&b, &c).unwrap();
    std::fs::write(&c, "v2\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut batches = Vec::new();
    while Instant::now() < deadline {
        if let Ok(Some(WatchEvent::Batch(batch))) = w.recv_timeout(Duration::from_millis(200)) {
            batches.push(batch);
            if batches.iter().flatten().any(|e| e.kind == FsEventKind::Renamed) { break; }
        }
    }
    check(
        failures,
        "w60-attack-single-file-watcher-chain-rename-and-write-retargets-to-final-and-reports-write",
        w.only() == Some(c.as_path()) && batches.iter().flatten().any(|e| e.path == c && e.kind != FsEventKind::Renamed) && batches.iter().flatten().any(|e| e.kind == FsEventKind::Renamed && e.old_path.as_deref() == Some(a.as_path()) && e.path == c),
        format!("only={:?} batches={batches:?}", w.only()),
    );

    // app detached RO: rename + atomic write (temp rename over new name) in same debounce window
    let fx2 = fixture("w60-ro-atomic");
    let dir2 = fx2.base.join("docs");
    std::fs::create_dir_all(&dir2).unwrap();
    let file = dir2.join("watched.txt");
    std::fs::write(&file, "v1\n").unwrap();
    let app = new_app(&fx2.storage);
    let doc = app.open_document_read_only(&file).expect("open ro");
    let p = seam::doc_project(&app, doc).expect("project");
    let installed = wait_watcher(&app, p);
    let _ = settle(&app, 1);
    let renamed = dir2.join("watched2.txt");
    let tmp = dir2.join(".watched2.tmp");
    std::fs::rename(&file, &renamed).unwrap();
    std::fs::write(&tmp, "v2\n").unwrap();
    std::fs::rename(&tmp, &renamed).unwrap();
    let ev = settle(&app, 2);
    let mut info = app.document(doc).unwrap();
    let saw_rescan = ev.iter().any(|e| matches!(e, AppEvent::RescanNeeded { .. }));
    let surfaced = saw_rescan && info.path == file && info.conflict == ConflictView::DeletedOnDisk;
    if surfaced {
        #[cfg(feature = "w71")]
        {
            app.follow_move(doc, &renamed).expect("W71: explicit follow of the replaced destination");
            info = app.document(doc).unwrap();
        }
    }
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "w71-detached-ro-same-batch-rename-and-atomic-replace-followed-only-when-explicit",
        installed && info.path == renamed && text == "v2\n" && info.conflict == ConflictView::Clean,
        format!("installed={installed} surfaced_deleted_first={surfaced} path={:?} only={:?} text={text:?} disk={:?} view={:?} events={}", info.path.file_name().unwrap_or_default().to_string_lossy(), seam::watcher_only(&app, p), disk_text(&renamed), info.conflict, short(&ev, doc)),
    );

    // app detached RO: rename + write new + recreate old noise in same batch
    let fx3 = fixture("w60-ro-noise-write");
    let dir3 = fx3.base.join("docs");
    std::fs::create_dir_all(&dir3).unwrap();
    let file3 = dir3.join("watched.txt");
    std::fs::write(&file3, "v1\n").unwrap();
    let app3 = new_app(&fx3.storage);
    let doc3 = app3.open_document_read_only(&file3).expect("open ro");
    let p3 = seam::doc_project(&app3, doc3).expect("project");
    let installed3 = wait_watcher(&app3, p3);
    let _ = settle(&app3, 1);
    let renamed3 = dir3.join("watched2.txt");
    std::fs::rename(&file3, &renamed3).unwrap();
    std::fs::write(&file3, "old-recreated\n").unwrap();
    std::fs::write(&renamed3, "v2\n").unwrap();
    let ev3 = settle(&app3, 2);
    let info3 = app3.document(doc3).unwrap();
    let text3 = app3.document_text(doc3).unwrap_or_default();
    check(
        failures,
        "w60-attack-detached-ro-same-batch-rename-write-and-old-name-noise-reloads-new-text",
        installed3 && info3.path == renamed3 && text3 == "v2\n" && info3.conflict == ConflictView::Clean,
        format!("installed={installed3} path={:?} text={text3:?} view={:?} events={}", info3.path.file_name().unwrap_or_default().to_string_lossy(), info3.conflict, short(&ev3, doc3)),
    );

    // app detached RO: chain rename + write
    let fx4 = fixture("w60-ro-chain");
    let dir4 = fx4.base.join("docs");
    std::fs::create_dir_all(&dir4).unwrap();
    let a4 = dir4.join("watched.txt");
    let b4 = dir4.join("mid.txt");
    let c4 = dir4.join("final.txt");
    std::fs::write(&a4, "v1\n").unwrap();
    let app4 = new_app(&fx4.storage);
    let doc4 = app4.open_document_read_only(&a4).expect("open ro");
    let p4 = seam::doc_project(&app4, doc4).expect("project");
    let installed4 = wait_watcher(&app4, p4);
    let _ = settle(&app4, 1);
    std::fs::rename(&a4, &b4).unwrap();
    std::fs::rename(&b4, &c4).unwrap();
    std::fs::write(&c4, "v2\n").unwrap();
    let ev4 = settle(&app4, 2);
    let info4 = app4.document(doc4).unwrap();
    let text4 = app4.document_text(doc4).unwrap_or_default();
    check(
        failures,
        "w60-attack-detached-ro-same-batch-chain-rename-and-write-reloads-final",
        installed4 && info4.path == c4 && text4 == "v2\n" && info4.conflict == ConflictView::Clean,
        format!("installed={installed4} path={:?} only={:?} text={text4:?} disk={:?} view={:?} events={}", info4.path.file_name().unwrap_or_default().to_string_lossy(), seam::watcher_only(&app4, p4), disk_text(&c4), info4.conflict, short(&ev4, doc4)),
    );
}

fn saveas_call_diag(failures: &mut Vec<String>) {
    for idx in 1..=5usize {
        let files = vec![("a.txt".to_string(), "base\n".to_string())];
        let (fx, app, p) = settled_project(&format!("w60-saveas-diag-{idx}"), &files);
        let path = fx.root.join("a.txt");
        let (fake, source, sink, fired) = trigger_pair_w60(2700 + idx as u32, "base\n", vec![(idx, 'X')]);
        let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink).unwrap();
        fake.insert_utf16(0, "TYPED ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        let target = fx.root.join("b.txt");
        let res = app.save_as(p, doc, &target, false).map(|r| (r.revision, r.bytes_written)).map_err(|e| e.code);
        let dinfo = app.document(doc).unwrap();
        let text = app.document_text(doc).unwrap_or_default();
        info("w60-saveas-diag", format!("fires_at={idx} fired={} res={res:?} dirty={} text={text:?} target={:?} saved_rev={:?} rev={:?}", fired.load(Ordering::SeqCst), dinfo.dirty, disk_text(&target), seam::saved_revision(&app, doc), seam::revision(&app, doc)));
        let _ = failures;
    }
}

fn direct_watcher_atomic_diag() {
    let fx = fixture("w60-atomic-diag");
    let dir = fx.base.join("ad");
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    let tmp = dir.join(".b.tmp");
    std::fs::write(&a, "v1\n").unwrap();
    let mut w = Watcher::new_single_file(&a, &[]).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let _ = w.poll();
    std::fs::rename(&a, &b).unwrap();
    std::fs::write(&tmp, "v2\n").unwrap();
    std::fs::rename(&tmp, &b).unwrap();
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut batches = Vec::new();
    while Instant::now() < deadline {
        match w.recv_timeout(Duration::from_millis(200)) {
            Ok(Some(ev)) => batches.push(format!("{ev:?}")),
            _ => {}
        }
    }
    info("w60-atomic-diag", format!("only={:?} batches={batches:?}", w.only()));
    // variant with non-dot temp
    let fx2 = fixture("w60-atomic-diag2");
    let dir2 = fx2.base.join("ad");
    std::fs::create_dir_all(&dir2).unwrap();
    let a2 = dir2.join("a.txt");
    let b2 = dir2.join("b.txt");
    let tmp2 = dir2.join("tmp.txt");
    std::fs::write(&a2, "v1\n").unwrap();
    let mut w2 = Watcher::new_single_file(&a2, &[]).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let _ = w2.poll();
    std::fs::rename(&a2, &b2).unwrap();
    std::fs::write(&tmp2, "v2\n").unwrap();
    std::fs::rename(&tmp2, &b2).unwrap();
    let deadline2 = Instant::now() + Duration::from_millis(1500);
    let mut batches2 = Vec::new();
    while Instant::now() < deadline2 {
        match w2.recv_timeout(Duration::from_millis(200)) {
            Ok(Some(ev)) => batches2.push(format!("{ev:?}")),
            _ => {}
        }
    }
    info("w60-atomic-diag2", format!("only={:?} batches={batches2:?}", w2.only()));
    // variant: rename, sleep past debounce, then atomic replace
    let fx3 = fixture("w60-atomic-diag3");
    let dir3 = fx3.base.join("ad");
    std::fs::create_dir_all(&dir3).unwrap();
    let a3 = dir3.join("a.txt");
    let b3 = dir3.join("b.txt");
    let tmp3 = dir3.join("tmp.txt");
    std::fs::write(&a3, "v1\n").unwrap();
    let mut w3 = Watcher::new_single_file(&a3, &[]).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let _ = w3.poll();
    std::fs::rename(&a3, &b3).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let mut batches3 = Vec::new();
    match w3.recv_timeout(Duration::from_millis(200)) { Ok(Some(ev)) => batches3.push(format!("{ev:?}")), _ => {} }
    std::fs::write(&tmp3, "v2\n").unwrap();
    std::fs::rename(&tmp3, &b3).unwrap();
    let deadline3 = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < deadline3 {
        match w3.recv_timeout(Duration::from_millis(200)) {
            Ok(Some(ev)) => batches3.push(format!("{ev:?}")),
            _ => {}
        }
    }
    info("w60-atomic-diag3", format!("only={:?} batches={batches3:?}", w3.only()));
}

fn save_as_drain_attacks(failures: &mut Vec<String>) {
    // fires at both pending-guard revision check (#1) and mark_saved_current check (#2): continued typing
    let files = vec![("a.txt".to_string(), "base\n".to_string())];
    let (fx, app, p) = settled_project("w60-saveas-continued", &files);
    let path = fx.root.join("a.txt");
    let (fake, source, sink, fired) = trigger_pair_w60(2810, "base\n", vec![(1, 'X'), (2, 'Y')]);
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).unwrap();
    fake.insert_utf16(0, "TYPED ").unwrap();
    let _ = app.poll_events(Duration::ZERO);
    let target = fx.root.join("b.txt");
    let res = app.save_as(p, doc, &target, false).map(|r| (r.revision, r.bytes_written)).map_err(|e| e.code);
    let cinfo = app.document(doc).unwrap();
    let text = app.document_text(doc).unwrap_or_default();
    let pending_after = seam::pending(&app, doc);
    let saved_rev = seam::saved_revision(&app, doc);
    check(
        failures,
        "w60-shared-save-as-continued-typing-through-guard-and-mark-writes-once-stays-dirty-drains",
        fired.load(Ordering::SeqCst) == 2 && res == Ok((Revision(1), "TYPED base\n".len() as u64)) && cinfo.path == target && cinfo.dirty && text == "TYPED base\nXY" && disk_text(&target) == "TYPED base\n" && disk_text(&path) == "base\n" && saved_rev == Some(Revision(0)) && pending_after == Some(false),
        format!("fired={} res={res:?} path={:?} dirty={} text={text:?} target={:?} old={:?} saved_rev={saved_rev:?} pending={pending_after:?}", fired.load(Ordering::SeqCst), cinfo.path.file_name().unwrap_or_default().to_string_lossy(), cinfo.dirty, disk_text(&target), disk_text(&path)),
    );
    let retry = app.save_as(p, doc, &target, true).map(|r| (r.revision, r.bytes_written)).map_err(|e| e.code);
    let info2 = app.document(doc).unwrap();
    let text2 = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "w60-shared-save-as-continued-typing-retry-writes-latest-and-clears-dirty",
        retry == Ok((Revision(3), "TYPED base\nXY".len() as u64)) && !info2.dirty && text2 == "TYPED base\nXY" && disk_text(&target) == "TYPED base\nXY",
        format!("retry={retry:?} dirty={} text={text2:?} target={:?}", info2.dirty, disk_text(&target)),
    );

    // fires only at mark_saved_current (#2): one write, dirty true, pending left for next poll?
    let files = vec![("m.txt".to_string(), "base\n".to_string())];
    let (fx, app, p) = settled_project("w60-saveas-markonly", &files);
    let path = fx.root.join("m.txt");
    let (fake, source, sink, fired) = trigger_pair_w60(2811, "base\n", vec![(2, 'Y')]);
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).unwrap();
    fake.insert_utf16(0, "TYPED ").unwrap();
    let _ = app.poll_events(Duration::ZERO);
    let target = fx.root.join("n.txt");
    let res = app.save_as(p, doc, &target, false).map(|r| (r.revision, r.bytes_written)).map_err(|e| e.code);
    let dinfo = app.document(doc).unwrap();
    let text = app.document_text(doc).unwrap_or_default();
    let pending_after = seam::pending(&app, doc);
    check(
        failures,
        "w60-shared-save-as-keystroke-at-mark-only-writes-once-stays-dirty",
        fired.load(Ordering::SeqCst) == 1 && res == Ok((Revision(1), "TYPED base\n".len() as u64)) && dinfo.dirty && text == "TYPED base\nY" && disk_text(&target) == "TYPED base\n" && disk_text(&path) == "base\n",
        format!("fired={} res={res:?} dirty={} text={text:?} target={:?} pending={pending_after:?} saved_rev={:?}", fired.load(Ordering::SeqCst), dinfo.dirty, disk_text(&target), seam::saved_revision(&app, doc)),
    );
    info("w60-saveas-markonly-pending", format!("pending_after={pending_after:?} text={text:?} dirty={} saved_rev={:?} rev={:?}", dinfo.dirty, seam::saved_revision(&app, doc), seam::revision(&app, doc)));

    // keystroke before save_as: top drain applies it and save writes/marks clean
    let files = vec![("k.txt".to_string(), "base\n".to_string())];
    let (fx, app, p) = settled_project("w60-saveas-topdrain", &files);
    let path = fx.root.join("k.txt");
    let (fake, source, sink) = shared_pair(2812, "base\n");
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).unwrap();
    fake.insert_utf16(0, "PRE ").unwrap();
    let target = fx.root.join("l.txt");
    let res = app.save_as(p, doc, &target, false).map(|r| r.path).map_err(|e| e.code);
    let info = app.document(doc).unwrap();
    check(
        failures,
        "control-w60-shared-save-as-drains-keystroke-before-call-and-marks-clean",
        res.as_ref().map(|q| q == &target) == Ok(true) && !info.dirty && app.document_text(doc).unwrap_or_default() == "PRE base\n" && disk_text(&target) == "PRE base\n",
        format!("res={res:?} dirty={} text={:?} target={:?}", info.dirty, app.document_text(doc).unwrap_or_default(), disk_text(&target)),
    );
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let filter = |name: &str| only.as_deref().is_none_or(|o| o == "w60" || name.contains(o));
    if filter("w60backup") {
        exact_renamed_backup_matrix(failures);
        unpaired_same_batch_backup_matrix(failures);
        unpaired_cross_batch_backup_matrix(failures);
        find_late_pair_backup_matrix(failures);
        dir_pairing_backup_matrix(failures);
        controls(failures);
    }
    if filter("w60genuine") {
        genuine_rename_backup_shapes(failures);
    }
    if filter("w60attack") {
        attack_dir_backup_per_file_events(failures);
        attack_dir_backup_unpaired_per_file(failures);
    }
    if filter("w60retarget") {
        attack_single_file_chain_and_atomic(failures);
    }
    if filter("w60saveas") {
        saveas_call_diag(failures);
        save_as_drain_attacks(failures);
    }
    if only.as_deref() == Some("w60diag") {
        direct_watcher_atomic_diag();
    }
}
