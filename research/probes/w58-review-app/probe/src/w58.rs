
use super::*;
use scode_workspace::{FsEventKind, WatchEvent, Watcher};

fn wait_watcher(app: &App, project: ProjectHandle) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if seam::watcher_installed(app, project) {
            return true;
        }
        let _ = app.poll_events(Duration::from_millis(20));
    }
    false
}

struct TriggerSource {
    fake: sapp::testing::ShadowFakeDocument,
    calls: Arc<AtomicUsize>,
    fires: Vec<(usize, char)>,
    fired: Arc<AtomicUsize>,
}

impl DocumentSource for TriggerSource {
    fn id(&self) -> u64 {
        self.fake.id()
    }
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
    fn snapshot(&self) -> TextSnapshot {
        self.fake.snapshot()
    }
    fn subscribe(&self, callback: Box<dyn Fn(&EditBatch) + Send + Sync>) -> Subscription {
        self.fake.subscribe(callback)
    }
    fn is_dirty(&self) -> bool {
        self.fake.is_dirty()
    }
    fn saved_revision(&self) -> Revision {
        self.fake.saved_revision()
    }
    fn note_saved(&self, rev: Revision) {
        self.fake.note_saved(rev)
    }
}

fn trigger_pair(
    doc_id: u32,
    text: &str,
    fires: Vec<(usize, char)>,
) -> (
    sapp::testing::ShadowFakeDocument,
    Arc<TriggerSource>,
    SharedSink,
    Arc<AtomicUsize>,
) {
    let fake = sapp::testing::ShadowFakeDocument::new(DocId::new(doc_id), text);
    let calls = Arc::new(AtomicUsize::new(0));
    let fired = Arc::new(AtomicUsize::new(0));
    let source = Arc::new(TriggerSource {
        fake: fake.clone(),
        calls,
        fires,
        fired: fired.clone(),
    });
    let sink: SharedSink = Arc::new(Mutex::new(fake.clone()));
    (fake, source, sink, fired)
}

fn backup_variants(failures: &mut Vec<String>) {
    let (_fx, app, p, _path) = quiet_project("w58-backup-variants", "keep.txt", "keep\n");
    let variants: [&str; 6] = ["~", ".orig", ".bak", "hash", "swp", "ts"];
    let mut docs: Vec<(DocHandle, PathBuf, PathBuf)> = Vec::new();
    for (i, v) in variants.iter().enumerate() {
        let src = format!("v{i}.txt");
        let src_path = write_text(&_fx.root, &src, &format!("content{i}\n"));
        let doc = app.open_document(p, &src_path).expect("open variant");
        let dest_name = match *v {
            "~" => format!("{src}~"),
            ".orig" => format!("{src}.orig"),
            ".bak" => format!("{src}.bak"),
            "hash" => format!("#{src}#"),
            "swp" => format!(".{src}.swp"),
            "ts" => format!("{src}.20261216-120000"),
            _ => unreachable!(),
        };
        let dest = _fx.root.join(dest_name);
        std::fs::rename(&src_path, &dest).unwrap();
        docs.push((doc, src_path, dest));
    }
    for (i, (doc_i, src, dest)) in docs.iter().enumerate() {
        seam::queue_same_batch(
            &app,
            p,
            FsEventKind::Renamed,
            dest,
            Some(src),
        );
        let _ = i;
        let _ = doc_i;
    }
    let _ev = app.poll_events(Duration::ZERO);
    let mut bad = Vec::new();
    for (i, (doc, src, dest)) in docs.iter().enumerate() {
        let info = app.document(*doc).expect("doc");
        let text = app.document_text(*doc).unwrap_or_default();
        if info.path != *src || text != format!("content{i}\n") || info.conflict != ConflictView::DeletedOnDisk || disk_text(dest) != format!("content{i}\n") {
            bad.push(format!(
                "variant {}: expected source={} got path={} view={:?} text={:?} backup={:?}",
                variants[i],
                src.file_name().unwrap().to_string_lossy(),
                info.path.file_name().unwrap().to_string_lossy(),
                info.conflict,
                text,
                disk_text(dest)
            ));
        }
    }
    check(
        failures,
        "decision-w58-genuine-external-rename-to-each-backup-shape-stays-deleted-at-source",
        bad.is_empty(),
        format!("failures={bad:?}"),
    );
}

