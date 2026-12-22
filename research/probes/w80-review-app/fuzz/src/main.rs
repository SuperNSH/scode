
use scode_app::{
    App, AppConfig, AppEvent, ConflictResolution, DirtyPolicy, DocHandle, ProjectHandle,
    TrustDecision,
};
use scode_workspace::ConflictView;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn lcg(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state >> 33
}

#[derive(Clone)]
struct Model {
    handle: DocHandle,
    rel: PathBuf,
    mirror: String,
    disk: Option<String>,
    dirty: bool,
    deleted: bool,
    changed: bool,
    consented: bool,
}

impl Model {
    fn expected_view(&self) -> ConflictView {
        if self.consented && !self.changed {
            ConflictView::Clean
        } else if self.deleted {
            ConflictView::DeletedOnDisk
        } else if self.changed {
            ConflictView::ChangedOnDisk
        } else {
            ConflictView::Clean
        }
    }
}

struct Ctx {
    app: App,
    project: ProjectHandle,
    root: PathBuf,
    storage: PathBuf,
    docs: Vec<Model>,
    violations: usize,
    counts: [usize; 12],
    follows: usize,
    op_seq: usize,
}

const OP_NAMES: [&str; 12] = [
    "edit",
    "save",
    "ext_write_same",
    "ext_write_changed",
    "ext_delete",
    "ext_recreate",
    "ext_rename_file",
    "api_rename_file",
    "folder_rename",
    "keep_mine",
    "reload",
    "edit2",
];

fn canon_suffix(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

impl Ctx {
    fn settle(&self) {
        self.settle_quiet(40);
    }

    fn settle_quiet(&self, quiet_batches: u32) {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut empties = 0u32;
        while Instant::now() < deadline {
            let batch = self.app.poll_events(Duration::from_millis(5));
            if batch.is_empty() {
                empties += 1;
                if empties >= quiet_batches {
                    return;
                }
            } else {
                empties = 0;
            }
        }
        eprintln!("SETTLE-TIMEOUT trial op_seq={}", self.op_seq);
    }

    fn wait_index_complete(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            let batch = self.app.poll_events(Duration::from_millis(5));
            if batch.iter().any(|ev| {
                matches!(
                    ev,
                    AppEvent::IndexReady {
                        complete: true,
                        ..
                    }
                )
            }) {
                return;
            }
        }
    }

    /// W71 UI contract: the app may have observed a removal without an
    /// explicit rename (spawn-to-watch gap, debouncer-lost Both) while the
    /// model knows the file exists at `rel`. The UI reconciles on
    /// `RescanNeeded`, then follows the offered candidate explicitly.
    fn recover_move(&mut self, idx: usize, where_: &str) {
        let handle = self.docs[idx].handle;
        let target = self.abs(&self.docs[idx].rel.clone());
        let _ = self.app.reconcile_moves();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut offered = false;
        while Instant::now() < deadline && !offered {
            for ev in self.app.poll_events(Duration::from_millis(20)) {
                if let AppEvent::MoveCandidates { doc, candidates } = &ev {
                    if *doc == handle && candidates.iter().any(|c| c.path == target) {
                        offered = true;
                    }
                }
            }
        }
        if !offered {
            self.violations += 1;
            eprintln!(
                "VIOLATION {where_} move never offered doc {:?} target={}",
                handle,
                target.display()
            );
            return;
        }
        match self.app.follow_move(handle, &target) {
            Ok(()) => {
                self.follows += 1;
                if self.docs[idx].dirty {
                    self.docs[idx].changed = true;
                    self.docs[idx].consented = false;
                }
                self.settle_quiet(10);
            }
            Err(e) => {
                self.violations += 1;
                eprintln!("VIOLATION {where_} follow_move err {e:?}");
            }
        }
    }

    fn check(&mut self, where_: &str) {
        let paths: Vec<String> = self
            .docs
            .iter()
            .map(|m| {
                self.app
                    .document(m.handle)
                    .map(|i| canon_suffix(&i.path))
                    .unwrap_or_default()
            })
            .collect();
        if paths
            .iter()
            .any(|p| paths.iter().filter(|q| *q == p).count() > 1)
        {
            self.violations += 1;
            eprintln!("VIOLATION {where_} OneDocPerPath paths={paths:?}");
        }
        for idx in 0..self.docs.len() {
            let m = &self.docs[idx];
            let model_path = canon_suffix(&m.rel);
            let app_path = self
                .app
                .document(m.handle)
                .map(|i| canon_suffix(&i.path))
                .unwrap_or_default();
            if m.disk.is_some() && !app_path.ends_with(&model_path) {
                self.recover_move(idx, where_);
            }
            let m = &self.docs[idx];
            let info = match self.app.document(m.handle) {
                Ok(i) => i,
                Err(e) => {
                    self.violations += 1;
                    eprintln!("VIOLATION {where_} doc {:?} document() err {e:?}", m.handle);
                    continue;
                }
            };
            let path_s = canon_suffix(&info.path);
            let rel_s = canon_suffix(&m.rel);
            if !path_s.ends_with(&rel_s) {
                self.violations += 1;
                eprintln!(
                    "VIOLATION {where_} path doc {:?} left={path_s} right=rel {rel_s}",
                    m.handle
                );
            }
            let text = self.app.document_text(m.handle).unwrap_or_default();
            if text != m.mirror {
                self.violations += 1;
                eprintln!(
                    "VIOLATION {where_} mirror doc {:?} left={text:?} right={:?}",
                    m.handle, m.mirror
                );
            }
            if info.dirty != m.dirty {
                self.violations += 1;
                eprintln!(
                    "VIOLATION {where_} dirty doc {:?} left={} right={} mirror={:?} disk={:?}",
                    m.handle, info.dirty, m.dirty, m.mirror, m.disk
                );
            }
            let view = m.expected_view();
            if info.conflict != view {
                self.violations += 1;
                eprintln!(
                    "VIOLATION {where_} conflict doc {:?} left={:?} right={view:?} dirty={} deleted={} changed={} consented={}",
                    m.handle, info.conflict, m.dirty, m.deleted, m.changed, m.consented
                );
            }
        }
    }

    fn abs(&self, rel: &Path) -> PathBuf {
        self.root.join(rel)
    }

    fn ext_write(&mut self, idx: usize, content: String) {
        let (old_disk, dirty, was_deleted) = {
            let m = &self.docs[idx];
            (m.disk.clone(), m.dirty, m.deleted)
        };
        let path = self.abs(&self.docs[idx].rel.clone());
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&path, &content).expect("ext write");
        let same = old_disk.as_deref() == Some(content.as_str());
        let m = &mut self.docs[idx];
        m.disk = Some(content.clone());
        if same {
            if was_deleted {
                m.deleted = false;
                m.changed = dirty;
            }
        } else if dirty {
            m.changed = true;
            m.deleted = false;
            m.consented = false;
        } else {
            m.mirror = content;
            m.deleted = false;
            m.changed = false;
            m.consented = false;
        }
    }
}

