//! Project/file/document lifecycle: open/close/delete project,
//! trust, file ops, document open/edit/save/reload.

use crate::state::{AppState, DocEntry, EncodingInfo, ProjectState};
use crate::types::{
    CloseReport, ConflictResolution, DirtyPolicy, DocHandle, DocumentInfo, EditOrigin,
    ProjectHandle, RenameReport, SaveAllReport, SaveReport, TrustDecision,
};
use crate::{App, canon, lsp_forward_delta, persist_session_locked, resolve_inside};
use scode_doc::ShadowDoc;
use scode_index::StoragePaths as IndexStorage;
use scode_lsp::features::path_to_file_uri;
use scode_proto::{DocDelta, ErrorCode, ScodeError, ScodeResult, TextEdit};
use scode_workspace::{
    BackupManager, Capabilities, Decoded, DocFileState, Session, Watcher, decode, encode_checked,
    hash_bytes,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

pub(crate) const MAX_DOC_BYTES: usize = 100 * 1024 * 1024;

fn not_found(what: &str) -> ScodeError {
    ScodeError::new(ErrorCode::NotFound, format!("{what} not found"))
}

pub(crate) fn doc_locked(state: &mut AppState, doc: DocHandle) -> ScodeResult<&mut DocEntry> {
    state
        .docs
        .get_mut(&doc)
        .ok_or_else(|| not_found("document"))
}

fn project_root(state: &AppState, p: ProjectHandle) -> ScodeResult<PathBuf> {
    state
        .projects
        .get(&p)
        .map(|proj| proj.root.clone())
        .ok_or_else(|| not_found("project"))
}

fn language_for(
    registry: &scode_syntax::Registry,
    path: &Path,
    text: &str,
) -> Option<(scode_syntax::LanguageId, String)> {
    if let Some(id) = registry.by_path(path) {
        let name = registry.name(id).map(|s| s.to_string());
        return name.map(|n| (id, n));
    }
    let first = text.lines().next().unwrap_or("");
    if let Some(id) = registry.by_first_line(first) {
        let name = registry.name(id).map(|s| s.to_string());
        return name.map(|n| (id, n));
    }
    None
}

/// Opens (or reopens) one document inside a project. Caller holds
/// the state lock. `persist=false` during session restore (the
/// caller persists once afterwards).
pub(crate) fn open_document_locked(
    state: &mut AppState,
    project: ProjectHandle,
    path: &Path,
    persist: bool,
) -> ScodeResult<DocHandle> {
    let root = project_root(state, project)?;
    let resolved = resolve_inside(&root, path)?;
    if let Some(existing) = state
        .docs
        .values()
        .find(|d| d.project == project && d.path == resolved)
    {
        return Ok(existing.handle);
    }
    let bytes = state.fs.read(&resolved, MAX_DOC_BYTES)?;
    let raw = bytes.as_slice().to_vec();
    let decoded = decode(&raw);
    let text = decoded.text.clone();
    let encoding = EncodingInfo::from_decoded(&decoded);
    let mtime = state.fs.metadata(&resolved).ok().and_then(|m| m.modified);
    let lang_found = language_for(&state.registry, &resolved, &text);
    let language_name = lang_found.as_ref().map(|(_, n)| n.clone());
    let syntax_language_id = lang_found.as_ref().map(|(id, _)| *id);
    let syntax = match lang_found {
        Some((id, _)) => scode_syntax::Document::open(&state.registry, id, &text).ok(),
        None => None,
    };
    let doc_id_num = state.next_doc_id;
    state.next_doc_id = state.next_doc_id.saturating_add(1);
    let doc_id = scode_proto::DocId::new(doc_id_num);
    let handle = DocHandle::new(state.next_doc_handle);
    state.next_doc_handle = state.next_doc_handle.saturating_add(1);
    let open_seq = state.next_open_seq;
    state.next_open_seq = state.next_open_seq.saturating_add(1);
    let shadow = ShadowDoc::new(doc_id, &text);
    let file_state = DocFileState::from_disk(resolved.clone(), hash_bytes(&raw), mtime);
    let entry = DocEntry {
        handle,
        doc_id,
        project,
        path: resolved.clone(),
        shadow,
        file_state,
        encoding,
        language_name: language_name.clone(),
        syntax,
        syntax_language_id,
        syntax_stale: false,
        open_seq,
        last_diagnostics: Vec::new(),
        last_diagnostics_generation: 0,
        last_code_actions: Vec::new(),
    };
    state.docs.insert(handle, entry);
    // LSP open (trusted projects only; the client itself lazily
    // spawns per language and gates >20MB files in sync).
    if let Some(lang) = &language_name {
        let client = state.projects.get(&project).and_then(|p| p.client.clone());
        if let Some(client) = client {
            let uri = path_to_file_uri(&resolved);
            let _ = client.open_document(doc_id, &uri, lang, &text);
        }
    }
    if let Some(proj) = state.projects.get(&project)
        && let Some(index) = &proj.index
    {
        index.record_open(&resolved);
    }
    if persist {
        persist_session_locked(state, project);
    }
    Ok(handle)
}

fn close_document_locked(
    state: &mut AppState,
    doc: DocHandle,
    persist_after: bool,
) -> ScodeResult<PathBuf> {
    let entry = state
        .docs
        .remove(&doc)
        .ok_or_else(|| not_found("document"))?;
    if let Some(proj) = state.projects.get(&entry.project)
        && let Some(client) = &proj.client
    {
        let _ = client.close_document(entry.doc_id);
    }
    let project = entry.project;
    let path = entry.path.clone();
    if persist_after {
        persist_session_locked(state, project);
    }
    Ok(path)
}

/// Saves one document (090 section 6 flow). Caller holds the lock.
pub(crate) fn save_locked(state: &mut AppState, doc: DocHandle) -> ScodeResult<SaveReport> {
    let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
    if entry.shadow.pending {
        return Err(ScodeError::conflict(
            "editor value is ahead of the mirror (pending); drain via document_edited before saving",
        ));
    }
    let path = entry.path.clone();
    let text = entry.shadow.text();
    let rev = entry.shadow.rev;
    // Backup the on-disk bytes before the first dirty write.
    let is_dirty = entry.shadow.is_dirty();
    let original: Option<Vec<u8>> = match state.fs.read(&path, MAX_DOC_BYTES) {
        Ok(b) => Some(b.as_slice().to_vec()),
        Err(e) if e.code == ErrorCode::NotFound => None,
        Err(e) => return Err(e),
    };
    let now_secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if is_dirty && let Some(bytes) = &original {
        let backups = BackupManager::new(state.paths.backups_dir());
        backups.backup_before_first_write(&path, bytes, now_secs)?;
    }
    let template = {
        let e = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        e.encoding.decoded_with(text)
    };
    let save_eol = {
        let e = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        e.encoding.save_eol()
    };
    let encoded: Decoded = template;
    let bytes = encode_checked(&encoded, save_eol, false)?;
    let entry = state
        .docs
        .get_mut(&doc)
        .ok_or_else(|| not_found("document"))?;
    let report = entry.file_state.save(state.fs.as_ref(), &bytes)?;
    entry.shadow.mark_saved(rev);
    let overwrote = entry.file_state.last_overwrote;
    let consented = entry.file_state.last_consented;
    let doc_id = entry.doc_id;
    let project = entry.project;
    if is_dirty {
        let backups = BackupManager::new(state.paths.backups_dir());
        let _ = backups.mark_saved(&path, now_secs);
    }
    if let Some(proj) = state.projects.get(&project)
        && let Some(client) = &proj.client
    {
        let _ = client.save_document(doc_id);
    }
    if let Some(proj) = state.projects.get(&project)
        && let Some(index) = &proj.index
    {
        index.record_open(&path);
    }
    Ok(SaveReport {
        path,
        bytes_written: report.bytes_written,
        hash: report.hash,
        revision: rev,
        overwrote_external: overwrote,
        consented,
    })
}

/// Applies programmatic edits to the mirror (caller holds lock).
/// Returns the edits actually applied (ascending, UTF-16).
pub(crate) fn apply_edits_locked(
    state: &mut AppState,
    doc: DocHandle,
    edits: &[TextEdit],
    _origin: EditOrigin,
) -> ScodeResult<Vec<TextEdit>> {
    let entry = doc_locked(state, doc)?;
    // W14 task 3: byte edits for the syntax tree are derived
    // from the pre-edit mirror text (apply_local validates the
    // same UTF-16 edits against it).
    let pre_text = if entry.syntax.is_some() {
        entry.shadow.text()
    } else {
        String::new()
    };
    let delta = entry.shadow.apply_local(edits)?;
    let applied: Vec<TextEdit> = delta.edits_slice().to_vec();
    if delta.to != delta.from {
        entry.file_state.type_edit();
        if entry.syntax.is_some()
            && let Ok(ies) = crate::features::input_edits_for_delta(&pre_text, delta.edits_slice())
            && let Some(syntax) = &mut entry.syntax
        {
            syntax.edited(&ies);
        }
        entry.syntax_stale = true;
    }
    let entry_ref = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
    lsp_forward_delta(state, entry_ref, &delta);
    Ok(applied)
}

fn is_dirty_entry(entry: &DocEntry) -> bool {
    entry.shadow.is_dirty()
}

impl App {
    /// Opens a project: trust check, index, watcher, lazy LSP,
    /// session restore. Emits `SessionRestored` now and
    /// `IndexReady` (partial, then complete) via `poll_events`.
    /// Opening an already-open root is `E_CONFLICT`.
    pub fn open_project(&self, root: &Path, trust: TrustDecision) -> ScodeResult<ProjectHandle> {
        if !root.is_dir() {
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("project root {} is not a directory", root.display()),
            ));
        }
        let root_c = canon(root);
        let recipes = self.default_recipes();
        let (handle, root_for_session) = {
            let mut state = self.state.lock();
            if state.projects.values().any(|p| p.root == root_c) {
                return Err(ScodeError::conflict(format!(
                    "project {} is already open",
                    root.display()
                )));
            }
            let trusted = match trust {
                TrustDecision::Trusted => {
                    state.trust.trust(&root_c);
                    let path = state.paths.trust_file();
                    let _ = state.fs.create_dir_all(state.paths.root());
                    let _ = state.trust.save(state.fs.as_ref(), &path);
                    true
                }
                TrustDecision::Untrusted => {
                    state.trust.revoke(&root_c);
                    let path = state.paths.trust_file();
                    let _ = state.fs.create_dir_all(state.paths.root());
                    let _ = state.trust.save(state.fs.as_ref(), &path);
                    false
                }
                TrustDecision::UseStored => state.trust.is_trusted(&root_c),
            };
            let handle = ProjectHandle::new(state.next_project);
            state.next_project = state.next_project.saturating_add(1);
            // Index (persistent state under the storage root).
            let hash = scode_workspace::storage::workspace_hash(&root_c);
            let index_storage = IndexStorage::new(state.paths.root().join("index").join(hash));
            let _ = index_storage.ensure();
            let (index, engine) = scode_index::open_best(&root_c, &index_storage)?;
            let index_watch = index.watch().ok();
            let watcher = Watcher::new(&root_c, &[]).ok();
            let proj = ProjectState {
                handle,
                root: root_c.clone(),
                trusted,
                index: Some(index),
                engine,
                watcher,
                index_watch,
                client: None,
                recipes: recipes.clone(),
                index_partial_emitted: false,
                index_complete_emitted: false,
                last_status: None,
            };
            state.projects.insert(handle, proj);
            (handle, root_c)
        };
        // Client creation outside the first lock (Client::start
        // only reads config; still, keep the critical section
        // small) then attach + open docs under the lock.
        let is_trusted = {
            let st = self.state.lock();
            st.projects.get(&handle).map(|p| p.trusted).unwrap_or(false)
        };
        let client = if is_trusted {
            self.make_client(&root_for_session, &recipes).ok()
        } else {
            None
        };
        if let Some(client) = &client {
            let mut state = self.state.lock();
            if let Some(proj) = state.projects.get_mut(&handle) {
                proj.client = Some(client.clone());
            }
        }
        // Session restore: load, reopen tabs that still exist.
        let recovered: bool;
        let mut tabs: Vec<PathBuf> = Vec::new();
        let mut notice: Option<String> = None;
        {
            let mut state = self.state.lock();
            let session_path = state.paths.session_file(&root_for_session);
            match Session::load(state.fs.as_ref(), &session_path) {
                Ok(loaded) => {
                    notice = loaded.notice.clone();
                    recovered = loaded.notice.is_none();
                    for tab in &loaded.session.window.open_tabs {
                        if let Ok(h) = open_document_locked(&mut state, handle, &tab.path, false)
                            && let Some(e) = state.docs.get(&h)
                        {
                            tabs.push(e.path.clone());
                        }
                    }
                }
                Err(_) => {
                    recovered = false;
                }
            }
            if !tabs.is_empty() {
                persist_session_locked(&mut state, handle);
            }
            state
                .events
                .push_back(crate::types::AppEvent::SessionRestored {
                    project: handle,
                    root: root_for_session.clone(),
                    recovered,
                    tabs: tabs.clone(),
                    notice: notice.clone(),
                });
            // Offer crash backups newer than their documents.
            let backups = BackupManager::new(state.paths.backups_dir());
            if let Ok(infos) = backups.find_newer_backups() {
                for info in infos {
                    if info.doc_path.starts_with(&root_for_session) {
                        state
                            .events
                            .push_back(crate::types::AppEvent::BackupOffered {
                                path: info.doc_path,
                                backup: info.backup_path,
                            });
                    }
                }
            }
        }
        let _ = recovered;
        Ok(handle)
    }

    /// Closes a project. `Prompt` with dirty docs returns a
    /// report with `closed=false` and changes nothing.
    pub fn close_project(
        &self,
        handle: ProjectHandle,
        dirty: DirtyPolicy,
    ) -> ScodeResult<CloseReport> {
        let root = {
            let state = self.state.lock();
            project_root(&state, handle)?
        };
        // Policy handling under the lock (saves mutate docs).
        let mut saved: Vec<PathBuf> = Vec::new();
        let mut discarded: Vec<PathBuf> = Vec::new();
        {
            let mut state = self.state.lock();
            let dirty_docs: Vec<(DocHandle, PathBuf)> = state
                .docs
                .values()
                .filter(|d| d.project == handle && is_dirty_entry(d))
                .map(|d| (d.handle, d.path.clone()))
                .collect();
            if dirty == DirtyPolicy::Prompt && !dirty_docs.is_empty() {
                return Ok(CloseReport {
                    root,
                    closed: false,
                    closed_docs: Vec::new(),
                    saved: Vec::new(),
                    discarded: Vec::new(),
                    dirty_blocked: dirty_docs.into_iter().map(|(_, p)| p).collect(),
                });
            }
            for (doc, path) in &dirty_docs {
                match dirty {
                    DirtyPolicy::SaveAll => {
                        save_locked(&mut state, *doc)?;
                        saved.push(path.clone());
                    }
                    DirtyPolicy::Discard => discarded.push(path.clone()),
                    DirtyPolicy::Prompt => {}
                }
            }
            persist_session_locked(&mut state, handle);
        }
        // Extract the project, then shut servers down unlocked.
        let (client, closed_docs) = {
            let mut state = self.state.lock();
            let doc_handles: Vec<DocHandle> = state
                .docs
                .values()
                .filter(|d| d.project == handle)
                .map(|d| d.handle)
                .collect();
            let mut closed_paths = Vec::new();
            let mut client_arc = None;
            for doc in doc_handles {
                if let Some(entry) = state.docs.get(&doc) {
                    closed_paths.push(entry.path.clone());
                }
                client_arc = state.projects.get(&handle).and_then(|p| p.client.clone());
                let _ = close_document_locked(&mut state, doc, false);
                // close_document_locked persisted the session per
                // doc (with tabs shrinking); restore the saved
                // session once below with the pre-close tabs.
            }
            // Re-persist the pre-close tab list (docs are gone now,
            // so rebuild from closed_paths order is lost; instead
            // the session was persisted before extraction above).
            let _ = &client_arc;
            if let Some(mut proj) = state.projects.remove(&handle) {
                if let Some(index) = proj.index.take() {
                    drop(index);
                }
                proj.watcher.take();
                proj.index_watch.take();
                client_arc = proj.client.take();
            }
            (client_arc, closed_paths)
        };
        if let Some(client) = &client {
            let runtime = &self.runtime;
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                runtime.block_on(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(3), client.shutdown()).await;
                });
            }));
        }
        Ok(CloseReport {
            root,
            closed: true,
            closed_docs,
            saved,
            discarded,
            dirty_blocked: Vec::new(),
        })
    }

    /// Deletes a whole project folder to trash. Requires
    /// `confirm=true` (the project root itself). Closes the
    /// project first, discarding unsaved changes.
    pub fn delete_project(&self, handle: ProjectHandle, confirm: bool) -> ScodeResult<()> {
        if !confirm {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                "delete_project requires confirm=true for the project root",
            ));
        }
        let root = {
            let state = self.state.lock();
            project_root(&state, handle)?
        };
        let report = self.close_project(handle, DirtyPolicy::Discard)?;
        if !report.closed {
            return Err(ScodeError::conflict("project close blocked"));
        }
        let state = self.state.lock();
        scode_workspace::ops::delete_folder(state.fs.as_ref(), &root, &root, true)
    }

    /// Grants trust at `root` (or at its parent when
    /// `trust_parent`), persisted. An open project at `root` gains
    /// an LSP client (docs are opened on it).
    pub fn trust(&self, root: &Path, trust_parent: bool) -> ScodeResult<()> {
        let target = canon(root);
        let mut open_handle: Option<ProjectHandle> = None;
        {
            let state = self.state.lock();
            if trust_parent {
                let _ = state.trust.trust_parent_of(&target);
            } else {
                state.trust.trust(&target);
            }
            let _ = state.fs.create_dir_all(state.paths.root());
            state
                .trust
                .save(state.fs.as_ref(), &state.paths.trust_file())?;
            if let Some(proj) = state.projects.values().find(|p| p.root == target) {
                open_handle = Some(proj.handle);
            }
        }
        if let Some(handle) = open_handle {
            let needs_client = {
                let st = self.state.lock();
                st.projects
                    .get(&handle)
                    .map(|p| p.client.is_none())
                    .unwrap_or(false)
            };
            if needs_client && let Ok(client) = self.make_client(&target, &self.default_recipes()) {
                let mut state = self.state.lock();
                if let Some(proj) = state.projects.get_mut(&handle) {
                    proj.client = Some(client.clone());
                    proj.trusted = true;
                }
                let docs: Vec<(scode_proto::DocId, PathBuf, String)> = state
                    .docs
                    .values()
                    .filter(|d| d.project == handle)
                    .filter_map(|d| {
                        d.language_name
                            .as_ref()
                            .map(|l| (d.doc_id, d.path.clone(), l.clone()))
                    })
                    .collect();
                for (doc_id, path, lang) in docs {
                    let text = state
                        .docs
                        .values()
                        .find(|d| d.doc_id == doc_id)
                        .map(|d| d.shadow.text())
                        .unwrap_or_default();
                    let _ = client.open_document(doc_id, &path_to_file_uri(&path), &lang, &text);
                }
            }
        }
        Ok(())
    }

    /// Revokes trust at `root` (immediate for future opens).
    pub fn revoke_trust(&self, root: &Path) -> ScodeResult<()> {
        let target = canon(root);
        let state = self.state.lock();
        state.trust.revoke(&target);
        let _ = state.fs.create_dir_all(state.paths.root());
        state
            .trust
            .save(state.fs.as_ref(), &state.paths.trust_file())
            .map(|_| ())
    }

    /// Capabilities for `root` from the live trust store
    /// (090 section 11): all false when untrusted. Note an
    /// already-open project keeps its open-time LSP snapshot;
    /// `trust()` upgrades it, `revoke_trust` applies on reopen.
    #[must_use]
    pub fn capabilities(&self, root: &Path) -> Capabilities {
        self.state.lock().trust.capabilities(root)
    }

    /// Creates a file exclusively on disk and opens it.
    /// Existing target is `E_CONFLICT`.
    pub fn new_file(&self, p: ProjectHandle, path: &Path, content: &str) -> ScodeResult<DocHandle> {
        let root = project_root(&self.state.lock(), p)?;
        let resolved = resolve_inside(&root, path)?;
        if let Some(name) = resolved.file_name() {
            scode_workspace::validate_name(&name.to_string_lossy())?;
        }
        {
            let state = self.state.lock();
            state.fs.create_new(
                &resolved,
                content.as_bytes(),
                scode_workspace::WriteOptions::default(),
            )?;
        }
        let mut state = self.state.lock();
        open_document_locked(&mut state, p, &resolved, true)
    }

    /// Creates a folder (and parents) inside the project.
    pub fn create_folder(&self, p: ProjectHandle, path: &Path) -> ScodeResult<()> {
        let root = project_root(&self.state.lock(), p)?;
        let resolved = resolve_inside(&root, path)?;
        if let Some(name) = resolved.file_name() {
            scode_workspace::validate_name(&name.to_string_lossy())?;
        }
        self.state.lock().fs.create_dir_all(&resolved)
    }

    /// Renames a file or folder inside the project: validates,
    /// asks the server (`willRenameFiles`) when supported,
    /// moves on disk, re-paths open documents, and notifies
    /// (`didRenameFiles`, else didClose/didOpen fallback).
    pub fn rename_file(
        &self,
        p: ProjectHandle,
        from: &Path,
        to: &Path,
    ) -> ScodeResult<RenameReport> {
        let root = project_root(&self.state.lock(), p)?;
        let from_resolved = resolve_inside(&root, from)?;
        let target = scode_workspace::validate_rename_target(&root, &from_resolved, to)?;
        // willRename: an unsupported/not-ready/timeout request
        // falls back to a plain rename, but a returned plan that
        // fails validation/application is a hard error (W14 task
        // 5: silently losing server edits was the W13 gap). The
        // applied report is surfaced on the returned RenameReport
        // so the bridge receives open-document Editor edits.
        let mut will_ops = 0usize;
        let mut will_report = RenameReport::default();
        {
            let state = self.state.lock();
            let client_lang: Option<(Arc<scode_lsp::client::Client>, String)> = state
                .projects
                .get(&p)
                .and_then(|proj| proj.client.clone())
                .zip(
                    language_for(&state.registry, &target, "")
                        .map(|(_, n)| n)
                        .or_else(|| {
                            state
                                .docs
                                .values()
                                .find(|d| d.project == p && d.path == from_resolved)
                                .and_then(|d| d.language_name.clone())
                        }),
                );
            if let Some((client, lang)) = client_lang {
                drop(state);
                let old_uri = path_to_file_uri(&from_resolved);
                let new_uri = path_to_file_uri(&target);
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.runtime.block_on(async move {
                        tokio::time::timeout(
                            Duration::from_secs(3),
                            client.will_rename_files(&lang, &old_uri, &new_uri),
                        )
                        .await
                    })
                }));
                will_ops = match result {
                    Ok(Ok(Ok(Some(plan)))) => {
                        // Apply pre-rename edits (e.g. import updates
                        // in other files) before moving.
                        let mut state2 = self.state.lock();
                        let rep = crate::features::apply_plan_locked(
                            &mut state2,
                            &plan,
                            EditOrigin::Rename,
                        )?;
                        let applied = rep.edits_applied;
                        will_report = rep;
                        applied
                    }
                    Ok(Ok(Err(e))) if e.code != ErrorCode::Unsupported => return Err(e),
                    _ => 0,
                };
            }
        }
        let moved_to = {
            let state = self.state.lock();
            scode_workspace::rename_checked(state.fs.as_ref(), &root, &from_resolved, &target)?
        };
        let mut report = RenameReport {
            from: Some(from_resolved.clone()),
            to: Some(moved_to.clone()),
            will_rename_ops: will_ops,
            files_edited: will_report.files_edited.clone(),
            open_edits: will_report.open_edits.clone(),
            edits_applied: will_report.edits_applied,
            ..RenameReport::default()
        };
        // Re-path open docs + LSP notification.
        let mut state = self.state.lock();
        let open_docs: Vec<DocHandle> = state
            .docs
            .values()
            .filter(|d| d.project == p && d.path == from_resolved)
            .map(|d| d.handle)
            .collect();
        let client = state.projects.get(&p).and_then(|proj| proj.client.clone());
        let mut notified = false;
        if let Some(client) = &client {
            let old_uri = path_to_file_uri(&from_resolved);
            let new_uri = path_to_file_uri(&moved_to);
            notified = client.did_rename_files(&old_uri, &new_uri).unwrap_or(false);
        }
        report.did_rename_notified = notified;
        for doc in open_docs {
            let entry = state
                .docs
                .get_mut(&doc)
                .ok_or_else(|| not_found("document"))?;
            entry.path = moved_to.clone();
            entry.file_state.path = moved_to.clone();
            if !notified && let Some(client) = &client {
                let lang = entry.language_name.clone();
                let text = entry.shadow.text();
                let doc_id = entry.doc_id;
                let rev = entry.shadow.rev;
                let _ = client.close_document(doc_id);
                if let Some(lang) = lang {
                    let _ =
                        client.open_document(doc_id, &path_to_file_uri(&moved_to), &lang, &text);
                    let realign = DocDelta::new(
                        doc_id,
                        scode_proto::Revision::ZERO,
                        rev,
                        scode_proto::ChangeOrigin::Resync,
                        scode_proto::EditList::new(),
                        entry.shadow.len_utf16(),
                    );
                    let _ = client.did_change(&realign);
                }
            }
        }
        persist_session_locked(&mut state, p);
        Ok(report)
    }

    /// Deletes a file to trash, closing its open document first
    /// (dirty handled by `dirty` policy). Notifies LSP
    /// (didClose for the open doc, didDeleteFiles when supported).
    pub fn delete_file(
        &self,
        p: ProjectHandle,
        path: &Path,
        dirty: DirtyPolicy,
    ) -> ScodeResult<()> {
        let root = project_root(&self.state.lock(), p)?;
        let resolved = resolve_inside(&root, path)?;
        let mut state = self.state.lock();
        let open_doc = state
            .docs
            .values()
            .find(|d| d.project == p && d.path == resolved)
            .map(|d| d.handle);
        let mut uri_to_notify: Option<String> = None;
        if let Some(doc) = open_doc {
            let is_dirty = state.docs.get(&doc).map(is_dirty_entry).unwrap_or(false);
            if is_dirty {
                match dirty {
                    DirtyPolicy::Prompt => {
                        return Err(ScodeError::conflict(format!(
                            "delete_file {}: document is dirty (Prompt policy)",
                            resolved.display()
                        )));
                    }
                    DirtyPolicy::SaveAll => {
                        save_locked(&mut state, doc)?;
                    }
                    DirtyPolicy::Discard => {}
                }
            }
            uri_to_notify = Some(path_to_file_uri(&resolved));
            close_document_locked(&mut state, doc, false)?;
        }
        let client = state.projects.get(&p).and_then(|proj| proj.client.clone());
        state.fs.remove(&resolved, true)?;
        persist_session_locked(&mut state, p);
        if let Some(client) = &client
            && let Some(uri) = &uri_to_notify
        {
            let _ = client.did_delete_files(&[uri.as_str()]);
        }
        Ok(())
    }

    /// Opens a document: read+decode, mirror, LSP open when
    /// trusted+language, index record, session tab. Re-opening an
    /// already-open path returns the existing handle.
    pub fn open_document(&self, p: ProjectHandle, path: &Path) -> ScodeResult<DocHandle> {
        let mut state = self.state.lock();
        open_document_locked(&mut state, p, path, true)
    }

    /// Closes a document under the dirty policy.
    pub fn close_document(
        &self,
        p: ProjectHandle,
        doc: DocHandle,
        dirty: DirtyPolicy,
    ) -> ScodeResult<()> {
        let mut state = self.state.lock();
        let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        if entry.project != p {
            return Err(not_found("document in project"));
        }
        if is_dirty_entry(entry) {
            match dirty {
                DirtyPolicy::Prompt => {
                    return Err(ScodeError::conflict(format!(
                        "close_document {}: document is dirty (Prompt policy)",
                        entry.path.display()
                    )));
                }
                DirtyPolicy::SaveAll => {
                    save_locked(&mut state, doc)?;
                }
                DirtyPolicy::Discard => {}
            }
        }
        close_document_locked(&mut state, doc, true)?;
        Ok(())
    }

    /// Editor echo: diffs `value` against the mirror, returns
    /// the delta (`None` for a no-op or a recognised
    /// programmatic-echo), and enqueues the LSP didChange.
    pub fn document_edited(&self, doc: DocHandle, value: &str) -> ScodeResult<Option<DocDelta>> {
        let mut state = self.state.lock();
        let entry = doc_locked(&mut state, doc)?;
        // W14 task 3: capture the pre-edit text so the delta
        // can be converted to record-only syntax `edited()`
        // calls (O(edit)); the reparse happens on the next
        // highlight/folds/bracket query.
        let pre_text = if entry.syntax.is_some() {
            entry.shadow.text()
        } else {
            String::new()
        };
        let delta = entry.shadow.observe(value)?;
        if let Some(d) = &delta {
            if entry.syntax.is_some()
                && let Ok(ies) = crate::features::input_edits_for_delta(&pre_text, d.edits_slice())
                && let Some(syntax) = &mut entry.syntax
            {
                syntax.edited(&ies);
            }
            entry.file_state.type_edit();
            entry.syntax_stale = true;
        }
        if let Some(d) = &delta {
            let entry_ref = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            lsp_forward_delta(&state, entry_ref, d);
        }
        Ok(delta)
    }

    /// Applies programmatic edits to the mirror via
    /// `ShadowDoc::apply_local` and returns them (UTF-16) for
    /// the Editor to apply. The next `document_edited` echo
    /// reconciles with no second delta. Undo stays the Editor's.
    pub fn apply_edits(
        &self,
        doc: DocHandle,
        edits: &[TextEdit],
        origin: EditOrigin,
    ) -> ScodeResult<Vec<TextEdit>> {
        let mut state = self.state.lock();
        apply_edits_locked(&mut state, doc, edits, origin)
    }

    /// Saves one document (090 section 6): pending-mirror gate,
    /// pre-write backup, encoding/EOL-preserving atomic write,
    /// LSP didSave, index record. Conflicts refuse until
    /// `resolve_conflict`.
    pub fn save_document(&self, doc: DocHandle) -> ScodeResult<SaveReport> {
        let mut state = self.state.lock();
        save_locked(&mut state, doc)
    }

    /// Saves every dirty (and clean, rewritten) document in the
    /// project; failures are collected, not fatal.
    pub fn save_all(&self, p: ProjectHandle) -> ScodeResult<SaveAllReport> {
        let _ = project_root(&self.state.lock(), p)?;
        let mut state = self.state.lock();
        let handles: Vec<DocHandle> = {
            let mut v: Vec<&DocEntry> = state.docs.values().filter(|d| d.project == p).collect();
            v.sort_by_key(|d| d.open_seq);
            v.iter().map(|d| d.handle).collect()
        };
        let mut report = SaveAllReport::default();
        for doc in handles {
            match save_locked(&mut state, doc) {
                Ok(rep) => report.saved.push(rep),
                Err(e) => {
                    let path = state
                        .docs
                        .get(&doc)
                        .map(|d| d.path.clone())
                        .unwrap_or_default();
                    report.failed.push((path, e.message));
                }
            }
        }
        Ok(report)
    }

    /// Reloads from disk by recreating the mirror (never a
    /// setValue-style mutation of the old entry): the old handle
    /// becomes invalid and a new one is returned.
    pub fn reload_document(&self, doc: DocHandle) -> ScodeResult<DocHandle> {
        let (project, path) = {
            let state = self.state.lock();
            let e = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            (e.project, e.path.clone())
        };
        {
            let mut state = self.state.lock();
            close_document_locked(&mut state, doc, false)?;
        }
        let mut state = self.state.lock();
        open_document_locked(&mut state, project, &path, true)
    }

    /// Reverts to the on-disk text (same recreation as reload).
    pub fn revert_document(&self, doc: DocHandle) -> ScodeResult<DocHandle> {
        self.reload_document(doc)
    }

    /// Resolves a disk conflict: `KeepMine` records overwrite
    /// consent (the next save is the consented overwrite),
    /// `Reload` recreates the mirror from disk.
    pub fn resolve_conflict(
        &self,
        doc: DocHandle,
        how: ConflictResolution,
    ) -> ScodeResult<DocHandle> {
        match how {
            ConflictResolution::KeepMine => {
                let mut state = self.state.lock();
                let entry = doc_locked(&mut state, doc)?;
                entry.file_state.keep_mine();
                Ok(doc)
            }
            ConflictResolution::Reload => self.reload_document(doc),
        }
    }

    /// Snapshot of one document.
    pub fn document(&self, doc: DocHandle) -> ScodeResult<DocumentInfo> {
        let state = self.state.lock();
        let e = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        Ok(DocumentInfo {
            handle: e.handle,
            doc_id: e.doc_id,
            project: e.project,
            path: e.path.clone(),
            revision: e.shadow.rev,
            dirty: e.shadow.is_dirty(),
            language: e.language_name.clone(),
            encoding: e.encoding.encoding,
            eol: e.encoding.dominant_eol,
            len_bytes: e.shadow.len_bytes(),
            len_utf16: e.shadow.len_utf16(),
            conflict: e.file_state.conflict(),
        })
    }

    /// All open documents of a project, in tab order.
    /// An invalid project handle yields an empty list.
    #[must_use]
    pub fn documents(&self, p: ProjectHandle) -> Vec<DocumentInfo> {
        let state = self.state.lock();
        let mut entries: Vec<&DocEntry> = state.docs.values().filter(|d| d.project == p).collect();
        entries.sort_by_key(|d| d.open_seq);
        entries
            .iter()
            .map(|e| DocumentInfo {
                handle: e.handle,
                doc_id: e.doc_id,
                project: e.project,
                path: e.path.clone(),
                revision: e.shadow.rev,
                dirty: e.shadow.is_dirty(),
                language: e.language_name.clone(),
                encoding: e.encoding.encoding,
                eol: e.encoding.dominant_eol,
                len_bytes: e.shadow.len_bytes(),
                len_utf16: e.shadow.len_utf16(),
                conflict: e.file_state.conflict(),
            })
            .collect()
    }

    /// Mirror text (headless tests and save path).
    pub fn document_text(&self, doc: DocHandle) -> ScodeResult<String> {
        let state = self.state.lock();
        let e = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        Ok(e.shadow.text())
    }

    /// Undo boundary marker for the future bridge: undo is the
    /// Editor's (040 section 9), so this is a validated no-op.
    pub fn undo_boundary(&self, doc: DocHandle) -> ScodeResult<()> {
        let state = self.state.lock();
        let _ = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        Ok(())
    }
}
