use crate::App;
use scode_proto::ScodeResult;
use scode_workspace::{
    BoundedDirListing, DirEntry, FileBytes, FileSystem, Metadata, WriteOptions, WriteReport,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::types::DocHandle;

type State = Arc<parking_lot::Mutex<crate::state::AppState>>;

pub struct FsHook75 {
    after_listing: Mutex<Vec<(PathBuf, DocHandle)>>,
    on_metadata: Mutex<HashMap<PathBuf, DocHandle>>,
    reads: AtomicUsize,
    fired: AtomicUsize,
    skipped: AtomicUsize,
}

impl FsHook75 {
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    pub fn fired(&self) -> usize {
        self.fired.load(Ordering::SeqCst)
    }

    pub fn skipped(&self) -> usize {
        self.skipped.load(Ordering::SeqCst)
    }

    pub fn save_after_listing_of(&self, dir: &Path, doc: DocHandle) {
        self.after_listing
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((dir.to_path_buf(), doc));
    }

    pub fn save_on_metadata(&self, path: &Path, doc: DocHandle) -> bool {
        self.on_metadata
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(path.to_path_buf(), doc)
            .is_none()
    }
}

struct Hooked {
    inner: Arc<dyn FileSystem>,
    hook: Arc<FsHook75>,
    state: State,
}

fn save_inside_the_window(this: &Hooked, doc: DocHandle) {
    match this.state.try_lock() {
        Some(mut guard) => {
            crate::project::save_locked(&mut guard, doc, false).expect("save inside the window");
            this.hook.fired.fetch_add(1, Ordering::SeqCst);
        }
        None => {
            this.hook.skipped.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl FileSystem for Hooked {
    fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
        self.hook.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.read(path, max)
    }

    fn read_range(&self, path: &Path, offset: u64, len: usize) -> ScodeResult<Vec<u8>> {
        self.hook.reads.fetch_add(1, Ordering::SeqCst);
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
        let doc = self
            .hook
            .on_metadata
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(path);
        let result = self.inner.metadata(path);
        if let Some(doc) = doc {
            save_inside_the_window(self, doc);
        }
        result
    }

    fn read_dir(&self, path: &Path) -> ScodeResult<Vec<DirEntry>> {
        self.inner.read_dir(path)
    }

    fn read_dir_bounded(&self, path: &Path, max_entries: usize) -> ScodeResult<BoundedDirListing> {
        let result = self.inner.read_dir_bounded(path, max_entries);
        let doc = {
            let mut queue = self.hook.after_listing.lock().unwrap_or_else(|p| p.into_inner());
            let index = queue.iter().position(|(dir, _)| dir == path);
            index.map(|index| queue.remove(index).1)
        };
        if let Some(doc) = doc {
            save_inside_the_window(self, doc);
        }
        result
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

pub fn install_fs_hook(app: &App) -> Arc<FsHook75> {
    let hook = Arc::new(FsHook75 {
        after_listing: Mutex::new(Vec::new()),
        on_metadata: Mutex::new(HashMap::new()),
        reads: AtomicUsize::new(0),
        fired: AtomicUsize::new(0),
        skipped: AtomicUsize::new(0),
    });
    let mut state = app.state.lock();
    let inner = state.fs.clone();
    state.fs = Arc::new(Hooked {
        inner,
        hook: hook.clone(),
        state: app.state.clone(),
    });
    hook
}
