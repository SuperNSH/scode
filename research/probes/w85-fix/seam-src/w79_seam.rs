use crate::App;
use crate::types::{DocHandle, ProjectHandle};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub fn docs_per_path(app: &App, project: ProjectHandle) -> Vec<(PathBuf, usize)> {
    let state = app.state.lock();
    let mut counts: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for entry in state
        .docs
        .values()
        .filter(|entry| entry.project == project && entry.detached_origin.is_none())
    {
        *counts.entry(entry.path.clone()).or_insert(0) += 1;
    }
    counts.into_iter().collect()
}

pub fn shared_paths(app: &App, project: ProjectHandle) -> Vec<PathBuf> {
    docs_per_path(app, project)
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(path, _)| path)
        .collect()
}

pub fn open_document_count(app: &App, project: ProjectHandle) -> usize {
    app.state
        .lock()
        .docs
        .values()
        .filter(|entry| entry.project == project)
        .count()
}

pub fn doc_exists(app: &App, doc: DocHandle) -> bool {
    app.state.lock().docs.contains_key(&doc)
}