fn genuine_rename_real_watcher(failures: &mut Vec<String>) {
    let (_fx, app, p, path) = quiet_project("w58-genuine-real", "a.txt", "v1\n");
    let doc = app.open_document(p, &path).unwrap();
    let dest = _fx.root.join("a.txt.orig");
    settle(&app, 1);
    std::fs::rename(&path, &dest).unwrap();
    let ev = settle(&app, 3);
    let info = app.document(doc).unwrap();
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "decision-w58-genuine-real-watcher-rename-to-backup-shaped-name-stays-deleted-at-source",
        info.path == path && text == "v1\n" && info.conflict == ConflictView::DeletedOnDisk && !info.dirty && !path.exists() && dest.exists() && disk_text(&dest) == "v1\n",
        format!(
            "path={:?} text={text:?} view={:?} dirty={} events={} old_exists={} dest_exists={} backup={:?}",
            info.path.file_name().unwrap().to_string_lossy(),
            info.conflict,
            info.dirty,
            short(&ev, doc),
            path.exists(),
            dest.exists(),
            disk_text(&dest)
        ),
    );
    let (_fx2, app2, p2, path2) = quiet_project("w58-genuine-real-dirty", "d.txt", "v1\n");
    let doc2 = app2.open_document(p2, &path2).unwrap();
    app2.document_edited(doc2, "USER\n").unwrap();
    let dest2 = _fx2.root.join("d.txt~");
    settle(&app2, 1);
    std::fs::rename(&path2, &dest2).unwrap();
    let ev2 = settle(&app2, 3);
    let inf2 = app2.document(doc2).unwrap();
    check(
        failures,
        "decision-w58-genuine-real-watcher-dirty-rename-to-backup-shaped-name-stays-deleted-at-source",
        inf2.path == path2 && inf2.dirty && inf2.conflict == ConflictView::DeletedOnDisk && !path2.exists() && dest2.exists() && disk_text(&dest2) == "v1\n",
        format!(
            "path={:?} view={:?} dirty={} events={} old_exists={} backup={:?}",
            inf2.path.file_name().unwrap().to_string_lossy(),
            inf2.conflict,
            inf2.dirty,
            short(&ev2, doc2),
            path2.exists(),
            disk_text(&dest2)
        ),
    );
}

fn api_rename_to_backup_shape(failures: &mut Vec<String>) {
    let (fx, app, p, path) = quiet_project("w58-api-backup", "a.txt", "v1\n");
    let doc = app.open_document(p, &path).unwrap();
    let target = fx.root.join("a.txt.orig");
    let rep = app.rename_file(p, &path, &target).map_err(|e| e.code);
    let ev = settle(&app, 1);
    let info = app.document(doc).unwrap();
    let text = app.document_text(doc).unwrap_or_default();
    let saved = app.save_document(doc).map(|r| r.path).map_err(|e| e.code);
    check(
        failures,
        "control-w58-api-rename-to-backup-shaped-name-follows-and-saves-the-renamed-file",
        rep.is_ok() && info.path == target && text == "v1\n" && info.conflict == ConflictView::Clean && saved.as_ref().map(|q| q == &target).unwrap_or(false) && disk_text(&target) == "v1\n",
        format!("rename={rep:?} path={:?} text={text:?} view={:?} events={} saved_to={saved:?}", info.path.file_name().unwrap().to_string_lossy(), info.conflict, short(&ev, doc)),
    );
    let (fx2, app2, p2, path2) = quiet_project("w58-api-backup-dirty", "b.txt", "v1\n");
    let doc2 = app2.open_document(p2, &path2).unwrap();
    app2.document_edited(doc2, "USER\n").unwrap();
    let target2 = fx2.root.join("b.txt.bak");
    let rep2 = app2.rename_file(p2, &path2, &target2).map_err(|e| e.code);
    let info2 = app2.document(doc2).unwrap();
    let saved2 = app2.save_document(doc2).map(|r| r.path).map_err(|e| e.code);
    check(
        failures,
        "control-w58-api-rename-of-dirty-doc-to-backup-shaped-name-keeps-dirty-and-saves-there",
        rep2.is_ok() && info2.path == target2 && info2.conflict == ConflictView::Clean && info2.dirty && saved2.as_ref().map(|q| q == &target2).unwrap_or(false) && disk_text(&target2) == "USER\n",
        format!("rename={rep2:?} path={:?} view={:?} dirty={} saved_to={saved2:?} disk={:?}", info2.path.file_name().unwrap().to_string_lossy(), info2.conflict, info2.dirty, disk_text(&target2)),
    );
}

