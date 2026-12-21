use super::*;
use scode_workspace::{FsEvent, FsEventKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct Snap {
    path: PathBuf,
    view: ConflictView,
    dirty: bool,
    text: String,
    deleted: bool,
    disk_hash: u64,
}

fn snap(app: &App, doc: DocHandle) -> Snap {
    let info = app.document(doc).expect("info");
    let fs = seam::file_state(app, doc).expect("file state");
    Snap {
        path: info.path.clone(),
        view: info.conflict,
        dirty: info.dirty,
        text: app.document_text(doc).unwrap_or_default(),
        deleted: fs.deleted,
        disk_hash: fs.disk_hash,
    }
}

fn relp(p: &Path, root: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

type Ev = (FsEventKind, PathBuf, Option<PathBuf>);

fn renamed(from: &Path, to: &Path) -> Ev {
    (FsEventKind::Renamed, to.to_path_buf(), Some(from.to_path_buf()))
}

fn removed(p: &Path) -> Ev {
    (FsEventKind::Removed, p.to_path_buf(), None)
}

fn created(p: &Path) -> Ev {
    (FsEventKind::Created, p.to_path_buf(), None)
}

fn modified(p: &Path) -> Ev {
    (FsEventKind::Modified, p.to_path_buf(), None)
}

fn drain(app: &App, ms: u64) -> Vec<AppEvent> {
    let deadline = Instant::now() + Duration::from_millis(ms);
    let mut all = Vec::new();
    while Instant::now() < deadline {
        all.extend(app.poll_events(Duration::from_millis(20)));
    }
    all
}

fn offers_in(out: &[AppEvent], doc: DocHandle) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::MoveCandidates { doc: d, .. } if *d == doc))
        .count()
}

fn has_rescan(out: &[AppEvent]) -> bool {
    out.iter()
        .any(|e| matches!(e, AppEvent::RescanNeeded { .. }))
}

fn reloads_in(out: &[AppEvent], doc: DocHandle) -> usize {
    out.iter()
        .filter(|e| matches!(e, AppEvent::DocumentReloaded { doc: d, .. } if *d == doc))
        .count()
}

fn views_in(out: &[AppEvent], doc: DocHandle) -> Vec<ConflictView> {
    out.iter()
        .filter_map(|e| match e {
            AppEvent::Conflict { doc: d, view } if *d == doc => Some(*view),
            _ => None,
        })
        .collect()
}

fn hash_of(path: &Path) -> u64 {
    hash_bytes(&std::fs::read(path).unwrap_or_default())
}

struct Open {
    fx: Fx,
    root: PathBuf,
    app: App,
    p: ProjectHandle,
}

fn open_project(label: &str, files: &[(&str, &str)]) -> Open {
    let fx = fixture(label);
    for (rel, text) in files {
        write(&fx.root, rel, text);
    }
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    super::w66::wait_watcher_installed(&app, p);
    let _ = drain(&app, 250);
    Open {
        root: fx.root.clone(),
        fx,
        app,
        p,
    }
}

fn open_doc(o: &Open, rel: &str, edit: Option<&str>) -> DocHandle {
    let path = o.root.join(rel);
    let doc = o.app.open_document(o.p, &path).expect("open doc");
    if let Some(text) = edit {
        o.app.document_edited(doc, text).unwrap();
    }
    doc
}

fn poll_queued(o: &Open) -> (Vec<AppEvent>, usize) {
    let mut polls = 0usize;
    let mut out = Vec::new();
    while seam::pending_len(&o.app, o.p) > 0 {
        polls += 1;
        out.extend(o.app.poll_events(Duration::from_millis(20)));
    }
    (out, polls)
}

fn kept_after_deletion(o: &Open, doc: DocHandle, rel: &str) -> Vec<AppEvent> {
    let path = o.root.join(rel);
    std::fs::remove_file(&path).unwrap();
    let out = drain(&o.app, 900);
    o.app
        .resolve_conflict(doc, ConflictResolution::KeepMine)
        .expect("keep mine");
    let s = snap(&o.app, doc);
    assert!(
        s.deleted && s.view == ConflictView::Clean,
        "fixture: {rel} deleted and consented before the batch, got {s:?}"
    );
    out
}

