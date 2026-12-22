use crate::types::{AppEvent, DocHandle, ProjectHandle};
use crate::App;
use scode_proto::{DocumentSource, Revision};
use scode_workspace::{Encoding, Eol, FsEvent, FsEventKind, WatchEvent};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub fn inject(
    app: &App,
    project: ProjectHandle,
    kind: FsEventKind,
    path: &Path,
    old: Option<&Path>,
    batch: Option<u64>,
) -> Vec<AppEvent> {
    let mut state = app.state.lock();
    let mut out = Vec::new();
    crate::poll::process_fs_event(&mut state, project, kind, path, old, batch, &mut out);
    out
}

pub fn timed_inject(
    app: &App,
    project: ProjectHandle,
    kind: FsEventKind,
    path: &Path,
    old: Option<&Path>,
    batch: Option<u64>,
) -> (Vec<AppEvent>, Duration) {
    let started = Instant::now();
    let out = inject(app, project, kind, path, old, batch);
    (out, started.elapsed())
}

fn queue_with(app: &App, project: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>, seq: Option<u64>) {
    let mut state = app.state.lock();
    if let Some(proj) = state.projects.get_mut(&project) {
        if let Some(seq) = seq {
            proj.pending_fs_batch = Some(seq);
        }
        proj.pending_fs_events.push_back(FsEvent {
            kind,
            path: path.to_path_buf(),
            old_path: old.map(|p| p.to_path_buf()),
        });
    }
}

pub fn queue(app: &App, project: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>) {
    let mut state = app.state.lock();
    let fresh = if state
        .projects
        .get(&project)
        .is_some_and(|p| p.pending_fs_events.is_empty())
    {
        state.fs_batch_seq = state.fs_batch_seq.saturating_add(1);
        Some(state.fs_batch_seq)
    } else {
        None
    };
    drop(state);
    queue_with(app, project, kind, path, old, fresh);
}

pub fn queue_same_batch(app: &App, project: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>) {
    let seq = app.state.lock().projects.get(&project).and_then(|p| p.pending_fs_batch);
    queue_with(app, project, kind, path, old, seq);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStateView {
    pub mirror_rev: u64,
    pub saved_rev: u64,
    pub disk_rev: u64,
    pub base_rev: u64,
    pub dirty: bool,
    pub conflict: bool,
    pub consented: bool,
    pub last_overwrote: bool,
    pub last_consented: bool,
    pub deleted: bool,
    pub disk_hash: u64,
    pub path: PathBuf,
}

pub fn file_state(app: &App, doc: DocHandle) -> Option<FileStateView> {
    app.state.lock().docs.get(&doc).map(|e| {
        let f = &e.file_state;
        FileStateView {
            mirror_rev: f.mirror_rev,
            saved_rev: f.saved_rev,
            disk_rev: f.disk_rev,
            base_rev: f.base_rev,
            dirty: f.dirty,
            conflict: f.conflict,
            consented: f.consented,
            last_overwrote: f.last_overwrote,
            last_consented: f.last_consented,
            deleted: f.deleted,
            disk_hash: f.disk_hash,
            path: f.path.clone(),
        }
    })
}

pub fn pending_len(app: &App, project: ProjectHandle) -> usize {
    app.state
        .lock()
        .projects
        .get(&project)
        .map(|p| p.pending_fs_events.len())
        .unwrap_or(0)
}

pub fn pending_fs_batch(app: &App, project: ProjectHandle) -> Option<u64> {
    app.state.lock().projects.get(&project).and_then(|p| p.pending_fs_batch)
}

pub fn deleted_batch(app: &App, doc: DocHandle) -> Option<u64> {
    app.state.lock().docs.get(&doc).and_then(|e| e.deleted_batch)
}

pub fn held_backups(app: &App, doc: DocHandle) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = app
        .state
        .lock()
        .docs
        .get(&doc)
        .map(|e| e.held_backups.iter().cloned().collect())
        .unwrap_or_default();
    v.sort();
    v
}

pub fn identity(app: &App, doc: DocHandle) -> Option<(Option<u64>, Option<u64>)> {
    app.state
        .lock()
        .docs
        .get(&doc)
        .and_then(|e| e.file_identity)
        .map(|i| (i.dev, i.ino))
}

