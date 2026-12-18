use crate::types::{DirEntry, DirMeta, ListOpts, ProjectHandle};
use crate::{App, canon, resolve_inside};
use parking_lot::Mutex;
use scode_index::{DirIgnoreMatcher, IndexDirEntry};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_workspace::{FileSystem, IgnoreSet};
use std::cmp::Ordering;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

enum StreamRequest {
    Next(usize),
}

enum StreamResponse {
    Batch(Vec<DirEntry>),
}

struct StreamInner {
    request: Option<SyncSender<StreamRequest>>,
    response: Option<Receiver<StreamResponse>>,
    worker: Option<std::thread::JoinHandle<()>>,
    done: bool,
}

/// Handle to the remaining entries of a streamed directory listing.
pub struct ListStream {
    inner: Mutex<StreamInner>,
}

impl std::fmt::Debug for ListStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ListStream")
            .field("finished", &self.is_finished())
            .finish()
    }
}

impl ListStream {
    /// Requests at most `n` remaining entries in listing order; returns
    /// an empty vector once the stream is exhausted or closed.
    pub fn next(&self, n: usize) -> Vec<DirEntry> {
        if n == 0 {
            return Vec::new();
        }
        let mut inner = self.inner.lock();
        if inner.done {
            return Vec::new();
        }
        let Some(tx) = inner.request.clone() else {
            inner.done = true;
            return Vec::new();
        };
        let Some(rx) = inner.response.as_ref() else {
            inner.done = true;
            return Vec::new();
        };
        if tx.send(StreamRequest::Next(n)).is_err() {
            inner.done = true;
            return Vec::new();
        }
        match rx.recv() {
            Ok(StreamResponse::Batch(batch)) => {
                if batch.is_empty() {
                    inner.done = true;
                }
                batch
            }
            Err(_) => {
                inner.done = true;
                Vec::new()
            }
        }
    }

    /// Whether the stream has no more batches to offer.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.inner.lock().done
    }
}

impl Drop for ListStream {
    fn drop(&mut self) {
        let (request, response, worker) = {
            let inner = self.inner.get_mut();
            (
                inner.request.take(),
                inner.response.take(),
                inner.worker.take(),
            )
        };
        drop(request);
        drop(response);
        if let Some(handle) = worker {
            let _ = handle.join();
        }
    }
}

fn cmp_name_ci(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.is_ascii() && bb.is_ascii() {
        for (x, y) in ab.iter().zip(bb.iter()) {
            let lx = x.to_ascii_lowercase();
            let ly = y.to_ascii_lowercase();
            if lx != ly {
                return lx.cmp(&ly);
            }
        }
        return ab.len().cmp(&bb.len());
    }
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
}

pub(crate) fn cmp_entries(a: &DirEntry, b: &DirEntry) -> Ordering {
    b.is_dir
        .cmp(&a.is_dir)
        .then_with(|| cmp_name_ci(&a.name, &b.name))
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.path.cmp(&b.path))
}

struct PendingEntry {
    name: OsString,
    is_dir: bool,
}

fn cmp_pending(a: &PendingEntry, b: &PendingEntry) -> Ordering {
    b.is_dir
        .cmp(&a.is_dir)
        .then_with(|| {
            let an = a.name.to_string_lossy();
            let bn = b.name.to_string_lossy();
            cmp_name_ci(&an, &bn)
        })
        .then_with(|| a.name.as_encoded_bytes().cmp(b.name.as_encoded_bytes()))
}

pub(crate) struct ListFilter {
    opts: ListOpts,
    ignore_set: Option<IgnoreSet>,
    git_ignore: Option<DirIgnoreMatcher>,
}

impl ListFilter {
    pub(crate) fn new(
        root_c: &Path,
        dir: &Path,
        opts: &ListOpts,
        files_exclude: &[String],
    ) -> Self {
        let (ignore_set, git_ignore) = if opts.use_ignore_rules {
            (
                Some(IgnoreSet::new(files_exclude)),
                Some(DirIgnoreMatcher::new(root_c, dir)),
            )
        } else {
            (None, None)
        };
        Self {
            opts: *opts,
            ignore_set,
            git_ignore,
        }
    }

    pub(crate) fn accepts_raw(
        &self,
        path: &Path,
        rel: &Path,
        name_bytes: &[u8],
        is_dir: bool,
    ) -> bool {
        if !self.opts.show_hidden && name_bytes.first() == Some(&b'.') {
            return false;
        }
        if let Some(set) = &self.ignore_set
            && set.is_ignored(rel)
        {
            return false;
        }
        if let Some(git) = &self.git_ignore
            && git.has_rules()
            && git.is_ignored(path, is_dir)
        {
            return false;
        }
        true
    }