fn save_inside_the_window(failures: &mut Vec<String>) {
    {
        let o = open_project(
            "w75a-sibling-read",
            &[("a.txt", "OLD\n"), ("b.txt", "B\n")],
        );
        let a = open_doc(&o, "a.txt", Some("USER\n"));
        let b = open_doc(&o, "b.txt", None);
        let (pa, pb) = (o.root.join("a.txt"), o.root.join("b.txt"));
        std::fs::write(&pa, "EXT\n").unwrap();
        let hook = seam74::install_fs_hook(&o.app);
        assert!(seam74::before_read_save(&hook, &o.app, &pb, a));
        seam::queue_batch(&o.app, o.p, &[modified(&pa), modified(&pb)]);
        let out = o.app.poll_events(Duration::from_millis(20));
        let s = snap(&o.app, a);
        let disk = disk_text(&pa);
        let echo = drain(&o.app, 1200);
        let s2 = snap(&o.app, a);
        check(
            failures,
            "w75a-a-save-landing-after-the-documents-own-stale-read-during-a-siblings-read-is-never-reverted",
            s.text == "USER\n"
                && s.view == ConflictView::Clean
                && !s.dirty
                && s.disk_hash == hash_of(&pa)
                && reloads_in(&out, a) == 0
                && s2.text == "USER\n"
                && disk == "USER\n",
            format!(
                "after_poll text={:?} disk={disk:?} view={:?} dirty={} disk_hash_matches={} | after_echo text={:?} view={:?} events={} | {}",
                s.text,
                s.view,
                s.dirty,
                s.disk_hash == hash_of(&pa),
                s2.text,
                s2.view,
                short(&out, a),
                short(&echo, a)
            ),
        );
    }

    {
        let o = open_project(
            "w75a-same-bytes-save",
            &[("a.txt", "OLD\n")],
        );
        let a = open_doc(&o, "a.txt", Some("USER\n"));
        o.app.document_edited(a, "OLD\n").unwrap();
        let pa = o.root.join("a.txt");
        let before = snap(&o.app, a);
        std::fs::write(&pa, "EXT\n").unwrap();
        let hook = seam74::install_fs_hook(&o.app);
        assert!(seam74::before_read_save(&hook, &o.app, &pa, a));
        seam::queue_batch(&o.app, o.p, &[modified(&pa)]);
        let out = o.app.poll_events(Duration::from_millis(20));
        let s = snap(&o.app, a);
        let echo = drain(&o.app, 1200);
        let s2 = snap(&o.app, a);
        check(
            failures,
            "w75a-a-same-bytes-save-inside-the-window-is-never-reverted-by-the-stale-read",
            s.text == "OLD\n"
                && s.view == ConflictView::Clean
                && !s.dirty
                && reloads_in(&out, a) == 0
                && s2.text == "OLD\n"
                && disk_text(&pa) == "OLD\n"
                && s.disk_hash == before.disk_hash,
            format!(
                "after_poll text={:?} disk={:?} view={:?} dirty={} | after_echo text={:?} events={} | {}",
                s.text,
                disk_text(&pa),
                s.view,
                s.dirty,
                s2.text,
                short(&out, a),
                short(&echo, a)
            ),
        );
    }

    {
        let o = open_project(
            "w75a-scan-window",
            &[("a.txt", "OLD\n"), ("b.txt", "B\n"), ("c.txt", "B\n")],
        );
        let a = open_doc(&o, "a.txt", Some("USER\n"));
        let b = open_doc(&o, "b.txt", None);
        let (pa, pb) = (o.root.join("a.txt"), o.root.join("b.txt"));
        let _ = kept_after_deletion(&o, a, "a.txt");
        std::fs::remove_file(&pb).unwrap();
        let hook = seam75::install_fs_hook(&o.app);
        hook.save_after_listing_of(&o.root, a);
        seam::queue_batch(&o.app, o.p, &[removed(&pa), removed(&pb)]);
        let (out, polls) = poll_queued(&o);
        let (sa, sb) = (snap(&o.app, a), snap(&o.app, b));
        let echo = drain(&o.app, 1200);
        let sa2 = snap(&o.app, a);
        check(
            failures,
            "w75a-a-consented-save-landing-during-the-candidate-scan-does-not-re-delete-the-saved-document",
            sa.text == "USER\n"
                && !sa.deleted
                && sa.view == ConflictView::Clean
                && offers_in(&out, a) == 0
                && !views_in(&out, a).contains(&ConflictView::DeletedOnDisk)
                && sa2.text == "USER\n"
                && hook.fired() == 1
                && hook.skipped() == 0
                && sb.view == ConflictView::DeletedOnDisk
                && offers_in(&out, b) == 1,
            format!(
                "a_text={:?} a_deleted={} a_view={:?} a_offers={} a_views={:?} b_view={:?} b_offers={} fired={} skipped={} polls={polls} | after_echo a_text={:?} a_view={:?} | {} | {}",
                sa.text,
                sa.deleted,
                sa.view,
                offers_in(&out, a),
                views_in(&out, a),
                sb.view,
                offers_in(&out, b),
                hook.fired(),
                hook.skipped(),
                sa2.text,
                sa2.view,
                short(&out, a),
                short(&echo, a)
            ),
        );
    }

    {
        let o = open_project("w75c-reconcile-heal", &[("a.txt", "OLD\n")]);
        let a = open_doc(&o, "a.txt", Some("USER\n"));
        let pa = o.root.join("a.txt");
        let _ = kept_after_deletion(&o, a, "a.txt");
        std::fs::write(&pa, "EXT\n").unwrap();
        let hook = seam74::install_fs_hook(&o.app);
        assert!(seam74::before_read_save(&hook, &o.app, &pa, a));
        let changed = o.app.reconcile_moves().expect("reconcile");
        let s = snap(&o.app, a);
        let out = drain(&o.app, 1200);
        let s2 = snap(&o.app, a);
        check(
            failures,
            "w75c-a-save-landing-during-the-unlocked-reconcile-heal-read-is-never-reverted",
            s.text == "USER\n"
                && s.view == ConflictView::Clean
                && !s.dirty
                && s.disk_hash == hash_of(&pa)
                && reloads_in(&out, a) == 0
                && !matches!(views_in(&out, a).as_slice(), [ConflictView::ChangedOnDisk, ..])
                && s2.text == "USER\n"
                && disk_text(&pa) == "USER\n",
            format!(
                "changed={changed} after_reconcile text={:?} view={:?} dirty={} disk={:?} | after_drain text={:?} view={:?} events={}",
                s.text,
                s.view,
                s.dirty,
                disk_text(&pa),
                s2.text,
                s2.view,
                short(&out, a)
            ),
        );
    }
}

