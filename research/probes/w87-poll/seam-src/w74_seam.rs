use crate::App;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_workspace::{
    BoundedDirListing, DirEntry, FileBytes, FileSystem, Metadata, WriteOptions, WriteReport,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type BeforeRead = Box<dyn FnOnce() + Send>;

pub struct FsHook {
    before_read: Mutex<HashMap<PathBuf, BeforeRead>>,
    fail_range_once: Mutex<HashSet<PathBuf>>,
}

impl FsHook {
    pub fn before_read(&self, path: &Path, action: impl FnOnce() + Send + 'static) -> bool {
        self.before_read
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(path.to_path_buf(), Box::new(action))
            .is_none()
    }

    pub fn fail_range_once(&self, path: &Path) {
        self.fail_range_once
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(path.to_path_buf());
    }
}

struct Hooked {
    inner: Arc<dyn FileSystem>,
    hook: Arc<FsHook>,
}

impl FileSystem for Hooked {
    fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
        let action = self
            .hook
            .before_read
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(path);
        let result = self.inner.read(path, max);
        if let Some(action) = action {
            action();
        }
        result
    }

    fn read_range(&self, path: &Path, offset: u64, len: usize) -> ScodeResult<Vec<u8>> {
        if self
            .hook
            .fail_range_once
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(path)
        {
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("{} injected read failure", path.display()),
            ));
        }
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
        self.inner.rename(from, to)
    }

    fn remove(&self, path: &Path, trash: bool) -> ScodeResult<()> {
        self.inner.remove(path, trash)
    }
}

pub fn install_fs_hook(app: &App) -> Arc<FsHook> {
    let hook = Arc::new(FsHook {
        before_read: Mutex::new(HashMap::new()),
        fail_range_once: Mutex::new(HashSet::new()),
    });
    let mut state = app.state.lock();
    let inner = state.fs.clone();
    state.fs = Arc::new(Hooked {
        inner,
        hook: hook.clone(),
    });
    hook
}

fn state_of(app: &App) -> std::sync::Arc<parking_lot::Mutex<crate::state::AppState>> {
    app.state.clone()
}

fn save_locked_from(
    state: &std::sync::Arc<parking_lot::Mutex<crate::state::AppState>>,
    doc: crate::types::DocHandle,
) -> ScodeResult<crate::types::SaveReport> {
    let mut state = state.lock();
    crate::project::save_locked(&mut state, doc, false)
}

pub fn before_read_save(hook: &FsHook, app: &App, path: &Path, doc: crate::types::DocHandle) -> bool {
    let state = state_of(app);
    hook.before_read(path, move || {
        let _ = save_locked_from(&state, doc);
    })
}