    fn accepts_name(&self, dir_abs: &Path, dir_rel: &Path, name: &OsStr, is_dir: bool) -> bool {
        let name_bytes = name.as_encoded_bytes();
        if !self.opts.show_hidden && name_bytes.first() == Some(&b'.') {
            return false;
        }
        if let Some(set) = &self.ignore_set {
            if dir_rel.as_os_str().is_empty() {
                if set.is_ignored(Path::new(name)) {
                    return false;
                }
            } else {
                let rel = dir_rel.join(name);
                if set.is_ignored(&rel) {
                    return false;
                }
            }
        }
        if let Some(git) = &self.git_ignore
            && git.has_rules()
        {
            let abs = dir_abs.join(name);
            if git.is_ignored(&abs, is_dir) {
                return false;
            }
        }
        true
    }
}

fn make_entry(dir: &Path, name: &OsStr, is_dir: bool) -> DirEntry {
    DirEntry {
        path: dir.join(name),
        name: name.to_string_lossy().into_owned(),
        is_dir,
        len: 0,
        modified_ms: None,
        meta: None,
    }
}

fn pending_entry(dir: &Path, pending: &PendingEntry, fill: bool) -> DirEntry {
    let mut entry = make_entry(dir, &pending.name, pending.is_dir);
    if fill {
        fill_meta(&mut entry);
    }
    entry
}

fn fill_meta(entry: &mut DirEntry) {
    let (len, modified_ms) = std::fs::symlink_metadata(&entry.path).map_or((0, None), |meta| {
        let len = if entry.is_dir { 0 } else { meta.len() };
        let modified_ms = meta.modified().ok().and_then(|t| {
            t.duration_since(std::time::UNIX_EPOCH)
                .ok()
                .and_then(|d| u64::try_from(d.as_millis()).ok())
        });
        (len, modified_ms)
    });
    entry.len = len;
    entry.modified_ms = modified_ms;
    entry.meta = Some(DirMeta { len, modified_ms });
}

enum RestBackend {
    Snapshot {
        entries: Vec<PendingEntry>,
        sorted: bool,
        dir_abs: PathBuf,
    },
    Index {
        entries: Arc<Vec<IndexDirEntry>>,
        cursor: usize,
        dir_abs: PathBuf,
        dir_rel: PathBuf,
        filter: ListFilter,
    },
}

fn next_batch(backend: &mut RestBackend, limit: usize) -> Vec<DirEntry> {
    match backend {
        RestBackend::Snapshot {
            entries,
            sorted,
            dir_abs,
        } => {
            if !*sorted {
                entries.sort_by(|a, b| cmp_pending(b, a));
                *sorted = true;
            }
            let take = limit.min(entries.len());
            let mut batch = Vec::with_capacity(take);
            for _ in 0..take {
                if let Some(entry) = entries.pop() {
                    batch.push(pending_entry(dir_abs, &entry, true));
                }
            }
            batch
        }
        RestBackend::Index {
            entries,
            cursor,
            dir_abs,
            dir_rel,
            filter,
        } => {
            let mut batch = Vec::new();
            while batch.len() < limit && *cursor < entries.len() {
                let entry = &entries[*cursor];
                *cursor += 1;
                if !filter.accepts_name(dir_abs, dir_rel, &entry.name, entry.is_dir) {
                    continue;
                }
                let mut de = make_entry(dir_abs, &entry.name, entry.is_dir);
                fill_meta(&mut de);
                batch.push(de);
            }
            batch
        }
    }
}

fn stream_worker(
    mut backend: RestBackend,
    request_rx: Receiver<StreamRequest>,
    response_tx: SyncSender<StreamResponse>,
) {
    loop {
        let Ok(StreamRequest::Next(limit)) = request_rx.recv() else {
            return;
        };
        let batch = next_batch(&mut backend, limit);
        let exhausted = batch.is_empty();
        if response_tx.send(StreamResponse::Batch(batch)).is_err() {
            return;
        }
        if exhausted {
            return;
        }
    }
}

