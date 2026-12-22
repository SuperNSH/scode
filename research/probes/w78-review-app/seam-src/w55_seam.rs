use crate::types::{AppEvent, DocHandle, ProjectHandle};
use crate::App;
use scode_proto::Revision;
use scode_workspace::{Encoding, Eol, FsEvent, FsEventKind, WatchEvent};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub fn inject(
    app: &App,
    project: ProjectHandle,
    kind: FsEventKind,
    path: &Path,
    old: Option<&Path>,
) -> Vec<AppEvent> {
    inject_batch(app, project, &[(kind, path.to_path_buf(), old.map(Path::to_path_buf))])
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

fn queue_with(app: &App, project: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>) {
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

pub fn queue(app: &App, project: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>) {
    queue_with(app, project, kind, path, old);
}

pub fn queue_same_batch(app: &App, project: ProjectHandle, kind: FsEventKind, path: &Path, old: Option<&Path>) {
    queue_with(app, project, kind, path, old);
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

#[cfg(feature = "w71")]
pub fn move_prompt(app: &App, doc: DocHandle) -> Option<String> {
    app.state.lock().docs.get(&doc).map(|e| {
        match &e.move_prompt {
            crate::state::MovePrompt::None => "none".to_string(),
            crate::state::MovePrompt::Dismissed => "dismissed".to_string(),
            crate::state::MovePrompt::Held => "held".to_string(),
            crate::state::MovePrompt::Offered(c) => format!("offered({})", c.len()),
        }
    })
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

pub fn inject_batch(
    app: &App,
    project: ProjectHandle,
    events: &[(FsEventKind, PathBuf, Option<PathBuf>)],
) -> Vec<AppEvent> {
    let mut state = app.state.lock();
    let mut out = Vec::new();
    let batch: Vec<FsEvent> = events
        .iter()
        .map(|(kind, path, old)| FsEvent {
            kind: *kind,
            path: path.clone(),
            old_path: old.clone(),
            cookie: None,
        })
        .collect();
    crate::poll::process_fs_batch(&mut state, project, &batch, &mut out);
    out
}

/// Bounded move scans run for the project so far (W73 R-07 numbers).
pub fn move_scans(app: &App, project: ProjectHandle) -> Option<u64> {
    app.state.lock().projects.get(&project).map(|p| p.move_scans)
}

/// The project watcher's tree revision (advances per emission).
pub fn watcher_revision(app: &App, project: ProjectHandle) -> Option<u64> {
    app.state
        .lock()
        .projects
        .get(&project)
        .and_then(|p| p.watcher.as_ref())
        .map(|w| w.revision())
}

pub fn queue_batch(app: &App, project: ProjectHandle, events: &[(FsEventKind, PathBuf, Option<PathBuf>)]) {
    let mut state = app.state.lock();
    if let Some(proj) = state.projects.get_mut(&project) {
        for (kind, path, old) in events {
            proj.pending_fs_events.push_back(FsEvent {
                kind: *kind,
                path: path.clone(),
                old_path: old.clone(),
                cookie: None,
            });
        }
    }
}

pub fn watcher_root(app: &App, project: ProjectHandle) -> Option<PathBuf> {
    app.state
        .lock()
        .projects
        .get(&project)
        .and_then(|p| p.watcher.as_ref())
        .map(|w| w.root().to_path_buf())
}

pub fn doc_dirty(app: &App, doc: DocHandle) -> Option<bool> {
    app.state.lock().docs.get(&doc).map(|e| e.doc.is_dirty())
}

/// Samples the longest wait to acquire the state lock from a second thread
/// while `body` runs: the floor of the longest continuous hold by `body`.
pub fn max_lock_wait_ms(app: &App, body: impl FnOnce()) -> f64 {
    let state = app.state.clone();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop2 = stop.clone();
    let max = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let max2 = max.clone();
    let sampler = std::thread::spawn(move || {
        while !stop2.load(std::sync::atomic::Ordering::SeqCst) {
            let started = Instant::now();
            let guard = state.lock();
            let waited = started.elapsed().as_micros() as u64;
            drop(guard);
            max2.fetch_max(waited, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(Duration::from_micros(200));
        }
    });
    body();
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = sampler.join();
    max.load(std::sync::atomic::Ordering::SeqCst) as f64 / 1000.0
}

/// Replaces the app's file system with a counting wrapper: bounded directory
/// listings (one per bounded move scan over a flat directory) and content reads.
pub fn install_listing_counter(app: &App) -> (std::sync::Arc<std::sync::atomic::AtomicUsize>, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use scode_proto::ScodeResult;
    use scode_workspace::{
        BoundedDirListing, DirEntry, FileBytes, FileSystem, Metadata, WriteOptions, WriteReport,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    struct Counting {
        inner: Arc<dyn FileSystem>,
        listings: Arc<AtomicUsize>,
        reads: Arc<AtomicUsize>,
    }
    impl FileSystem for Counting {
        fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner.read(path, max)
        }
        fn read_range(&self, path: &Path, offset: u64, len: usize) -> ScodeResult<Vec<u8>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner.read_range(path, offset, len)
        }
        fn write_atomic(&self, path: &Path, bytes: &[u8], opts: WriteOptions) -> ScodeResult<WriteReport> {
            self.inner.write_atomic(path, bytes, opts)
        }
        fn metadata(&self, path: &Path) -> ScodeResult<Metadata> {
            self.inner.metadata(path)
        }
        fn read_dir(&self, path: &Path) -> ScodeResult<Vec<DirEntry>> {
            self.inner.read_dir(path)
        }
        fn read_dir_bounded(&self, path: &Path, max_entries: usize) -> ScodeResult<BoundedDirListing> {
            self.listings.fetch_add(1, Ordering::SeqCst);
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
    let listings = Arc::new(AtomicUsize::new(0));
    let reads = Arc::new(AtomicUsize::new(0));
    let mut state = app.state.lock();
    let inner = state.fs.clone();
    state.fs = Arc::new(Counting {
        inner,
        listings: listings.clone(),
        reads: reads.clone(),
    });
    (listings, reads)
}