fn chunk_boundaries(failures: &mut Vec<String>) {
    for lead in [0usize, 255] {
        let o = open_project("w75b-chain-chunk", &[("d/f.txt", "F\n")]);
        let da = open_doc(&o, "d/f.txt", None);
        let (d, e, x) = (o.root.join("d"), o.root.join("e"), o.root.join("x.txt"));
        std::fs::rename(&d, &e).unwrap();
        std::fs::rename(e.join("f.txt"), &x).unwrap();
        let mut queued: Vec<Ev> = Vec::new();
        for i in 0..lead {
            let filler = write(&o.root, &format!("n{i:03}.txt"), "n\n");
            queued.push(created(&filler));
        }
        queued.push(renamed(&d, &e));
        queued.push(renamed(&e.join("f.txt"), &x));
        seam::queue_batch(&o.app, o.p, &queued);
        let (out, polls) = poll_queued(&o);
        let s = snap(&o.app, da);
        check(
            failures,
            &format!(
                "w75b-folder-then-file-rename-straddling-the-256-event-poll-chunk-lands-the-document-on-its-final-file-lead-{lead}"
            ),
            s.path == x
                && s.view == ConflictView::Clean
                && s.text == "F\n"
                && !has_rescan(&out)
                && offers_in(&out, da) == 0
                && reloads_in(&out, da) == 0,
            format!(
                "events={} polls={} a_doc={} a_view={:?} a_text={:?} events_out={}",
                queued.len(),
                polls,
                relp(&s.path, &o.root),
                s.view,
                s.text,
                short(&out, da)
            ),
        );
    }

    {
        let o = open_project(
            "w75b-rotation-chunk",
            &[("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")],
        );
        let da = open_doc(&o, "a.txt", None);
        let db = open_doc(&o, "b.txt", None);
        let dc = open_doc(&o, "c.txt", None);
        let (a, b, c, t) = (
            o.root.join("a.txt"),
            o.root.join("b.txt"),
            o.root.join("c.txt"),
            o.root.join("t"),
        );
        std::fs::rename(&a, &t).unwrap();
        std::fs::rename(&b, &a).unwrap();
        std::fs::rename(&c, &b).unwrap();
        std::fs::rename(&t, &c).unwrap();
        let coalesced: Vec<Ev> = scode_workspace::coalesce(&[
            FsEvent::renamed(&a, &t),
            FsEvent::renamed(&b, &a),
            FsEvent::renamed(&c, &b),
            FsEvent::renamed(&t, &c),
        ])
        .into_iter()
        .map(|ev| (ev.kind, ev.path, ev.old_path))
        .collect();
        info("w75b-rotation-coalesced", format!("{coalesced:?}"));
        let mut queued: Vec<Ev> = Vec::new();
        for i in 0..255 {
            let filler = write(&o.root, &format!("n{i:03}.txt"), "n\n");
            queued.push(created(&filler));
        }
        queued.extend(coalesced.iter().cloned());
        seam::queue_batch(&o.app, o.p, &queued);
        let (out, polls) = poll_queued(&o);
        let (sa, sb, sc) = (
            snap(&o.app, da),
            snap(&o.app, db),
            snap(&o.app, dc),
        );
        check(
            failures,
            "w75b-three-way-rotation-straddling-the-256-event-poll-chunk-keeps-each-document-on-its-own-file",
            sa.path == c
                && sa.text == "A\n"
                && sb.path == a
                && sb.text == "B\n"
                && sc.path == b
                && sc.text == "C\n"
                && sa.view == ConflictView::Clean
                && sb.view == ConflictView::Clean
                && sc.view == ConflictView::Clean,
            format!(
                "coalesced={coalesced:?} events={} polls={} a_doc={} a_text={:?} b_doc={} b_text={:?} c_doc={} c_text={:?} events_out=[{}][{}][{}]",
                queued.len(),
                polls,
                relp(&sa.path, &o.root),
                sa.text,
                relp(&sb.path, &o.root),
                sb.text,
                relp(&sc.path, &o.root),
                sc.text,
                short(&out, da),
                short(&out, db),
                short(&out, dc)
            ),
        );
    }
}