fn backup_rename_split_and_timing(failures: &mut Vec<String>) {
    // Clean doc, backup Renamed in one batch, source rewrite in the next batch.
    let (_fx, app, p, path) = quiet_project("w58-split-clean", "a.txt", "v1\n");
    let doc = app.open_document(p, &path).unwrap();
    let backup = _fx.root.join("a.txt~");
    std::fs::rename(&path, &backup).unwrap();
    seam::queue(&app, p, FsEventKind::Renamed, &backup, Some(&path));
    let ev1 = app.poll_events(Duration::ZERO);
    let mid = app.document(doc).unwrap();
    let mid_path = mid.path.clone();
    let mid_view = mid.conflict;
    std::fs::write(&path, "v2\n").unwrap();
    seam::queue(&app, p, FsEventKind::Created, &path, None);
    seam::queue_same_batch(&app, p, FsEventKind::Modified, &path, None);
    let ev2 = app.poll_events(Duration::ZERO);
    let info = app.document(doc).unwrap();
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "attack-w58-backup-rename-split-clean-across-batches-ends-on-the-real-file",
        info.path == path && text == "v2\n" && info.conflict == ConflictView::Clean && disk_text(&backup) == "v1\n",
        format!("mid_path={} mid_view={mid_view:?} final_path={} text={text:?} view={:?} backup={:?} ev1={} ev2={}",
            mid_path.file_name().unwrap().to_string_lossy(), info.path.file_name().unwrap().to_string_lossy(), info.conflict, disk_text(&backup), short(&ev1, doc), short(&ev2, doc)),
    );

    // Dirty doc, backup rename arrives unpaired as Removed(old)+Created(backup) in one batch (split emission)
    // while the source is still absent, then the source is recreated in a following batch.
    let (_fx2, app2, p2, path2) = quiet_project("w58-unpaired-backup", "a.txt", "v1\n");
    let doc2 = app2.open_document(p2, &path2).unwrap();
    app2.document_edited(doc2, "USER EDITS\n").unwrap();
    let backup2 = _fx2.root.join("a.txt~");
    std::fs::rename(&path2, &backup2).unwrap();
    seam::queue(&app2, p2, FsEventKind::Removed, &path2, None);
    seam::queue_same_batch(&app2, p2, FsEventKind::Created, &backup2, None);
    let uev1 = app2.poll_events(Duration::ZERO);
    let after_first = app2.document(doc2).unwrap();
    let path_first = after_first.path.clone();
    std::fs::write(&path2, "EXTERNAL v2\n").unwrap();
    seam::queue(&app2, p2, FsEventKind::Created, &path2, None);
    seam::queue_same_batch(&app2, p2, FsEventKind::Modified, &path2, None);
    let uev2 = app2.poll_events(Duration::ZERO);
    let info2 = app2.document(doc2).unwrap();
    let text2 = app2.document_text(doc2).unwrap_or_default();
    let saved2 = app2.save_document(doc2).map(|r| r.path).map_err(|e| e.code);
    check(
        failures,
        "attack-w58-backup-rename-unpaired-batch-timing-keeps-doc-on-the-real-file-and-leaves-the-backup-untouched",
        info2.path == path2 && text2 == "USER EDITS\n" && info2.conflict == ConflictView::ChangedOnDisk && saved2.is_err() && disk_text(&backup2) == "v1\n" && disk_text(&path2) == "EXTERNAL v2\n",
        format!("path_after_batch1={} path_final={} view={:?} dirty={} text={text2:?} save={saved2:?} backup_written={} real={:?} ev1={} ev2={}",
            path_first.file_name().unwrap().to_string_lossy(), info2.path.file_name().unwrap().to_string_lossy(), info2.conflict, info2.dirty, disk_text(&backup2), disk_text(&path2), short(&uev1, doc2), short(&uev2, doc2)),
    );
    let _ = path_first;
}

fn backup_rename_shared(failures: &mut Vec<String>) {
    let (_fx, app, p, path) = quiet_project("w58-shared-backup-clean", "a.txt", "v1\n");
    let (fake, source, sink) = shared_pair(2100, "v1\n");
    let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).unwrap();
    let backup = _fx.root.join("a.txt~");
    std::fs::rename(&path, &backup).unwrap();
    std::fs::write(&path, "v2\n").unwrap();
    seam::queue(&app, p, FsEventKind::Renamed, &backup, Some(&path));
    seam::queue_same_batch(&app, p, FsEventKind::Created, &path, None);
    seam::queue_same_batch(&app, p, FsEventKind::Modified, &path, None);
    let ev = app.poll_events(Duration::ZERO);
    let info = app.document(doc).unwrap();
    let text = app.document_text(doc).unwrap_or_default();
    check(
        failures,
        "attack-w58-shared-clean-doc-external-backup-rename-reloads-at-the-real-file",
        info.path == path && text == "v2\n" && info.conflict == ConflictView::Clean && !info.dirty && doc_is_shared(&app, doc) && fake.text() == "v2\n" && disk_text(&backup) == "v1\n",
        format!("path={:?} text={text:?} view={:?} dirty={} shared={} fake={:?} backup={:?} events={}",
            info.path.file_name().unwrap().to_string_lossy(), info.conflict, info.dirty, doc_is_shared(&app, doc), fake.text(), disk_text(&backup), short(&ev, doc)),
    );

    let (_fx2, app2, p2, path2) = quiet_project("w58-shared-backup-dirty", "b.txt", "v1\n");
    let (fake2, source2, sink2) = shared_pair(2101, "v1\n");
    let doc2 = app2.open_document_shared(p2, &path2, &OpenOpts::default(), source2, sink2).unwrap();
    fake2.insert_utf16(0, "USER ").unwrap();
    let _ = app2.poll_events(Duration::ZERO);
    let backup2 = _fx2.root.join("b.txt~");
    std::fs::rename(&path2, &backup2).unwrap();
    std::fs::write(&path2, "EXTERNAL\n").unwrap();
    seam::queue(&app2, p2, FsEventKind::Renamed, &backup2, Some(&path2));
    seam::queue_same_batch(&app2, p2, FsEventKind::Created, &path2, None);
    seam::queue_same_batch(&app2, p2, FsEventKind::Modified, &path2, None);
    let ev2 = app2.poll_events(Duration::ZERO);
    let info2 = app2.document(doc2).unwrap();
    let refused = app2.save_document(doc2).map_err(|e| e.code);
    let kept = app2.resolve_conflict(doc2, ConflictResolution::KeepMine).is_ok();
    let saved = app2.save_document(doc2).map(|r| r.path).map_err(|e| e.code);
    check(
        failures,
        "attack-w58-shared-dirty-doc-external-backup-rename-conflicts-and-keepmine-saves-the-real-file",
        info2.path == path2 && info2.conflict == ConflictView::ChangedOnDisk && info2.dirty && refused == Err(ErrorCode::Conflict) && kept && saved.as_ref().map(|q| q == &path2).unwrap_or(false) && disk_text(&path2) == "USER v1\n" && disk_text(&backup2) == "v1\n",
        format!("path={:?} view={:?} dirty={} refused={refused:?} saved={saved:?} real={:?} backup={:?} fake={:?} events={}",
            info2.path.file_name().unwrap().to_string_lossy(), info2.conflict, info2.dirty, disk_text(&path2), disk_text(&backup2), fake2.text(), short(&ev2, doc2)),
    );
}

