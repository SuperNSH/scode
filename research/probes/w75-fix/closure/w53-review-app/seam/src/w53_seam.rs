use crate::types::{AppEvent, DocHandle, ProjectHandle};
use crate::App;
use scode_workspace::{FsEvent, FsEventKind, WatchEvent};
use std::path::Path;
use std::time::{Duration, Instant};

pub fn inject(
    app: &App,
    project: ProjectHandle,
    kind: FsEventKind,
    path: &Path,
    old: Option<&Path>,
) -> Vec<AppEvent> {
    let mut state = app.state.lock();
    let mut out = Vec::new();
    crate::poll::process_fs_batch(
        &mut state,
        project,
        &[FsEvent {
            kind,
            path: path.to_path_buf(),
            old_path: old.map(|p| p.to_path_buf()),
            cookie: None,
        }],
        &mut out,
    );
    out
}

pub fn timed_inject(
    app: &App,
    project: ProjectHandle,
    kind: FsEventKind,
    path: &Path,
    old: Option<&Path>,
) -> (Vec<AppEvent>, Duration) {
    let started = Instant::now();
    let out = inject(app, project, kind, path, old);
    (out, started.elapsed())
}

pub fn queue(app: &App, project: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>) {
    let mut state = app.state.lock();
    if let Some(proj) = state.projects.get_mut(&project) {
        proj.pending_fs_events.push_back(FsEvent {
            kind,
            path: path.to_path_buf(),
            old_path: old.map(|p| p.to_path_buf()),
            cookie: None,
        });
    }
}

pub fn pending_len(app: &App, project: ProjectHandle) -> usize {
    let state = app.state.lock();
    state
        .projects
        .get(&project)
        .map(|p| p.pending_fs_events.len())
        .unwrap_or(0)
}

pub fn file_state(app: &App, doc: DocHandle) -> String {
    format!("{:?}", app.state.lock().docs.get(&doc).map(|e| e.file_state.clone()))
}

pub fn doc_path(app: &App, doc: DocHandle) -> Option<std::path::PathBuf> {
    app.state.lock().docs.get(&doc).map(|e| e.path.clone())
}

pub fn doc_is_shared(app: &App, doc: DocHandle) -> Option<bool> {
    app.state.lock().docs.get(&doc).map(|e| e.doc.is_shared())
}

pub fn watcher_poll(app: &App, project: ProjectHandle) -> Option<String> {
    let mut state = app.state.lock();
    let proj = state.projects.get_mut(&project)?;
    let w = proj.watcher.as_mut()?;
    match w.poll() {
        Ok(Some(ev)) => Some(match ev {
            WatchEvent::Batch(events) => format!("Batch({} events)", events.len()),
            WatchEvent::RescanNeeded => "RescanNeeded".to_string(),
        }),
        Ok(None) => None,
        Err(e) => Some(format!("Err({e:?})")),
    }
}

pub fn pending_shared_len(app: &App, doc: DocHandle) -> usize {
    let state = app.state.lock();
    state
        .docs
        .get(&doc)
        .and_then(|e| e.doc.as_shared())
        .map(|s| s.pending.lock().unwrap_or_else(|p| p.into_inner()).len())
        .unwrap_or(0)
}

pub fn drop_first_pending_shared(app: &App, doc: DocHandle) -> Option<(u64, u64)> {
    let mut state = app.state.lock();
    let entry = state.docs.get_mut(&doc).expect("doc present");
    let shared = entry.doc.as_shared().expect("shared");
    let mut guard = shared.pending.lock().unwrap_or_else(|p| p.into_inner());
    let removed = guard.pop_front()?;
    drop(guard);
    Some((removed.base_revision, removed.new_revision))
}

pub fn drain(app: &App, doc: DocHandle) {
    let mut state = app.state.lock();
    crate::shared::drain_shared_doc_locked(&mut state, doc);
}

pub fn last_seen(app: &App, doc: DocHandle) -> Option<u64> {
    let state = app.state.lock();
    state
        .docs
        .get(&doc)
        .and_then(|e| e.doc.as_shared())
        .map(|s| s.last_seen)
}

pub fn watcher_installed(app: &App, project: ProjectHandle) -> bool {
    app.state.lock().projects.get(&project).is_some_and(|p| p.watcher.is_some())
}