fn jetbrains_depth(failures: &mut Vec<String>) {
    let o = open_project("w75d-jetbrains-depth", &[("d/f.txt", "V1\n")]);
    let doc = open_doc(&o, "d/f.txt", None);
    let f = o.root.join("d/f.txt");
    let old = o.root.join("d/f.txt___jb_old___");
    let tmp = o.root.join("d/f.txt___jb_tmp___");
    std::fs::rename(&f, &old).unwrap();
    std::fs::write(&tmp, "V2\n").unwrap();
    std::fs::rename(&tmp, &f).unwrap();
    let out1 = seam::inject_batch(
        &o.app,
        o.p,
        &[renamed(&f, &old), renamed(&tmp, &f)],
    );
    std::fs::remove_file(&old).unwrap();
    let out2 = seam::inject_batch(&o.app, o.p, &[removed(&old)]);
    let s = snap(&o.app, doc);
    check(
        failures,
        "w75d-jetbrains-safe-write-in-a-subdirectory-keeps-the-document-on-the-real-file",
        s.path == f && s.view == ConflictView::Clean && s.text == "V2\n",
        format!(
            "path={} view={:?} text={:?} disk_f={:?} events=[{}][{}]",
            relp(&s.path, &o.root),
            s.view,
            s.text,
            disk_text(&f),
            short(&out1, doc),
            short(&out2, doc)
        ),
    );
}

pub fn run_all(failures: &mut Vec<String>, only: &Option<String>) {
    let o = only.as_deref().unwrap_or("w75");
    let all = o == "w75" || o == "w75all";
    if all || o.contains("w75a") || o.contains("w75c") {
        save_inside_the_window(failures);
    }
    if all || o.contains("w75b") {
        chunk_boundaries(failures);
    }
    if all || o.contains("w75d") {
        jetbrains_depth(failures);
    }
}