fn spawn_stream(backend: RestBackend) -> ScodeResult<ListStream> {
    let (request_tx, request_rx) = sync_channel(0);
    let (response_tx, response_rx) = sync_channel(0);
    let handle = scode_proto::thread_names::spawn_named("scode-list-stream", move || {
        stream_worker(backend, request_rx, response_tx);
    })
    .map_err(|e| {
        ScodeError::new(
            ErrorCode::Internal,
            format!("list stream thread spawn: {e}"),
        )
    })?;
    Ok(ListStream {
        inner: Mutex::new(StreamInner {
            request: Some(request_tx),
            response: Some(response_rx),
            worker: Some(handle),
            done: false,
        }),
    })
}

fn split_page(
    mut entries: Vec<PendingEntry>,
    first: usize,
) -> (Vec<PendingEntry>, Vec<PendingEntry>, usize) {
    let total = entries.len();
    if first == 0 {
        return (Vec::new(), entries, total);
    }
    if first < total {
        entries.select_nth_unstable_by(first, cmp_pending);
        let rest = entries.split_off(first);
        entries.sort_by(cmp_pending);
        return (entries, rest, total);
    }
    entries.sort_by(cmp_pending);
    (entries, Vec::new(), total)
}

fn cold_entries(
    fs: &dyn FileSystem,
    root_c: &Path,
    resolved: &Path,
    filter: &ListFilter,
) -> ScodeResult<Vec<PendingEntry>> {
    let dir_rel = resolved
        .strip_prefix(root_c)
        .unwrap_or(Path::new(""))
        .to_path_buf();
    let mut entries = Vec::new();
    fs.visit_dir_names(resolved, &mut |name, is_dir| {
        if filter.accepts_name(resolved, &dir_rel, &name, is_dir) {
            entries.push(PendingEntry { name, is_dir });
        }
        Ok(())
    })?;
    Ok(entries)
}

impl App {
    /// Starts a streamed directory listing: returns up to `first`
    /// entries (directories first, case-insensitive) plus the total
    /// hint, and a handle that yields the rest in requested batches.
    pub fn list_dir_stream(
        &self,
        project: ProjectHandle,
        path: &Path,
        opts: &ListOpts,
        first: usize,
    ) -> ScodeResult<(Vec<DirEntry>, usize, ListStream)> {
        let (root_c, fs, resolved, files_exclude, index, index_fast_path) = {
            let state = self.state.lock();
            let root = state
                .projects
                .get(&project)
                .map(|proj| proj.root.clone())
                .ok_or_else(|| {
                    ScodeError::new(ErrorCode::NotFound, "project not found".to_string())
                })?;
            let resolved = resolve_inside(&root, path)?;
            let index = state.projects.get(&project).and_then(|p| p.index.clone());
            (
                canon(&root),
                state.fs.clone(),
                resolved,
                state.settings.files_exclude.clone(),
                index,
                state.index_fast_path,
            )
        };
        if let Ok(meta) = fs.metadata(&resolved)
            && !meta.is_dir
        {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!("{} is not a directory", resolved.display()),
            )
            .with_detail(resolved.display().to_string()));
        }
        let filter = ListFilter::new(&root_c, &resolved, opts, &files_exclude);
        if index_fast_path
            && opts.use_ignore_rules
            && let Some(index) = index
            && let Some(entries) = index.dir_entries(&resolved)
        {
            let dir_rel = resolved
                .strip_prefix(&root_c)
                .unwrap_or(Path::new(""))
                .to_path_buf();
            let mut page = Vec::new();
            let mut total = 0usize;
            let mut cursor = if first == 0 { 0 } else { entries.len() };
            for (idx, entry) in entries.iter().enumerate() {
                if !filter.accepts_name(&resolved, &dir_rel, &entry.name, entry.is_dir) {
                    continue;
                }
                total += 1;
                if page.len() < first {
                    page.push(make_entry(&resolved, &entry.name, entry.is_dir));
                    if page.len() == first {
                        cursor = idx + 1;
                    }
                }
            }
            let stream = spawn_stream(RestBackend::Index {
                entries,
                cursor,
                dir_abs: resolved,
                dir_rel,
                filter,
            })?;
            return Ok((page, total, stream));
        }
        let all = cold_entries(fs.as_ref(), &root_c, &resolved, &filter)?;
        let (page_pending, rest, total) = split_page(all, first);
        let page: Vec<DirEntry> = page_pending
            .iter()
            .map(|entry| pending_entry(&resolved, entry, false))
            .collect();
        let stream = spawn_stream(RestBackend::Snapshot {
            entries: rest,
            sorted: false,
            dir_abs: resolved,
        })?;
        Ok((page, total, stream))
    }
}
