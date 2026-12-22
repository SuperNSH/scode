use crate::App;
use crate::types::{DocHandle, ProjectHandle};
use std::path::{Path, PathBuf};

pub fn batch_in_progress(app: &App, project: ProjectHandle) -> bool {
    app.state
        .lock()
        .projects
        .get(&project)
        .is_some_and(|p| p.fs_batch.is_some())
}

pub fn docs_at_path(app: &App, project: ProjectHandle, path: &Path) -> Vec<DocHandle> {
    let state = app.state.lock();
    let mut docs: Vec<DocHandle> = state
        .docs
        .values()
        .filter(|entry| entry.project == project && entry.path == path)
        .map(|entry| entry.handle)
        .collect();
    docs.sort_by_key(|handle| {
        state
            .docs
            .get(handle)
            .map(|entry| entry.open_seq)
            .unwrap_or(u64::MAX)
    });
    docs
}

pub fn first_doc_at_path(app: &App, project: ProjectHandle, path: &Path) -> Option<DocHandle> {
    app.state
        .lock()
        .docs
        .values()
        .find(|entry| entry.project == project && entry.path == path)
        .map(|entry| entry.handle)
}

pub fn doc_open_seq(app: &App, doc: DocHandle) -> Option<u64> {
    app.state.lock().docs.get(&doc).map(|entry| entry.open_seq)
}

pub fn pending_batch_len(app: &App, project: ProjectHandle) -> Option<usize> {
    app.state
        .lock()
        .projects
        .get(&project)
        .map(|p| p.pending_fs_events.len())
}

pub fn move_prompt_state(app: &App, doc: DocHandle) -> Option<String> {
    use crate::state::MovePrompt;
    app.state.lock().docs.get(&doc).map(|entry| match &entry.move_prompt {
        MovePrompt::None => "none".to_string(),
        MovePrompt::Dismissed => "dismissed".to_string(),
        MovePrompt::Held => "held".to_string(),
        MovePrompt::Offered(list) => format!(
            "offered([{}])",
            list.iter()
                .map(|c| c.path.file_name().unwrap_or_default().to_string_lossy())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    })
}

pub fn project_paths(app: &App, project: ProjectHandle) -> Vec<(DocHandle, PathBuf)> {
    let mut state = app.state.lock();
    crate::shared::drain_all_shared_locked(&mut state);
    let mut docs: Vec<(DocHandle, PathBuf)> = state
        .docs
        .values()
        .filter(|entry| entry.project == project)
        .map(|entry| (entry.handle, entry.path.clone()))
        .collect();
    docs.sort_by_key(|(handle, _)| {
        state
            .docs
            .get(handle)
            .map(|entry| entry.open_seq)
            .unwrap_or(u64::MAX)
    });
    docs
}