fn run_trial(
    seed: u64,
    trial: usize,
    ops: usize,
    base: &Path,
) -> (usize, [usize; 12], usize, usize) {
    let mut st = seed ^ (trial as u64).wrapping_mul(0x9e3779b97f4a7c15);
    if st == 0 {
        st = 0x1234_5678;
    }
    let dir = base.join(format!("trial-{trial}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("proj");
    let storage = dir.join("storage");
    std::fs::create_dir_all(root.join("sub")).expect("root sub");
    std::fs::create_dir_all(&storage).expect("storage");
    std::fs::write(root.join("a.txt"), "alpha\n").expect("a");
    std::fs::write(root.join("sub/c.txt"), "charlie\n").expect("c");
    let app = App::new(AppConfig::with_storage_root(storage.clone())).expect("app");
    let project = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("open project");
    let ha = app.open_document(project, &root.join("a.txt")).expect("open a");
    let hc = app
        .open_document(project, &root.join("sub/c.txt"))
        .expect("open c");
    let mut ctx = Ctx {
        app,
        project,
        root: root.clone(),
        storage: storage.clone(),
        docs: vec![
            Model {
                handle: ha,
                rel: PathBuf::from("a.txt"),
                mirror: "alpha\n".into(),
                disk: Some("alpha\n".into()),
                dirty: false,
                deleted: false,
                changed: false,
                consented: false,
            },
            Model {
                handle: hc,
                rel: PathBuf::from("sub/c.txt"),
                mirror: "charlie\n".into(),
                disk: Some("charlie\n".into()),
                dirty: false,
                deleted: false,
                changed: false,
                consented: false,
            },
        ],
        violations: 0,
        counts: [0; 12],
        follows: 0,
        op_seq: 0,
    };
    ctx.wait_index_complete();
    ctx.settle_quiet(300);
    ctx.check("setup");
    let mut counter = 0u64;
    for seq in 0..ops {
        ctx.op_seq = seq;
        let op = (lcg(&mut st) % 12) as usize;
        let idx = (lcg(&mut st) % 2) as usize;
        ctx.counts[op] += 1;
        if std::env::var_os("W73_DEBUG_WATCH").is_some() {
            eprintln!("OP seq={seq} {} idx={idx} rel0={:?} rel1={:?} disk0={:?} disk1={:?} del0={} del1={}", OP_NAMES[op], ctx.docs[0].rel, ctx.docs[1].rel, ctx.docs[0].disk.is_some(), ctx.docs[1].disk.is_some(), ctx.docs[0].deleted, ctx.docs[1].deleted);
        }
        match op {
            0 | 11 => {
                counter += 1;
                let m = &mut ctx.docs[idx];
                let new_text = format!("{}edit{counter}\n", m.mirror);
                m.mirror = new_text.clone();
                m.dirty = true;
                let handle = m.handle;
                if let Err(e) = ctx.app.document_edited(handle, &new_text) {
                    ctx.violations += 1;
                    eprintln!("VIOLATION edit err {e:?}");
                }
            }
            1 => {
                let (handle, mirror) = (ctx.docs[idx].handle, ctx.docs[idx].mirror.clone());
                match ctx.app.save_document(handle) {
                    Ok(_) => {
                        let m = &mut ctx.docs[idx];
                        m.disk = Some(mirror);
                        m.dirty = false;
                        m.deleted = false;
                        m.changed = false;
                        m.consented = false;
                    }
                    Err(_) => {}
                }
            }
            2 => {
                if let Some(cur) = ctx.docs[idx].disk.clone() {
                    ctx.ext_write(idx, cur);
                }
            }
            3 => {
                counter += 1;
                ctx.ext_write(idx, format!("external{counter}\n"));
            }
            4 => {
                if ctx.docs[idx].disk.is_some() {
                    let path = ctx.abs(&ctx.docs[idx].rel.clone());
                    let _ = std::fs::remove_file(&path);
                    let m = &mut ctx.docs[idx];
                    m.disk = None;
                    m.deleted = true;
                    if m.dirty {
                        m.changed = true;
                        m.consented = false;
                    }
                }
            }
            5 => {
                counter += 1;
                let content = if ctx.docs[idx].dirty {
                    ctx.docs[idx]
                        .disk
                        .clone()
                        .unwrap_or_else(|| format!("recreated{counter}\n"))
                } else {
                    format!("recreated{counter}\n")
                };
                ctx.ext_write(idx, content);
            }
            6 => {
                if ctx.docs[idx].disk.is_some() {
                    counter += 1;
                    let old_rel = ctx.docs[idx].rel.clone();
                    let stem = old_rel.file_stem().unwrap().to_string_lossy().into_owned();
                    let ext = old_rel.extension().unwrap().to_string_lossy().into_owned();
                    let dir_name = old_rel.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                    let new_rel = dir_name.join(format!("{stem}{counter}.{ext}"));
                    match std::fs::rename(ctx.abs(&old_rel), ctx.abs(&new_rel)) {
                        Ok(_) => ctx.docs[idx].rel = new_rel,
                        Err(e) => {
                            ctx.violations += 1;
                            eprintln!("VIOLATION ext rename fs err {e:?}");
                        }
                    }
                }
            }
            7 => {
                if ctx.docs[idx].disk.is_some() {
                    counter += 1;
                    let old_rel = ctx.docs[idx].rel.clone();
                    let stem = old_rel.file_stem().unwrap().to_string_lossy().into_owned();
                    let ext = old_rel.extension().unwrap().to_string_lossy().into_owned();
                    let dir_name = old_rel.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                    let new_rel = dir_name.join(format!("{stem}api{counter}.{ext}"));
                    let (from, to) = (ctx.abs(&old_rel), ctx.abs(&new_rel));
                    match ctx.app.rename_file(ctx.project, &from, &to) {
                        Ok(_) => ctx.docs[idx].rel = new_rel,
                        Err(e) => {
                            ctx.violations += 1;
                            eprintln!("VIOLATION api rename err {e:?}");
                        }
                    }
                }
            }
            8 => {
                counter += 1;
                let sub_idx = 1usize;
                let prefix = ctx.docs[sub_idx]
                    .rel
                    .parent()
                    .unwrap()
                    .to_path_buf();
                let new_prefix = PathBuf::from(format!("folder{counter}"));
                let from = ctx.abs(&prefix);
                let to = ctx.abs(&new_prefix);
                if from.exists() {
                    let file_name = ctx.docs[sub_idx]
                        .rel
                        .file_name()
                        .map(|f| f.to_owned())
                        .unwrap_or_else(|| std::ffi::OsString::from("c.txt"));
                    match std::fs::rename(&from, &to) {
                        Ok(_) => ctx.docs[sub_idx].rel = new_prefix.join(file_name),
                        Err(e) => {
                            ctx.violations += 1;
                            eprintln!("VIOLATION folder rename fs err {e:?}");
                        }
                    }
                }
            }
            9 => {
                let (handle, applicable) = (
                    ctx.docs[idx].handle,
                    ctx.docs[idx].changed || ctx.docs[idx].deleted,
                );
                if applicable {
                    let _ = ctx
                        .app
                        .resolve_conflict(handle, ConflictResolution::KeepMine);
                    let m = &mut ctx.docs[idx];
                    if m.changed || m.deleted {
                        m.consented = true;
                        m.changed = false;
                    }
                }
            }
            10 => {
                let (handle, has_disk) =
                    (ctx.docs[idx].handle, ctx.docs[idx].disk.is_some());
                match ctx.app.reload_document(handle) {
                    Ok(new_handle) => {
                        if !has_disk {
                            ctx.violations += 1;
                            eprintln!("VIOLATION reload of deleted doc returned Ok");
                        }
                        let m = &mut ctx.docs[idx];
                        m.handle = new_handle;
                        if let Some(d) = &m.disk {
                            m.mirror = d.clone();
                        }
                        m.dirty = false;
                        m.deleted = false;
                        m.changed = false;
                        m.consented = false;
                    }
                    Err(_) => {
                        if has_disk {
                            ctx.violations += 1;
                            eprintln!("VIOLATION reload of existing doc err");
                        }
                    }
                }
            }
            _ => unreachable!(),
        }
        ctx.settle();
        ctx.check(OP_NAMES[op]);
    }
    let expected_tabs: Vec<String> = ctx
        .docs
        .iter()
        .filter(|m| m.disk.is_some())
        .map(|m| canon_suffix(&m.rel))
        .collect();
    let counts = ctx.counts;
    let violations = ctx.violations;
    let follows = ctx.follows;
    let storage2 = ctx.storage.clone();
    let root2 = ctx.root.clone();
    drop(ctx);
    let app2 = App::new(AppConfig::with_storage_root(storage2)).expect("app2");
    let p2 = app2
        .open_project(&root2, TrustDecision::UseStored)
        .expect("reopen");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut restored: Option<Vec<PathBuf>> = None;
    while Instant::now() < deadline && restored.is_none() {
        for ev in app2.poll_events(Duration::from_millis(50)) {
            if let AppEvent::SessionRestored { tabs, .. } = ev {
                restored = Some(tabs);
            }
        }
    }
    let mut violations2 = violations;
    match restored {
        Some(tabs) => {
            let got: Vec<String> = tabs.iter().map(|p| canon_suffix(p)).collect();
            for exp in &expected_tabs {
                if !got.iter().any(|g| g.ends_with(exp)) {
                    violations2 += 1;
                    eprintln!("VIOLATION restore missing tab rel={exp} tabs={got:?}");
                }
            }
            let docs2: Vec<String> = app2
                .documents(p2)
                .iter()
                .map(|d| canon_suffix(&d.path))
                .collect();
            for exp in &expected_tabs {
                if !docs2.iter().any(|g| g.ends_with(exp)) {
                    violations2 += 1;
                    eprintln!("VIOLATION restore docs missing rel={exp} docs={docs2:?}");
                }
            }
        }
        None => {
            violations2 += 1;
            eprintln!("VIOLATION no SessionRestored on restore");
        }
    }
    let _ = app2.close_project(p2, DirtyPolicy::Discard);
    (violations2, counts, ops, follows)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let seed: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(20261215);
    let trials: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(17);
    let ops: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(34);
    let scratch = std::env::var_os("SCRATCH")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var("HOME").unwrap()).join("cache/w31-fuzz-work")
        });
    std::fs::create_dir_all(&scratch).unwrap();
    let started = Instant::now();
    let mut total_violations = 0usize;
    let mut total_ops = 0usize;
    let mut total_counts = [0usize; 12];
    let mut total_follows = 0usize;
    let start_trial: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(0);
    for trial in start_trial..start_trial + trials {
        let (v, counts, n, follows) = run_trial(seed, trial, ops, &scratch);
        total_violations += v;
        total_ops += n;
        total_follows += follows;
        for i in 0..12 {
            total_counts[i] += counts[i];
        }
        eprintln!("trial {trial} violations={v} follows={follows}");
    }
    let elapsed = started.elapsed();
    eprintln!(
        "FUZZDONE seed={seed} trials={trials} ops={total_ops} violations={total_violations} elapsed_s={:.1}",
        elapsed.as_secs_f64()
    );
    for (i, name) in OP_NAMES.iter().enumerate() {
        eprintln!("COUNT {name}={}", total_counts[i]);
    }
    eprintln!("COUNT follow_move={total_follows}");
    if total_violations > 0 {
        std::process::exit(1);
    }
}
