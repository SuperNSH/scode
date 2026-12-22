use crate::App;
use crate::types::{DocHandle, ProjectHandle};
use std::path::PathBuf;

pub fn docs_of(app: &App, project: ProjectHandle) -> Vec<(DocHandle, PathBuf, u64)> {
    let state = app.state.lock();
    let mut docs: Vec<(DocHandle, PathBuf, u64)> = state
        .docs
        .values()
        .filter(|entry| entry.project == project)
        .map(|entry| (entry.handle, entry.path.clone(), entry.open_seq))
        .collect();
    docs.sort_by_key(|(_, _, seq)| *seq);
    docs
}