pub fn identity_at_path(app: &App, path: &Path) -> Option<(Option<u64>, Option<u64>)> {
    let state = app.state.lock();
    crate::state::identity_at(state.fs.as_ref(), path).map(|i| (i.dev, i.ino))
}

pub fn doc_path(app: &App, doc: DocHandle) -> Option<PathBuf> {
    app.state.lock().docs.get(&doc).map(|e| e.path.clone())
}

pub fn doc_is_shared(app: &App, doc: DocHandle) -> Option<bool> {
    app.state.lock().docs.get(&doc).map(|e| e.doc.is_shared())
}

pub fn doc_read_only(app: &App, doc: DocHandle) -> Option<bool> {
    app.state.lock().docs.get(&doc).map(|e| e.read_only)
}

pub fn doc_binary(app: &App, doc: DocHandle) -> Option<bool> {
    app.state.lock().docs.get(&doc).map(|e| e.binary)
}

pub fn encoding(app: &App, doc: DocHandle) -> Option<(Encoding, bool, bool, Eol, Eol)> {
    app.state.lock().docs.get(&doc).map(|e| {
        (
            e.encoding.encoding,
            e.encoding.bom,
            e.encoding.lossy,
            e.encoding.eol,
            e.encoding.dominant_eol,
        )
    })
}

pub fn revision(app: &App, doc: DocHandle) -> Option<Revision> {
    app.state.lock().docs.get(&doc).map(|e| e.doc.revision())
}

pub fn saved_revision(app: &App, doc: DocHandle) -> Option<Revision> {
    app.state.lock().docs.get(&doc).map(|e| match &e.doc {
        crate::state::DocumentRef::Headless(shadow) => shadow.saved_rev,
        crate::state::DocumentRef::Shared(shared) => shared.source.saved_revision(),
    })
}

pub fn pending(app: &App, doc: DocHandle) -> Option<bool> {
    app.state.lock().docs.get(&doc).map(|e| e.doc.pending())
}

pub fn last_seen(app: &App, doc: DocHandle) -> Option<u64> {
    app.state
        .lock()
        .docs
        .get(&doc)
        .and_then(|e| e.doc.as_shared())
        .map(|s| s.last_seen)
}

pub fn project_root(app: &App, project: ProjectHandle) -> Option<PathBuf> {
    app.state.lock().projects.get(&project).map(|p| p.root.clone())
}

pub fn project_detached_file(app: &App, project: ProjectHandle) -> Option<Option<PathBuf>> {
    app.state.lock().projects.get(&project).map(|p| p.detached_file.clone())
}

pub fn doc_project(app: &App, doc: DocHandle) -> Option<ProjectHandle> {
    app.state.lock().docs.get(&doc).map(|e| e.project)
}

pub fn watcher_installed(app: &App, project: ProjectHandle) -> bool {
    app.state.lock().projects.get(&project).is_some_and(|p| p.watcher.is_some())
}

pub fn watcher_only(app: &App, project: ProjectHandle) -> Option<Option<PathBuf>> {
    app.state
        .lock()
        .projects
        .get(&project)
        .and_then(|p| p.watcher.as_ref())
        .map(|w| w.only().map(Path::to_path_buf))
}

pub fn watcher_poll(app: &App, project: ProjectHandle) -> Option<String> {
    let mut state = app.state.lock();
    let proj = state.projects.get_mut(&project)?;
    let w = proj.watcher.as_mut()?;
    match w.poll() {
        Ok(Some(ev)) => Some(match ev {
            WatchEvent::Batch(events) => format!("Batch({events:?})"),
            WatchEvent::RescanNeeded => "RescanNeeded".to_string(),
        }),
        Ok(None) => None,
        Err(e) => Some(format!("Err({e:?})")),
    }
}

pub fn held_backup_state(app: &App, doc: DocHandle) -> Option<(usize, usize, bool)> {
    app.state.lock().docs.get(&doc).map(|e| {
        (
            e.held_backups.len(),
            e.held_backup_contents.len(),
            e.held_backup_source_removal,
        )
    })
}