fn watcher_retarget_attacks(failures: &mut Vec<String>) {
    // Direct single-file watcher: rename, set_only(new), old name must stay silent.
    let fx = fixture("w58-set-only");
    let dir = fx.base.join("d");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("watched.txt");
    std::fs::write(&file, "v1\n").unwrap();
    let renamed = dir.join("watched2.txt");
    let mut w = Watcher::new_single_file(&file, &[]).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let _ = w.poll();
    std::fs::rename(&file, &renamed).unwrap();
    let mut rename_batches = 0usize;
    let mut pre_events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match w.recv_timeout(Duration::from_millis(200)) {
            Ok(Some(WatchEvent::Batch(batch))) => {
                let hit = batch.iter().any(|e| e.kind == FsEventKind::Renamed && e.path == renamed && e.old_path.as_deref() == Some(file.as_path()));
                pre_events.extend(batch);
                if hit {
                    rename_batches += 1;
                    break;
                }
            }
            _ => {}
        }
        assert!(Instant::now() < deadline, "timed out waiting for rename batch");
    }
    let drain_deadline = Instant::now() + Duration::from_millis(350);
    while Instant::now() < drain_deadline {
        match w.poll() {
            Ok(Some(WatchEvent::Batch(batch))) => pre_events.extend(batch),
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    w.set_only(&renamed);
    std::fs::write(&file, "old-created\n").unwrap();
    std::fs::write(&file, "old-modified\n").unwrap();
    std::fs::write(&renamed, "v2\n").unwrap();
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(1200);
    while Instant::now() < deadline {
        match w.poll() {
            Ok(Some(WatchEvent::Batch(batch))) => events.extend(batch),
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let old_events: Vec<_> = events.iter().filter(|e| e.path == file).collect();
    let new_events: Vec<_> = events.iter().filter(|e| e.path == renamed).collect();
    let rename_total = pre_events.iter().chain(events.iter()).filter(|e| e.kind == FsEventKind::Renamed && e.path == renamed).count();
    check(
        failures,
        "attack-w58-set-only-old-name-stays-silent-and-new-name-fires-without-a-second-rename",
        rename_batches == 1 && rename_total == 1 && old_events.is_empty() && !new_events.is_empty() && w.only() == Some(renamed.as_path()) && w.root() == dir.as_path(),
        format!("rename_batches={rename_batches} rename_total={rename_total} pre_events={pre_events:?} old_events={old_events:?} new_events={new_events:?} only={:?} root={:?}", w.only(), w.root()),
    );

    // App detached RO: rename retargets, old name recreated is ignored, new fires once, detached_file updated.
    let fx2 = fixture("w58-ro-retarget");
    let dir2 = fx2.base.join("docs");
    std::fs::create_dir_all(&dir2).unwrap();
    let file2 = dir2.join("watched.txt");
    std::fs::write(&file2, "v1\n").unwrap();
    let app2 = new_app(&fx2.storage);
    let doc2 = app2.open_document_read_only(&file2).expect("open ro");
    let proj2 = seam::doc_project(&app2, doc2).expect("project");
    let installed = wait_watcher(&app2, proj2);
    let _ = settle(&app2, 1);
    let file2b = dir2.join("watched2.txt");
    std::fs::rename(&file2, &file2b).unwrap();
    let _ = poll_until(&app2, Duration::from_secs(8), |e| matches!(e, AppEvent::FileChanged { path, .. } if *path == file2b));
    let only_after = seam::watcher_only(&app2, proj2);
    let detached_after = seam::project_detached_file(&app2, proj2);
    let path_after = seam::doc_path(&app2, doc2);
    std::fs::write(&file2, "old-recreated\n").unwrap();
    let old_ev = settle_ms(&app2, 900);
    let stale_doc_events = old_ev.iter().filter(|e| matches!(e, AppEvent::DocumentReloaded { doc, .. } | AppEvent::Conflict { doc, .. } if *doc == doc2)).count();
    let text_after_old = app2.document_text(doc2).unwrap_or_default();
    std::fs::write(&file2b, "v4\n").unwrap();
    let new_ev = poll_until(&app2, Duration::from_secs(8), |e| matches!(e, AppEvent::DocumentReloaded { doc, .. } if *doc == doc2));
    let extra = settle_ms(&app2, 600);
    let reloads = new_ev.iter().chain(extra.iter()).filter(|e| matches!(e, AppEvent::DocumentReloaded { doc, .. } if *doc == doc2)).count();
    let text_after_new = app2.document_text(doc2).unwrap_or_default();
    check(
        failures,
        "attack-w58-detached-ro-rename-retarget-old-name-ignored-new-fires-once-and-detached-file-updates",
        installed && path_after.as_deref() == Some(file2b.as_path()) && only_after == Some(Some(file2b.clone())) && detached_after == Some(Some(file2b.clone())) && stale_doc_events == 0 && text_after_old == "v1\n" && reloads == 1 && text_after_new == "v4\n" && conflict_of(&app2, doc2) == Some(ConflictView::Clean),
        format!("installed={installed} path_after={:?} only_after={only_after:?} detached_after={detached_after:?} stale_doc_events={stale_doc_events} text_after_old={text_after_old:?} reloads={reloads} text_after_new={text_after_new:?} view={:?} old_ev={} new_ev={}",
            path_after.as_ref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().into_owned()), conflict_of(&app2, doc2), short(&old_ev, doc2), short(&new_ev, doc2)),
    );

    // App detached RO: rename and a write to the new name inside the same debounce window.
    let fx4 = fixture("w58-ro-rename-write");
    let dir4 = fx4.base.join("docs");
    std::fs::create_dir_all(&dir4).unwrap();
    let file4 = dir4.join("watched.txt");
    std::fs::write(&file4, "v1\n").unwrap();
    let app4 = new_app(&fx4.storage);
    let doc4 = app4.open_document_read_only(&file4).expect("open ro");
    let proj4 = seam::doc_project(&app4, doc4).expect("project");
    let installed4 = wait_watcher(&app4, proj4);
    let _ = settle(&app4, 1);
    let file4b = dir4.join("watched2.txt");
    std::fs::rename(&file4, &file4b).unwrap();
    std::fs::write(&file4b, "v2\n").unwrap();
    let ev4 = settle(&app4, 2);
    let path4 = seam::doc_path(&app4, doc4);
    let only4 = seam::watcher_only(&app4, proj4);
    let text4 = app4.document_text(doc4).unwrap_or_default();
    check(
        failures,
        "attack-w58-detached-ro-rename-and-write-to-new-name-in-the-same-debounce-batch-reloads-the-write",
        installed4 && path4.as_deref() == Some(file4b.as_path()) && only4 == Some(Some(file4b.clone())) && text4 == "v2\n" && conflict_of(&app4, doc4) == Some(ConflictView::Clean),
        format!("installed={installed4} path={:?} only={only4:?} text={text4:?} disk={:?} view={:?} events={}", path4.as_ref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().into_owned()), disk_text(&file4b), conflict_of(&app4, doc4), short(&ev4, doc4)),
    );

    // App detached RO renamed to a backup-shaped name that stays (genuine rename).
    let fx3 = fixture("w58-ro-backup-rename");
    let dir3 = fx3.base.join("docs");
    std::fs::create_dir_all(&dir3).unwrap();
    let file3 = dir3.join("watched.txt");
    std::fs::write(&file3, "v1\n").unwrap();
    let app3 = new_app(&fx3.storage);
    let doc3 = app3.open_document_read_only(&file3).expect("open ro");
    let proj3 = seam::doc_project(&app3, doc3).expect("project");
    let installed3 = wait_watcher(&app3, proj3);
    let _ = settle(&app3, 1);
    let file3b = dir3.join("watched.txt.orig");
    std::fs::rename(&file3, &file3b).unwrap();
    let ev3 = settle(&app3, 2);
    let only3 = seam::watcher_only(&app3, proj3);
    let path3 = seam::doc_path(&app3, doc3);
    let text3 = app3.document_text(doc3).unwrap_or_default();
    let view3 = conflict_of(&app3, doc3);
    check(
        failures,
        "decision-w58-detached-ro-genuine-rename-to-backup-shaped-name-stays-deleted-at-source",
        installed3 && path3.as_deref() == Some(file3.as_path()) && only3 == Some(Some(file3.clone())) && text3 == "v1\n" && view3 == Some(ConflictView::DeletedOnDisk) && disk_text(&file3b) == "v1\n",
        format!("installed={installed3} path={:?} only={only3:?} text={text3:?} view={view3:?} backup={:?} events={}", path3.as_ref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().into_owned()), disk_text(&file3b), short(&ev3, doc3)),
    );
}

