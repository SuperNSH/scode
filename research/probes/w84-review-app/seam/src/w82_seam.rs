use crate::App;
use scode_proto::ScodeResult;
use scode_workspace::{
    BoundedDirListing, DirEntry, FileBytes, FileSystem, Metadata, WriteOptions, WriteReport,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

type Action = Box<dyn FnOnce() + Send>;

/// `FileSystem` wrapper of the W82 probe: every `rename` is recorded and the one
/// action armed for its source path runs inside the call, before the inner rename
/// (i.e. while `rename_file` holds the state lock).
pub struct FsHook82 {
    on_rename: Mutex<Vec<(PathBuf, Action)>>,
    renames: Mutex<Vec<(PathBuf, PathBuf)>>,
    fired: AtomicUsize,
}

impl FsHook82 {
    pub fn on_rename(&self, from: &Path, action: impl FnOnce() + Send + 'static) -> bool {
        let mut queue = self.on_rename.lock().unwrap_or_else(|p| p.into_inner());
        match queue.iter().position(|(queued, _)| queued == from) {
            Some(_) => false,
            None => {
                queue.push((from.to_path_buf(), Box::new(action)));
                true
            }
        }
    }

    pub fn fired(&self) -> usize {
        self.fired.load(Ordering::SeqCst)
    }

    pub fn renames(&self) -> Vec<(PathBuf, PathBuf)> {
        self.renames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

struct Hooked {
    inner: Arc<dyn FileSystem>,
    hook: Arc<FsHook82>,
}

fn take(queue: &Mutex<Vec<(PathBuf, Action)>>, from: &Path) -> Option<Action> {
    let mut queue = queue.lock().unwrap_or_else(|p| p.into_inner());
    queue
        .iter()
        .position(|(queued, _)| queued == from)
        .map(|at| queue.remove(at).1)
}

impl FileSystem for Hooked {
    fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
        self.inner.read(path, max)
    }

    fn read_range(&self, path: &Path, offset: u64, len: usize) -> ScodeResult<Vec<u8>> {
        self.inner.read_range(path, offset, len)
    }

    fn write_atomic(
        &self,
        path: &Path,
        bytes: &[u8],
        opts: WriteOptions,
    ) -> ScodeResult<WriteReport> {
        self.inner.write_atomic(path, bytes, opts)
    }

    fn metadata(&self, path: &Path) -> ScodeResult<Metadata> {
        self.inner.metadata(path)
    }

    fn read_dir(&self, path: &Path) -> ScodeResult<Vec<DirEntry>> {
        self.inner.read_dir(path)
    }

    fn read_dir_bounded(&self, path: &Path, max_entries: usize) -> ScodeResult<BoundedDirListing> {
        self.inner.read_dir_bounded(path, max_entries)
    }

    fn create_dir_all(&self, path: &Path) -> ScodeResult<()> {
        self.inner.create_dir_all(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> ScodeResult<()> {
        let action = take(&self.hook.on_rename, from);
        self.hook
            .renames
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((from.to_path_buf(), to.to_path_buf()));
        if let Some(action) = action {
            self.hook.fired.fetch_add(1, Ordering::SeqCst);
            action();
        }
        self.inner.rename(from, to)
    }

    fn remove(&self, path: &Path, trash: bool) -> ScodeResult<()> {
        self.inner.remove(path, trash)
    }
}

pub fn install_fs_hook(app: &App) -> Arc<FsHook82> {
    let hook = Arc::new(FsHook82 {
        on_rename: Mutex::new(Vec::new()),
        renames: Mutex::new(Vec::new()),
        fired: AtomicUsize::new(0),
    });
    let mut state = app.state.lock();
    let inner = state.fs.clone();
    state.fs = Arc::new(Hooked {
        inner,
        hook: hook.clone(),
    });
    hook
}

/// The documents of `project` at `path` that are not deleted on disk.
pub fn live_docs_at(app: &App, project: crate::types::ProjectHandle, path: &Path) -> usize {
    app.state
        .lock()
        .docs
        .values()
        .filter(|entry| {
            entry.project == project && entry.path == path && !entry.file_state.deleted
        })
        .count()
}

/// Every document of `project` at `path` with its deletion flag, by handle.
pub fn docs_at_with_deleted(
    app: &App,
    project: crate::types::ProjectHandle,
    path: &Path,
) -> Vec<(crate::types::DocHandle, bool)> {
    let state = app.state.lock();
    let mut docs: Vec<(crate::types::DocHandle, bool)> = state
        .docs
        .values()
        .filter(|entry| entry.project == project && entry.path == path)
        .map(|entry| (entry.handle, entry.file_state.deleted))
        .collect();
    docs.sort_by_key(|(handle, _)| handle.as_u64());
    docs
}

/// Whether a watcher batch of `project` is stored between two poll chunks.
pub fn stored_batch(app: &App, project: crate::types::ProjectHandle) -> bool {
    app.state
        .lock()
        .projects
        .get(&project)
        .is_some_and(|p| p.fs_batch.is_some())
}

/// Removes the project's watcher so a seam-injected batch is the only batch (no echo of
/// the disk operations the scenario performed); true when a watcher was removed.
pub fn take_watcher(app: &App, project: crate::types::ProjectHandle) -> bool {
    app.state
        .lock()
        .projects
        .get_mut(&project)
        .is_some_and(|p| p.watcher.take().is_some())
}
