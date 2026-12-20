use crate::App;
use scode_proto::ScodeResult;
use scode_workspace::{
    BoundedDirListing, DirEntry, FileBytes, FileSystem, Metadata, WriteOptions, WriteReport,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

type Action = Box<dyn FnOnce(&App) + Send>;
type Queue = Mutex<Vec<(PathBuf, Action)>>;

pub struct FsHook76 {
    on_read: Queue,
    on_listing: Queue,
    on_metadata: Queue,
    app: Weak<App>,
    fired: AtomicUsize,
    skipped: AtomicUsize,
}

fn push(queue: &Queue, path: &Path, action: Action) -> bool {
    let mut queue = queue.lock().unwrap_or_else(|p| p.into_inner());
    match queue.iter().position(|(queued, _)| queued == path) {
        Some(_) => false,
        None => {
            queue.push((path.to_path_buf(), action));
            true
        }
    }
}

fn take(queue: &Queue, path: &Path) -> Option<Action> {
    let mut queue = queue.lock().unwrap_or_else(|p| p.into_inner());
    queue
        .iter()
        .position(|(queued, _)| queued == path)
        .map(|at| queue.remove(at).1)
}

impl FsHook76 {
    pub fn on_read(&self, path: &Path, action: impl FnOnce(&App) + Send + 'static) -> bool {
        push(&self.on_read, path, Box::new(action))
    }

    pub fn on_listing(&self, dir: &Path, action: impl FnOnce(&App) + Send + 'static) -> bool {
        push(&self.on_listing, dir, Box::new(action))
    }

    pub fn on_metadata(&self, path: &Path, action: impl FnOnce(&App) + Send + 'static) -> bool {
        push(&self.on_metadata, path, Box::new(action))
    }

    pub fn fired(&self) -> usize {
        self.fired.load(Ordering::SeqCst)
    }

    pub fn skipped(&self) -> usize {
        self.skipped.load(Ordering::SeqCst)
    }

    fn fire(&self, action: Option<Action>) {
        let Some(action) = action else {
            return;
        };
        let free = self.app.upgrade().is_some_and(|app| app.state.try_lock().is_some());
        match (free, self.app.upgrade()) {
            (true, Some(app)) => {
                self.fired.fetch_add(1, Ordering::SeqCst);
                action(&app);
            }
            _ => {
                self.skipped.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
}

struct Hooked {
    inner: Arc<dyn FileSystem>,
    hook: Arc<FsHook76>,
}

impl FileSystem for Hooked {
    fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
        let action = take(&self.hook.on_read, path);
        let result = self.inner.read(path, max);
        self.hook.fire(action);
        result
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
        let action = take(&self.hook.on_metadata, path);
        let result = self.inner.metadata(path);
        self.hook.fire(action);
        result
    }

    fn read_dir(&self, path: &Path) -> ScodeResult<Vec<DirEntry>> {
        self.inner.read_dir(path)
    }

    fn read_dir_bounded(&self, path: &Path, max_entries: usize) -> ScodeResult<BoundedDirListing> {
        let action = take(&self.hook.on_listing, path);
        let result = self.inner.read_dir_bounded(path, max_entries);
        self.hook.fire(action);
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

pub fn queue_events(app: &App, project: crate::types::ProjectHandle, events: Vec<scode_workspace::FsEvent>) {
    let mut state = app.state.lock();
    if let Some(proj) = state.projects.get_mut(&project) {
        for event in events {
            proj.pending_fs_events.push_back(event);
        }
    }
}

pub fn install_fs_hook(app: &Arc<App>) -> Arc<FsHook76> {
    let inner = app.state.lock().fs.clone();
    let hook = Arc::new(FsHook76 {
        on_read: Mutex::new(Vec::new()),
        on_listing: Mutex::new(Vec::new()),
        on_metadata: Mutex::new(Vec::new()),
        app: Arc::downgrade(app),
        fired: AtomicUsize::new(0),
        skipped: AtomicUsize::new(0),
    });
    app.state.lock().fs = Arc::new(Hooked {
        inner,
        hook: hook.clone(),
    });
    hook
}