fn ignore_component_attacks(failures: &mut Vec<String>) {
    // Direct watcher: file under .git / target plus explicitly passed user excludes, siblings silent.
    let fx = fixture("w58-ignore-empty");
    for (label, rel) in [("git", ".git/config"), ("node", "node_modules/pkg/index.js"), ("target", "target/build.log")] {
        let path = fx.base.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "v1\n").unwrap();
        let sib = path.with_file_name("sibling.txt");
        std::fs::write(&sib, "s\n").unwrap();
        let mut w = Watcher::new_single_file(&path, &["*.log".to_string(), "target".to_string()]).unwrap();
        let empty = !w.ignore().is_ignored(&path);
        std::thread::sleep(Duration::from_millis(200));
        let _ = w.poll();
        std::fs::write(&sib, "s2\n").unwrap();
        std::fs::write(&path, "v2\n").unwrap();
        let mut events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && events.is_empty() {
            if let Ok(Some(WatchEvent::Batch(batch))) = w.poll() {
                events.extend(batch);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let extra_deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < extra_deadline {
            if let Ok(Some(WatchEvent::Batch(batch))) = w.poll() {
                events.extend(batch);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let own = events.iter().any(|e| e.path == path);
        let sibling_ev = events.iter().any(|e| e.path == sib);
        check(
            failures,
            &format!("attack-w58-single-file-watch-bypasses-ignores-under-{label}-and-siblings-stay-silent"),
            empty && own && !sibling_ev && w.only() == Some(path.as_path()),
            format!("empty_ignore={empty} events={events:?} own={own} sibling={sibling_ev}"),
        );
    }
    // App detached RO under .git (not only target).
    let fx2 = fixture("w58-ro-git");
    let path2 = fx2.base.join(".git/config");
    std::fs::create_dir_all(path2.parent().unwrap()).unwrap();
    std::fs::write(&path2, "v1\n").unwrap();
    let app2 = new_app(&fx2.storage);
    let doc2 = app2.open_document_read_only(&path2).expect("open ro");
    let proj2 = seam::doc_project(&app2, doc2).expect("project");
    let installed = wait_watcher(&app2, proj2);
    let _ = settle(&app2, 1);
    std::fs::write(&path2, "v2\n").unwrap();
    let ev2 = settle(&app2, 2);
    let text2 = app2.document_text(doc2).unwrap_or_default();
    check(
        failures,
        "attack-w58-detached-ro-under-dot-git-is-watched-and-reloads",
        installed && text2 == "v2\n" && conflict_of(&app2, doc2) == Some(ConflictView::Clean),
        format!("installed={installed} text={text2:?} view={:?} events={}", conflict_of(&app2, doc2), short(&ev2, doc2)),
    );
}

fn save_all_attacks(failures: &mut Vec<String>) {
    // Two docs in close_project(SaveAll): one normal dirty, one hooked during its write.
    {
        let (fx, app, p, path1) = quiet_project("w58-saveall-two", "a.txt", "base\n");
        let path2 = write_text(&fx.root, "b.txt", "base\n");
        let (fake1, source1, sink1) = shared_pair(2200, "base\n");
        let doc1 = app.open_document_shared(p, &path1, &OpenOpts::default(), source1, sink1).unwrap();
        fake1.insert_utf16(0, "A ").unwrap();
        let (fake2, source2, sink2) = hooked_pair(2201, "base\n");
        let doc2 = app.open_document_shared(p, &path2, &OpenOpts::default(), source2.clone(), sink2).unwrap();
        fake2.insert_utf16(0, "B ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        super::w54::arm_after_pending_guard(&source2);
        let rep = app.close_project(p, DirtyPolicy::SaveAll).map(|r| (r.closed, r.saved.len())).map_err(|e| (e.code, e.message.clone()));
        let fired = source2.fired.load(Ordering::SeqCst);
        let open1 = app.document(doc1).is_ok();
        let open2 = app.document(doc2).is_ok();
        let disk1 = disk_text(&path1);
        let disk2 = disk_text(&path2);
        let text2 = app.document_text(doc2).unwrap_or_default();
        check(
            failures,
            "attack-w58-close-project-saveall-multi-doc-keeps-project-and-docs-open-on-write-dirtied-doc",
            fired == 1 && rep.as_ref().err().map(|(c, m)| *c == ErrorCode::Conflict && m.contains(&path2.to_string_lossy().to_string())).unwrap_or(false) && open1 && open2 && disk1 == "A base\n" && disk2 == "B base\nX" && text2 == "B base\nX",
            format!("fired={fired} rep={rep:?} open1={open1} open2={open2} disk1={disk1:?} disk2={disk2:?} text2={text2:?} dirty1={} dirty2={}",
                dirty_of(&app, doc1), dirty_of(&app, doc2)),
        );
        let again = app.close_project(p, DirtyPolicy::SaveAll).map(|r| r.closed).map_err(|e| e.code);
        check(
            failures,
            "control-w58-close-project-saveall-retry-after-refusal-closes-cleanly",
            again == Ok(true),
            format!("again={again:?}"),
        );
    }
    // save_all with typing continuing during the retry write: retry once only, report failed, stay dirty.
    {
        let (_fx, app, p, path) = quiet_project("w58-saveall-retry", "a.txt", "base\n");
        let (fake, source, sink, fired) = trigger_pair(2210, "base\n", vec![(1, 'X'), (4, 'Y')]);
        let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).unwrap();
        fake.insert_utf16(0, "TYPED ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        let report = app.save_all(p).expect("save_all");
        let info = app.document(doc).unwrap();
        let text = app.document_text(doc).unwrap_or_default();
        check(
            failures,
            "attack-w58-save-all-typing-during-the-retry-write-fails-once-and-leaves-doc-dirty-open",
            fired.load(Ordering::SeqCst) == 2 && report.saved.is_empty() && report.failed.len() == 1 && report.failed[0].0 == path && info.dirty && text == "TYPED base\nXY" && disk_text(&path) == "TYPED base\nX" && app.document(doc).is_ok(),
            format!("fired={} saved={} failed={:?} dirty={} text={text:?} disk={:?}", fired.load(Ordering::SeqCst), report.saved.len(), report.failed, info.dirty, disk_text(&path)),
        );
    }
    // close_document typing during retry: still dirty, stays open, disk has the first keystroke.
    {
        let (_fx, app, p, path) = quiet_project("w58-close-retry", "a.txt", "base\n");
        let (fake, source, sink, fired) = trigger_pair(2211, "base\n", vec![(1, 'X'), (4, 'Y')]);
        let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).unwrap();
        fake.insert_utf16(0, "TYPED ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        let err = app.close_document(p, doc, DirtyPolicy::SaveAll).map_err(|e| (e.code, e.message.clone()));
        let info = app.document(doc).unwrap();
        let text = app.document_text(doc).unwrap_or_default();
        check(
            failures,
            "attack-w58-close-document-saveall-typing-during-the-retry-write-stays-dirty-and-open",
            fired.load(Ordering::SeqCst) == 2 && err.as_ref().err().map(|(c, m)| *c == ErrorCode::Conflict && m.contains(&path.to_string_lossy().to_string())).unwrap_or(false) && info.dirty && text == "TYPED base\nXY" && disk_text(&path) == "TYPED base\nX",
            format!("fired={} err={err:?} dirty={} text={text:?} disk={:?}", fired.load(Ordering::SeqCst), info.dirty, disk_text(&path)),
        );
    }
    // delete_file on a folder with two docs, one hooked during write: nothing deleted, both open.
    {
        let (fx, app, p, _keep) = quiet_project("w58-delete-folder", "keep.txt", "keep\n");
        let a = write_text(&fx.root, "sub/a.txt", "base\n");
        let b = write_text(&fx.root, "sub/b.txt", "base\n");
        let doc_a = app.open_document(p, &a).unwrap();
        app.document_edited(doc_a, "A\n").unwrap();
        let (fake_b, source_b, sink_b) = hooked_pair(2220, "base\n");
        let doc_b = app.open_document_shared(p, &b, &OpenOpts::default(), source_b.clone(), sink_b).unwrap();
        fake_b.insert_utf16(0, "B ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        super::w54::arm_after_pending_guard(&source_b);
        let dir = fx.root.join("sub");
        let err = app.delete_file(p, &dir, DirtyPolicy::SaveAll).map_err(|e| (e.code, e.message.clone()));
        let fired = source_b.fired.load(Ordering::SeqCst);
        check(
            failures,
            "attack-w58-delete-file-folder-saveall-two-docs-one-dirtied-during-write-keeps-folder-and-docs",
            fired == 1 && err.as_ref().err().map(|(c, _)| *c == ErrorCode::Conflict).unwrap_or(false) && dir.exists() && a.exists() && b.exists() && app.document(doc_a).is_ok() && app.document(doc_b).is_ok() && disk_text(&a) == "A\n" && disk_text(&b) == "B base\nX",
            format!("fired={fired} err={err:?} dir_exists={} a={:?} b={:?} open_a={} open_b={} dirty_a={} dirty_b={}",
                dir.exists(), disk_text(&a), disk_text(&b), app.document(doc_a).is_ok(), app.document(doc_b).is_ok(), dirty_of(&app, doc_a), dirty_of(&app, doc_b)),
        );
    }
    // delete_project with dirty docs and after a refused SaveAll close.
    {
        let (fx, app, p, path) = quiet_project("w58-delete-project", "a.txt", "base\n");
        let (fake, source, sink) = hooked_pair(2230, "base\n");
        let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink).unwrap();
        fake.insert_utf16(0, "TYPED ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        super::w54::arm_after_pending_guard(&source);
        let refused = app.close_project(p, DirtyPolicy::SaveAll).map_err(|e| e.code);
        let after_refusal_open = app.document(doc).is_ok();
        let deleted = app.delete_project(p, true).map_err(|e| e.code);
        let doc_gone = app.document(doc).is_err();
        let root_gone = !fx.root.exists();
        check(
            failures,
            "attack-w58-delete-project-with-a-doc-dirtied-during-saveall-removes-project-and-doc-handles",
            refused == Err(ErrorCode::Conflict) && after_refusal_open && deleted == Ok(()) && doc_gone && root_gone,
            format!("refused={refused:?} after_refusal_open={after_refusal_open} deleted={deleted:?} doc_gone={doc_gone} root_gone={root_gone} text={:?}", fake.text()),
        );
    }
}

fn shared_save_drain_attacks(failures: &mut Vec<String>) {
    // save_as with a keystroke at the pending guard: same W55-05 defect?
    {
        let (_fx, app, p, path) = quiet_project("w58-saveas-guard", "a.txt", "base\n");
        let (fake, source, sink) = hooked_pair(2300, "base\n");
        let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source.clone(), sink).unwrap();
        fake.insert_utf16(0, "TYPED ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        source.arm.store(true, Ordering::SeqCst);
        let target = _fx.root.join("b.txt");
        let res = app.save_as(p, doc, &target, false).map(|r| r.path).map_err(|e| (e.code, e.message.clone()));
        let fired = source.fired.load(Ordering::SeqCst);
        let info = app.document(doc).unwrap();
        let text = app.document_text(doc).unwrap_or_default();
        check(
            failures,
            "attack-w58-shared-save-as-keystroke-at-pending-guard-saves-instead-of-headless-refusal",
            fired == 1 && res.as_ref().map(|q| q == &target).unwrap_or(false) && disk_text(&target) == "TYPED base\n" && info.dirty && text == "TYPED base\nX" && !_fx.root.join("b2.txt").exists(),
            format!("fired={fired} res_err={:?} dirty={} text={text:?} target_disk={:?} path_after={:?}",
                res.as_ref().err().map(|(c, m)| (*c, m.chars().take(110).collect::<String>())),
                info.dirty, disk_text(&target), info.path.file_name().unwrap().to_string_lossy()),
        );
        // Retry succeeds after draining, saving the keystroke to the target.
        let retry = app.save_as(p, doc, &target, true).map(|r| r.path).map_err(|e| e.code);
        let info2 = app.document(doc).unwrap();
        check(
            failures,
            "control-w58-shared-save-as-retry-after-refusal-writes-the-keystroke",
            retry.as_ref().map(|q| q == &target).unwrap_or(false) && !info2.dirty && disk_text(&target) == "TYPED base\nX",
            format!("retry={retry:?} dirty={} target_disk={:?}", info2.dirty, disk_text(&target)),
        );
    }
    // save_document with a keystroke at mark_saved_current (after the guard): dirty stays, single write.
    {
        let (_fx, app, p, path) = quiet_project("w58-savehook-mark", "a.txt", "base\n");
        let (fake, source, sink, fired) = trigger_pair(2310, "base\n", vec![(2, 'X')]);
        let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).unwrap();
        fake.insert_utf16(0, "TYPED ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        let res = app.save_document(doc).map(|r| (r.revision, r.bytes_written)).map_err(|e| e.code);
        let info = app.document(doc).unwrap();
        let text = app.document_text(doc).unwrap_or_default();
        check(
            failures,
            "attack-w58-shared-save-keystroke-at-mark-saved-current-stays-dirty-and-writes-once",
            fired.load(Ordering::SeqCst) == 1 && res == Ok((Revision(1), "TYPED base\n".len() as u64)) && info.dirty && text == "TYPED base\nX" && disk_text(&path) == "TYPED base\n",
            format!("fired={} res={res:?} dirty={} text={text:?} disk={:?}", fired.load(Ordering::SeqCst), info.dirty, disk_text(&path)),
        );
        let again = app.save_document(doc).map(|r| r.revision).map_err(|e| e.code);
        check(
            failures,
            "control-w58-shared-save-next-save-writes-the-keystroke",
            again == Ok(Revision(2)) && !dirty_of(&app, doc) && disk_text(&path) == "TYPED base\nX",
            format!("again={again:?} disk={:?}", disk_text(&path)),
        );
    }
    // save_as keystroke during its write: stays dirty at target.
    {
        let (_fx, app, p, path) = quiet_project("w58-saveas-write", "a.txt", "base\n");
        let (fake, source, sink, fired) = trigger_pair(2320, "base\n", vec![(2, 'X')]);
        let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).unwrap();
        fake.insert_utf16(0, "TYPED ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        let target = _fx.root.join("b.txt");
        let res = app.save_as(p, doc, &target, false).map(|r| r.path).map_err(|e| e.code);
        let info = app.document(doc).unwrap();
        let text = app.document_text(doc).unwrap_or_default();
        check(
            failures,
            "attack-w58-shared-save-as-keystroke-during-its-write-stays-dirty-at-the-new-path",
            fired.load(Ordering::SeqCst) == 1 && res.as_ref().map(|q| q == &target).unwrap_or(false) && info.path == target && info.dirty && text == "TYPED base\nX" && disk_text(&target) == "TYPED base\n" && disk_text(&path) == "base\n",
            format!("fired={} res={res:?} path={:?} dirty={} text={text:?} target_disk={:?}", fired.load(Ordering::SeqCst), info.path.file_name().unwrap().to_string_lossy(), info.dirty, disk_text(&target)),
        );
    }
    // save_document typing during write: exactly one write per call, retry writes latest.
    {
        let (_fx, app, p, path) = quiet_project("w58-save-once", "a.txt", "base\n");
        let (fake, source, sink, fired) = trigger_pair(2330, "base\n", vec![(1, 'X'), (3, 'Y')]);
        let doc = app.open_document_shared(p, &path, &OpenOpts::default(), source, sink).unwrap();
        fake.insert_utf16(0, "TYPED ").unwrap();
        let _ = app.poll_events(Duration::ZERO);
        let r1 = app.save_document(doc).map(|r| (r.revision, r.bytes_written)).map_err(|e| e.code);
        let first_disk = disk_text(&path);
        let first_text = app.document_text(doc).unwrap_or_default();
        let first_dirty = fake.is_dirty();
        let r2 = app.save_document(doc).map(|r| (r.revision, r.bytes_written)).map_err(|e| e.code);
        let second_disk = disk_text(&path);
        let second_text = app.document_text(doc).unwrap_or_default();
        check(
            failures,
            "attack-w58-shared-save-two-sequential-keystrokes-write-once-each-and-stay-dirty",
            fired.load(Ordering::SeqCst) == 2 && r1 == Ok((Revision(1), "TYPED base\n".len() as u64)) && first_disk == "TYPED base\n" && first_text == "TYPED base\nX" && first_dirty && r2 == Ok((Revision(2), "TYPED base\nX".len() as u64)) && second_disk == "TYPED base\nX" && second_text == "TYPED base\nXY" && dirty_of(&app, doc) && disk_text(&path) == "TYPED base\nX",
            format!("fired={} r1={r1:?} first_disk={first_disk:?} first_text={first_text:?} first_dirty={first_dirty} r2={r2:?} second_disk={second_disk:?} second_text={second_text:?} final_disk={:?}", fired.load(Ordering::SeqCst), disk_text(&path)),
        );
    }
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let filter = |name: &str| only.as_deref().is_none_or(|o| o == "w58" || name.contains(o));
    if filter("backup") {
        backup_variants(failures);
        genuine_rename_real_watcher(failures);
        api_rename_to_backup_shape(failures);
        backup_rename_split_and_timing(failures);
        backup_rename_shared(failures);
    }
    if filter("watcher") {
        watcher_retarget_attacks(failures);
    }
    if filter("ignore") {
        ignore_component_attacks(failures);
    }
    if filter("saveall") {
        save_all_attacks(failures);
    }
    if filter("drain") {
        shared_save_drain_attacks(failures);
    }
}