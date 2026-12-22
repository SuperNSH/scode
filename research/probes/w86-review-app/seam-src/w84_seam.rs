use crate::App;
use crate::types::{DocHandle, ProjectHandle};
use std::path::{Path, PathBuf};

/// Paths of `project` that more than one document not deleted on disk names (a detached
/// document, W85, has no path and is not counted).
pub fn live_shared_paths(app: &App, project: ProjectHandle) -> Vec<PathBuf> {
    let state = app.state.lock();
    let mut counts: std::collections::BTreeMap<PathBuf, usize> = std::collections::BTreeMap::new();
    for entry in state.docs.values().filter(|entry| {
        entry.project == project && !entry.file_state.deleted && entry.detached_origin.is_none()
    }) {

        *counts.entry(entry.path.clone()).or_default() += 1;
    }
    counts
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(path, _)| path)
        .collect()
}

/// Every document of `project` as (handle, path, deleted on disk), by handle.
pub fn docs_table(app: &App, project: ProjectHandle) -> Vec<(DocHandle, PathBuf, bool)> {
    let state = app.state.lock();
    let mut docs: Vec<(DocHandle, PathBuf, bool)> = state
        .docs
        .values()
        .filter(|entry| entry.project == project && entry.detached_origin.is_none())
        .map(|entry| (entry.handle, entry.path.clone(), entry.file_state.deleted))
        .collect();
    docs.sort_by_key(|(handle, _, _)| handle.as_u64());
    docs
}

/// The live documents of `project` that name `path`, by handle.
pub fn live_docs(app: &App, project: ProjectHandle, path: &Path) -> Vec<DocHandle> {
    let state = app.state.lock();
    let mut docs: Vec<DocHandle> = state
        .docs
        .values()
        .filter(|entry| {
            entry.project == project && entry.path == path && !entry.file_state.deleted
        })
        .map(|entry| entry.handle)
        .collect();
    docs.sort_by_key(|handle| handle.as_u64());
    docs
}

/// The document `open_document` resolves at `path` (the W83 `document_at` rule: a live document
/// before one deleted on disk, the lowest handle among equals), without opening anything.
#[cfg(feature = "w83")]
pub fn resolves_to(app: &App, project: ProjectHandle, path: &Path) -> Option<DocHandle> {
    crate::poll::document_at(&app.state.lock(), project, path, None)
}
