use crate::App;
use crate::features::{apply_plan_locked, cancel_wait, not_found, wait_ready};
use crate::state::{AppState, SearchStream, SearchStreamMsg};
use crate::types::{
    AppEvent, CancelSignal, CompletedResult, DocHandle, EditOrigin, PendingRequest, PrepareRename,
    ProjectHandle, RawCompleted, RecipeInfo, RenameOpts, RenameOutcome, SearchHandle, Settings,
    SettingsPatch,
};
use crate::{canon, persist_session_locked};
use scode_lsp::features::PlannedOp;
use scode_proto::{
    EolKind, ErrorCode, LineCol, RequestId, Revision, ScodeError, ScodeResult, Utf16Range,
};
use scode_search::{FileMatch, MatchSink, TextQuery};
use scode_workspace::{
    Encoding, Eol, FileSystem, FsEvent, FsEventKind, SettingsStore, StoragePaths, hash_bytes,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

struct Registration<T> {
    pending: PendingRequest<T>,
    tx: mpsc::Sender<ScodeResult<T>>,
    flag: Arc<CancelSignal>,
}

fn register<T>(app: &App, doc: DocHandle, rev: Revision) -> Registration<T> {
    let id = {
        let mut state = app.state.lock();
        let id = RequestId::new(state.next_request);
        state.next_request = state.next_request.saturating_add(1);
        id
    };
    let flag = Arc::new(CancelSignal::new());
    app.hub.register_cancel(id, doc, flag.clone());
    let (tx, rx) = mpsc::channel();
    Registration {
        pending: PendingRequest::with_hub(id, doc, rev, rx, Some(app.hub.clone())),
        tx,
        flag,
    }
}

fn parse_detail(message: String) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message.clone()).with_detail(message)
}

fn ensure_detail(error: ScodeError) -> ScodeError {
    if error.detail.is_none() {
        let message = error.message.clone();
        error.with_detail(message)
    } else {
        error
    }
}

pub(crate) fn encoding_from_label(label: &str) -> Option<Encoding> {
    match label.to_ascii_lowercase().as_str() {
        "auto" | "utf8" | "utf-8" => Some(Encoding::Utf8),
        "utf8bom" | "utf-8bom" => Some(Encoding::Utf8Bom),
        "utf16le" | "utf-16le" => Some(Encoding::Utf16Le),
        "utf16be" | "utf-16be" => Some(Encoding::Utf16Be),
        "latin1" | "iso-8859-1" => Some(Encoding::Latin1),
        _ => None,
    }
}

pub(crate) fn eol_from_label(label: &str) -> Eol {
    match label.to_ascii_lowercase().as_str() {
        "crlf" => Eol::Crlf,
        "cr" => Eol::Cr,
        _ => Eol::Lf,
    }
}

fn unknown_value(store: &SettingsStore, dotted: &str) -> Option<serde_json::Value> {
    if let Some(json) = store.unknown_json(dotted) {
        return serde_json::from_str(&json).ok();
    }
    let (section, field) = dotted.split_once('.')?;
    let section_json = store.unknown_json(section)?;
    let value: serde_json::Value = serde_json::from_str(&section_json).ok()?;
    value.get(field).cloned()
}

fn unknown_string_list(store: &SettingsStore, dotted: &str) -> Vec<String> {
    match unknown_value(store, dotted) {
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(|s| s.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn settings_from_store(store: &SettingsStore) -> Settings {
    let editor = &store.config().editor;
    let default_eol = match editor.default_eol {
        EolKind::Lf => "lf",
        EolKind::CrLf => "crlf",
        EolKind::Cr => "cr",
        EolKind::Mixed => "mixed",
    };
    let files_encoding = unknown_value(store, "files.encoding")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .filter(|label| encoding_from_label(label).is_some())
        .unwrap_or_else(|| "auto".to_string());
    let lsp_enabled = unknown_value(store, "lsp.enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    Settings {
        tab_size: u32::from(editor.tab_size),
        insert_spaces: editor.insert_spaces,
        default_eol: default_eol.to_string(),
        files_encoding,
        files_exclude: unknown_string_list(store, "files.exclude"),
        search_exclude: unknown_string_list(store, "search.exclude"),
        lsp_enabled,
    }
}

pub(crate) fn settings_file_path(paths: &StoragePaths) -> PathBuf {
    paths.root().join("settings.json")
}

pub(crate) fn load_app_settings(
    fs: &dyn FileSystem,
    paths: &StoragePaths,
) -> (SettingsStore, Arc<Settings>) {
    let user = fs
        .read(&settings_file_path(paths), 4 * 1024 * 1024)
        .ok()
        .map(|bytes| String::from_utf8_lossy(bytes.as_slice()).into_owned());
    let env: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.to_string_lossy().into_owned();
            key.starts_with("SCODE__")
                .then(|| (key, value.to_string_lossy().into_owned()))
        })
        .collect();
    let store = SettingsStore::load_from_sources(&scode_workspace::SettingsSources {
        user,
        vscode: None,
        scode: None,
        env,
    });
    let settings = settings_from_store(&store);
    (store, Arc::new(settings))
}

pub(crate) fn effective_query(q: &TextQuery, settings: &Settings) -> TextQuery {
    let mut effective = q.clone();
    for pattern in settings
        .files_exclude
        .iter()
        .chain(settings.search_exclude.iter())
    {
        if !effective.exclude.contains(pattern) {
            effective.exclude.push(pattern.clone());
        }
    }
    effective
}

fn validate_globs(list: &[String]) -> ScodeResult<()> {
    for pattern in list {
        if pattern.is_empty() {
            return Err(parse_detail("exclude glob must not be empty".to_string()));
        }
    }
    TextQuery {
        pattern: "x".to_string(),
        exclude: list.to_vec(),
        ..TextQuery::default()
    }
    .validate()
    .map_err(ensure_detail)?;
    Ok(())
}

impl App {
    /// Current effective settings snapshot (cheap `Arc` clone).
    #[must_use]
    pub fn settings(&self) -> Arc<Settings> {
        self.state.lock().settings.clone()
    }

    /// Applies a settings patch live. Validation is atomic:
    /// an invalid patch returns `E_PARSE` with detail and
    /// applies nothing. The accepted snapshot is persisted to
    /// the per-app user settings file (best effort, like
    /// session writes) and broadcast as `SettingsChanged`.
    /// `lsp.enabled=false` shuts running clients down;
    /// `true` attaches clients to live-trusted projects.
    pub fn update_settings(&self, patch: SettingsPatch) -> ScodeResult<()> {
        if let Some(label) = &patch.files_encoding
            && encoding_from_label(label).is_none()
        {
            return Err(parse_detail(format!(
                "files.encoding {label:?} is not a known encoding label (auto|utf8|utf8bom|utf16le|utf16be|latin1)"
            )));
        }
        if let Some(list) = &patch.files_exclude {
            validate_globs(list)?;
        }
        if let Some(list) = &patch.search_exclude {
            validate_globs(list)?;
        }
        {
            let mut state = self.state.lock();
            let mut candidate = state.settings_store.clone();
            let mut apply = |key: &str, json: String| -> ScodeResult<()> {
                candidate.edit(key, &json).map_err(ensure_detail)
            };
            if let Some(value) = patch.tab_size {
                apply("editor.tab_size", value.to_string())?;
            }
            if let Some(value) = patch.insert_spaces {
                apply("editor.insert_spaces", value.to_string())?;
            }
            if let Some(value) = &patch.default_eol {
                apply(
                    "editor.default_eol",
                    serde_json::to_string(value).unwrap_or_default(),
                )?;
            }
            if let Some(value) = &patch.files_encoding {
                apply(
                    "files.encoding",
                    serde_json::to_string(value).unwrap_or_default(),
                )?;
            }
            if let Some(value) = &patch.files_exclude {
                apply(
                    "files.exclude",
                    serde_json::to_string(value).unwrap_or_default(),
                )?;
            }
            if let Some(value) = &patch.search_exclude {
                apply(
                    "search.exclude",
                    serde_json::to_string(value).unwrap_or_default(),
                )?;
            }
            if let Some(value) = patch.lsp_enabled {
                apply("lsp.enabled", value.to_string())?;
            }
            drop(apply);
            let snapshot = settings_from_store(&candidate);
            state.settings_store = candidate;
            state.settings = Arc::new(snapshot.clone());
            state
                .events
                .push_back(AppEvent::SettingsChanged { settings: snapshot });
            if let Ok(json) = state.settings_store.to_json_string() {
                let path = settings_file_path(&state.paths);
                let _ = state.fs.write_atomic(
                    &path,
                    json.as_bytes(),
                    scode_workspace::WriteOptions::default(),
                );
            }
        }
        self.hub.notify_poll();
        match patch.lsp_enabled {
            Some(false) => {
                let (clients, docs) = {
                    let mut state = self.state.lock();
                    let mut clients = Vec::new();
                    let mut affected = Vec::new();
                    for proj in state.projects.values_mut() {
                        if let Some(client) = proj.client.take() {
                            clients.push(client);
                            affected.push(proj.handle);
                        }
                    }
                    let docs = state
                        .docs
                        .values()
                        .filter(|d| affected.contains(&d.project))
                        .map(|d| d.handle)
                        .collect::<Vec<_>>();
                    (clients, docs)
                };
                if !docs.is_empty() {
                    self.hub.cancel_for_docs(&docs);
                }
                for client in &clients {
                    self.shutdown_client_blocking(client);
                }
            }
            Some(true) => {
                self.attach_clients_to_live_trusted();
            }
            None => {}
        }
        Ok(())
    }

    /// Restarts the LSP client for a trusted project:
    /// pending requests stale-drop, the old client shuts
    /// down (bounded), and a fresh client opens the same
    /// documents on the same recipes. Untrusted projects
    /// refuse `E_PERMISSION` and mutate nothing.
    pub fn restart_lsp(&self, project: ProjectHandle) -> ScodeResult<()> {
        let (root, recipes, docs, doc_handles, old_client) = {
            let mut state = self.state.lock();
            let (root, recipes) = {
                let proj = state
                    .projects
                    .get(&project)
                    .ok_or_else(|| not_found("project"))?;
                if proj.detached || !state.trust.is_trusted(&proj.root) {
                    return Err(ScodeError::new(
                        ErrorCode::Permission,
                        "LSP restart requires a trusted project",
                    ));
                }
                if !state.settings.lsp_enabled {
                    return Err(ScodeError::new(
                        ErrorCode::Unsupported,
                        "LSP disabled by settings (lsp.enabled=false)",
                    ));
                }
                (proj.root.clone(), proj.recipes.clone())
            };
            for entry in state.docs.values_mut().filter(|d| d.project == project) {
                entry.last_diagnostics_generation = 0;
            }
            let old_client = state
                .projects
                .get_mut(&project)
                .and_then(|proj| proj.client.take());
            let mut docs = Vec::new();
            let mut doc_handles = Vec::new();
            for entry in state.docs.values().filter(|d| d.project == project) {
                doc_handles.push(entry.handle);
                if let Some(lang) = &entry.language_name {
                    docs.push((
                        entry.doc_id,
                        entry.path.clone(),
                        lang.clone(),
                        entry.doc.text(),
                    ));
                }
            }
            (root, recipes, docs, doc_handles, old_client)
        };
        if !doc_handles.is_empty() {
            self.hub.cancel_for_docs(&doc_handles);
        }
        if let Some(old_client) = &old_client {
            self.shutdown_client_blocking(old_client);
        }
        let fresh = self.make_client(&root, &recipes)?;
        let attached = {
            let mut state = self.state.lock();
            let live = state.project_live_trusted(project);
            match state.projects.get_mut(&project) {
                Some(proj) if live && proj.client.is_none() => {
                    proj.client = Some(fresh.clone());
                    proj.trusted = true;
                    true
                }
                Some(proj) => {
                    proj.trusted = live;
                    false
                }
                None => false,
            }
        };
        if !attached {
            self.shutdown_client_blocking(&fresh);
            let exists = self.state.lock().projects.contains_key(&project);
            return Err(if exists {
                ScodeError::new(ErrorCode::Permission, "trust revoked during LSP restart")
            } else {
                not_found("project")
            });
        }
        for (doc_id, path, lang, text) in &docs {
            let uri = scode_lsp::features::path_to_file_uri(path);
            let _ = fresh.open_document(*doc_id, &uri, lang, text);
        }
        self.hub.notify_poll();
        Ok(())
    }

    /// Recipe rows for a project's languages: which servers
    /// exist and whether their binary resolves. Never spawns;
    /// untrusted projects still list.
    pub fn lsp_recipes(&self, project: ProjectHandle) -> ScodeResult<Vec<RecipeInfo>> {
        let recipes = {
            let state = self.state.lock();
            let proj = state
                .projects
                .get(&project)
                .ok_or_else(|| not_found("project"))?;
            proj.recipes.clone()
        };
        let mut out = Vec::new();
        for recipe in recipes.all() {
            let available = matches!(
                recipes.status_of(&recipe.id, &[]),
                Some(scode_lsp::router::RecipeStatus::Installed(_))
            );
            let install_command = recipe
                .install
                .get(std::env::consts::OS)
                .or_else(|| recipe.install.get("linux"))
                .or_else(|| recipe.install.values().next())
                .map(|hint| hint.to_string());
            for language in &recipe.languages {
                out.push(RecipeInfo {
                    language: language.to_string(),
                    display_name: recipe.name.to_string(),
                    available,
                    install_command: install_command.clone(),
                });
            }
        }
        Ok(out)
    }

    /// Overrides the language of one document (syntax +
    /// LSP routing), persisted in `TabState.language_override`
    /// and re-applied on session restore. `plaintext` clears
    /// syntax and LSP routing. Unknown ids refuse `E_PARSE`.
    pub fn set_language(
        &self,
        project: ProjectHandle,
        doc: DocHandle,
        lang: &str,
    ) -> ScodeResult<()> {
        let mut state = self.state.lock();
        {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            if entry.project != project {
                return Err(not_found("document in project"));
            }
        }
        if !known_language(&state, project, lang) {
            return Err(parse_detail(format!(
                "unknown language id {lang:?} (no syntax pack or LSP recipe)"
            )));
        }
        if let Some(entry) = state.docs.get_mut(&doc) {
            entry.tab_state.language_override = Some(lang.to_string());
        }
        apply_language_override_locked(&mut state, doc, Some(lang))?;
        persist_session_locked(&mut state, project);
        Ok(())
    }

    /// Prepares a rename at a UTF-16 offset (async): the
    /// server's `prepareRename` when it advertises
    /// `prepareProvider`, else the word at the cursor
    /// computed locally under the same validation.
    pub fn prepare_rename(
        &self,
        project: ProjectHandle,
        doc: DocHandle,
        utf16_offset: u32,
    ) -> ScodeResult<PendingRequest<PrepareRename>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let (pos, text) = {
            let state = self.state.lock();
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            if entry.project != project {
                return Err(not_found("document in project"));
            }
            (entry.doc.utf16_to_line_col(utf16_offset)?, entry.doc.text())
        };
        let timeout = self.state.lock().request_timeout;
        let reg = register::<PrepareRename>(self, doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        self.runtime().spawn(async move {
            let mut result: ScodeResult<PrepareRename> = async {
                wait_ready(&client, &recipes, &lang, timeout, &flag).await?;
                let server = client.prepare_rename(doc_id, pos).await?;
                match server {
                    Some(out) => prepare_from_server(&text, &out.range, out.placeholder.as_deref()),
                    None => fallback_prepare(&text, utf16_offset),
                }
            }
            .await;
            let cancelled_stamp = if result.is_ok() {
                let rev_fresh =
                    state_arc.lock().docs.get(&doc).map(|e| e.doc.revision()) == Some(rev);
                let cancelled_now = hub.is_cancelled(req_id);
                if cancelled_now || !rev_fresh {
                    result = Err(ScodeError::cancelled());
                }
                cancelled_now
            } else {
                hub.is_cancelled(req_id)
            };
            let completed = match &result {
                Ok(v) => CompletedResult::PrepareRename(v.clone()),
                Err(e) => CompletedResult::Error(e.clone()),
            };
            let _ = tx.send(result);
            hub.push(RawCompleted {
                request: req_id,
                doc,
                rev,
                effective_rev: rev,
                cancelled: cancelled_stamp,
                applied: false,
                result: completed,
            });
        });
        Ok(pending)
    }

    /// Symbol rename with preview support (async). With
    /// `dry_run` nothing is applied: the outcome and the
    /// `Completed::RenamePreview` event carry the count of
    /// editable occurrences in the server plan.
    pub fn rename_symbol_with_opts(
        &self,
        doc: DocHandle,
        pos: LineCol,
        new_name: &str,
        opts: RenameOpts,
    ) -> ScodeResult<PendingRequest<RenameOutcome>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let timeout = self.state.lock().request_timeout;
        let reg = register::<RenameOutcome>(self, doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        let new_name = new_name.to_string();
        self.runtime().spawn(async move {
            let mut applied = false;
            let mut in_apply = false;
            let mut result: ScodeResult<RenameOutcome> = async {
                wait_ready(&client, &recipes, &lang, timeout, &flag).await?;
                let fut = client.rename(doc_id, pos, &new_name);
                let plan = tokio::select! {
                    biased;
                    _ = cancel_wait(flag.clone()) => return Err(ScodeError::cancelled()),
                    v = fut => v?,
                };
                if flag.is_set() {
                    return Err(ScodeError::cancelled());
                }
                let mut state = state_arc.lock();
                let project = {
                    let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
                    if entry.doc.revision() != rev {
                        return Err(ScodeError::cancelled());
                    }
                    entry.project
                };
                if opts.dry_run {
                    let count = plan
                        .ops()
                        .iter()
                        .map(|op| match op {
                            PlannedOp::Edit { edits_desc, .. } => edits_desc.len(),
                            _ => 0,
                        })
                        .sum();
                    return Ok(RenameOutcome::Preview { count });
                }
                in_apply = true;
                let applied_result =
                    apply_plan_locked(&mut state, project, &plan, EditOrigin::Rename);
                match applied_result {
                    Ok(report) => {
                        applied = true;
                        Ok(RenameOutcome::Applied { report })
                    }
                    Err(e) => Err(e),
                }
            }
            .await;
            let surface_error =
                in_apply && matches!(&result, Err(e) if e.code != ErrorCode::Cancelled);
            let effective_rev = if result.is_ok() || surface_error {
                state_arc
                    .lock()
                    .docs
                    .get(&doc)
                    .map(|e| e.doc.revision())
                    .unwrap_or(rev)
            } else {
                rev
            };
            let cancelled_stamp = if result.is_ok() && applied {
                hub.forget(req_id);
                false
            } else if result.is_ok() {
                let cur = state_arc.lock().docs.get(&doc).map(|e| e.doc.revision());
                let cancelled_now = hub.is_cancelled(req_id);
                if cancelled_now || cur != Some(effective_rev) {
                    result = Err(ScodeError::cancelled());
                }
                cancelled_now
            } else {
                hub.is_cancelled(req_id)
            };
            let applied_stamp = applied && result.is_ok();
            let completed = match &result {
                Ok(RenameOutcome::Applied { report }) => CompletedResult::Rename(report.clone()),
                Ok(RenameOutcome::Preview { count }) => {
                    CompletedResult::RenamePreview { count: *count }
                }
                Err(e) => CompletedResult::Error(e.clone()),
            };
            let _ = tx.send(result);
            hub.push(RawCompleted {
                request: req_id,
                doc,
                rev,
                effective_rev,
                cancelled: cancelled_stamp,
                applied: applied_stamp,
                result: completed,
            });
        });
        Ok(pending)
    }

    /// Starts a streamed workspace search: rows arrive as
    /// `AppEvent::SearchRows` through `poll_events` in
    /// exactly the batch emission order. At most 64 row
    /// chunks queue ahead of the poller (the pool's own
    /// inflight-file cap applies beneath that).
    pub fn search_workspace_streamed(
        &self,
        project: ProjectHandle,
        q: &TextQuery,
    ) -> ScodeResult<SearchHandle> {
        let (index, root, dirty, effective) = {
            let mut state = self.state.lock();
            crate::shared::drain_all_shared_locked(&mut state);
            let proj = state
                .projects
                .get(&project)
                .ok_or_else(|| not_found("project"))?;
            let mut dirty: Vec<(PathBuf, String)> = state
                .docs
                .values()
                .filter(|d| d.project == project && d.doc.is_dirty())
                .map(|d| (d.path.clone(), d.doc.text()))
                .collect();
            dirty.sort_by(|a, b| a.0.cmp(&b.0));
            (
                proj.index.clone(),
                proj.root.clone(),
                dirty,
                effective_query(q, &state.settings),
            )
        };
        effective.validate().map_err(ensure_detail)?;
        let token = scode_search::CancelToken::new();
        let (tx, rx) = mpsc::sync_channel::<SearchStreamMsg>(64);
        let handle = {
            let mut state = self.state.lock();
            if !state.projects.contains_key(&project) {
                return Err(not_found("project"));
            }
            let handle = SearchHandle::new(state.next_search);
            state.next_search = state.next_search.saturating_add(1);
            state.searches.insert(
                handle,
                SearchStream {
                    project,
                    token: token.clone(),
                    rx,
                },
            );
            handle
        };
        let hub = self.hub.clone();
        let spawned = scode_proto::thread_names::spawn_named("scode-search-stream", move || {
            let mut sink = StreamSink {
                tx: tx.clone(),
                hub: hub.clone(),
                dirty_paths: dirty.iter().map(|(path, _)| path.clone()).collect(),
                delivered: 0,
                stopped: false,
            };
            let _ = run_stream(
                index.as_deref(),
                &root,
                &effective,
                &dirty,
                &token,
                &mut sink,
            );
            let _ = tx.send(SearchStreamMsg::Done);
            hub.notify_poll();
        });
        if let Err(e) = spawned {
            self.state.lock().searches.remove(&handle);
            return Err(ScodeError::new(
                ErrorCode::Internal,
                format!("search thread spawn: {e}"),
            ));
        }
        Ok(handle)
    }

    /// Cancels a streamed search (idempotent while live).
    /// The handle stays registered until its `done` rows
    /// drain, then is forgotten. Returns false for unknown
    /// or finished handles.
    #[must_use]
    pub fn cancel_search(&self, handle: SearchHandle) -> bool {
        let token = {
            let state = self.state.lock();
            state
                .searches
                .get(&handle)
                .map(|stream| stream.token.clone())
        };
        match token {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    /// Clears persistent index state (frecency/query history) for a
    /// project; the in-memory file list keeps working.
    pub fn clear_index(&self, project: ProjectHandle) -> ScodeResult<()> {
        let state = self.state.lock();
        let proj = state
            .projects
            .get(&project)
            .ok_or_else(|| crate::features::not_found("project"))?;
        if let Some(index) = &proj.index {
            index.reset_persistent()?;
        }
        Ok(())
    }

    /// Converts a `file://` URI from an LSP result into a path.
    pub fn uri_to_path(&self, uri: &str) -> ScodeResult<PathBuf> {
        scode_lsp::features::uri_to_path(uri)
    }

    /// Opens a document outside every project root (or
    /// read-only inside one): saves refuse `E_PERMISSION`,
    /// no LSP client attaches, and the file is watched
    /// individually when it lives in a synthetic detached
    /// project. Buffer edits are allowed but unsaveable.
    pub fn open_document_read_only(&self, path: &Path) -> ScodeResult<DocHandle> {
        let resolved = canon(path);
        let meta = {
            let state = self.state.lock();
            state.fs.metadata(&resolved)?
        };
        if !meta.is_file {
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("{} is not a file", resolved.display()),
            ));
        }
        let parent = resolved
            .parent()
            .map(|p| p.to_path_buf())
            .ok_or_else(|| not_found("parent directory"))?;
        let (handle, fresh_detached) = {
            let mut state = self.state.lock();
            if let Some(existing) = state.docs.values().find(|d| d.path == resolved) {
                return Ok(existing.handle);
            }
            state.readonly_paths.insert(resolved.clone());
            if let Some(proj) = state
                .projects
                .values()
                .find(|p| !p.detached && resolved.starts_with(&p.root))
            {
                (proj.handle, None)
            } else if let Some(proj) = state
                .projects
                .values()
                .find(|p| p.detached && p.detached_file.as_deref() == Some(resolved.as_path()))
            {
                (proj.handle, None)
            } else {
                let handle = ProjectHandle::new(state.next_project);
                state.next_project = state.next_project.saturating_add(1);
                state.projects.insert(
                    handle,
                    crate::state::ProjectState {
                        handle,
                        root: parent.clone(),
                        trusted: false,
                        index: None,
                        engine: scode_index::EngineId::Ignore,
                        watcher: None,
                        index_watch: None,
                        client: None,
                        recipes: self.default_recipes(),
                        index_partial_emitted: false,
                        index_complete_emitted: false,
                        last_status: None,
                        pending_fs_events: std::collections::VecDeque::new(),
                        pending_fs_batch: None,
                        session_last_write: None,
                        session_dirty: false,
                        window_layout: None,
                        detached: true,
                        detached_file: Some(resolved.clone()),
                    },
                );
                (handle, Some(resolved.clone()))
            }
        };
        let doc = {
            let mut state = self.state.lock();
            match crate::project::open_document_locked(&mut state, handle, &resolved, true) {
                Ok(doc) => doc,
                Err(e) => {
                    crate::state::refresh_readonly_path(&mut state, &resolved);
                    return Err(e);
                }
            }
        };
        if let Some(file) = fresh_detached {
            let state_arc = self.state.clone();
            let hub = self.hub.clone();
            let _ = scode_proto::thread_names::spawn_named("scode-app-ro-watch", move || {
                if let Ok(watcher) = scode_workspace::Watcher::new_single_file(&file, &[]) {
                    let mut state = state_arc.lock();
                    let mut installed = false;
                    if let Some(proj) = state.projects.get_mut(&handle)
                        && proj.detached
                        && proj.detached_file.as_deref() == Some(file.as_path())
                        && proj.watcher.is_none()
                    {
                        proj.watcher = Some(watcher);
                        installed = true;
                    }
                    if installed {
                        let mirror_hash = state
                            .docs
                            .values()
                            .find(|d| d.project == handle && d.path == file)
                            .map(|d| d.file_state.disk_hash);
                        if let Some(mirror_hash) = mirror_hash {
                            let event_kind =
                                match state.fs.read(&file, crate::project::MAX_DOC_BYTES) {
                                    Ok(bytes) => {
                                        if hash_bytes(bytes.as_slice()) == mirror_hash {
                                            None
                                        } else {
                                            Some(FsEventKind::Modified)
                                        }
                                    }
                                    Err(e) if e.code == ErrorCode::NotFound => {
                                        Some(FsEventKind::Removed)
                                    }
                                    Err(_) => None,
                                };
                            if let Some(kind) = event_kind {
                                let seq = if state
                                    .projects
                                    .get(&handle)
                                    .is_some_and(|p| p.pending_fs_events.is_empty())
                                {
                                    state.fs_batch_seq = state.fs_batch_seq.saturating_add(1);
                                    Some(state.fs_batch_seq)
                                } else {
                                    None
                                };
                                if let Some(proj) = state.projects.get_mut(&handle) {
                                    if seq.is_some() {
                                        proj.pending_fs_batch = seq;
                                    }
                                    proj.pending_fs_events.push_back(FsEvent {
                                        kind,
                                        path: file.clone(),
                                        old_path: None,
                                    });
                                }
                            }
                        }
                    }
                    drop(state);
                    hub.notify_poll();
                }
            });
        }
        Ok(doc)
    }
}

pub(crate) fn known_language(state: &AppState, project: ProjectHandle, lang: &str) -> bool {
    !lang.is_empty()
        && (lang == "plaintext"
            || state.registry.by_name(lang).is_some()
            || state.projects.get(&project).is_some_and(|proj| {
                proj.recipes
                    .all()
                    .iter()
                    .any(|recipe| recipe.languages.iter().any(|l| l.as_ref() == lang))
            }))
}

pub(crate) fn apply_language_override_locked(
    state: &mut AppState,
    doc: DocHandle,
    lang: Option<&str>,
) -> ScodeResult<()> {
    let (doc_id, path, project, text) = {
        let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        (
            entry.doc_id,
            entry.path.clone(),
            entry.project,
            entry.doc.text(),
        )
    };
    if let Some(name) = lang
        && !known_language(state, project, name)
    {
        return Err(parse_detail(format!(
            "unknown language id {name:?} (no syntax pack or LSP recipe)"
        )));
    }
    let registry = state.registry.clone();
    let (language_name, syntax_id) = match lang {
        None | Some("plaintext") => (None, None),
        Some(name) => {
            let id = registry.by_name(name);
            (Some(name.to_string()), id)
        }
    };
    let syntax = match syntax_id {
        Some(id) => scode_syntax::Document::open(&registry, id, &text).ok(),
        None => None,
    };
    let client = state.live_client(project);
    if let Some(client) = &client {
        let _ = client.close_document(doc_id);
        if let Some(language) = &language_name {
            let uri = scode_lsp::features::path_to_file_uri(&path);
            let _ = client.open_document(doc_id, &uri, language, &text);
        }
    }
    let entry = state
        .docs
        .get_mut(&doc)
        .ok_or_else(|| not_found("document"))?;
    entry.language_name = language_name;
    entry.syntax_language_id = syntax_id;
    entry.syntax = syntax;
    entry.syntax_stale = false;
    entry.folds_cache = None;
    Ok(())
}

fn slice_utf16(text: &str, start: u32, end: u32) -> String {
    let units: Vec<u16> = text
        .encode_utf16()
        .skip(start as usize)
        .take(end.saturating_sub(start) as usize)
        .collect();
    String::from_utf16_lossy(&units)
}

fn prepare_from_server(
    text: &str,
    range: &scode_proto::LineColRange,
    placeholder: Option<&str>,
) -> ScodeResult<PrepareRename> {
    let coords = scode_doc::DocCoords::new(text);
    let start = coords.line_col_to_utf16(range.start)?;
    let end = coords.line_col_to_utf16(range.end)?;
    let placeholder = match placeholder {
        Some(p) => p.to_string(),
        None => slice_utf16(text, start, end),
    };
    Ok(PrepareRename {
        range: Utf16Range { start, end },
        placeholder,
    })
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn fallback_prepare(text: &str, offset: u32) -> ScodeResult<PrepareRename> {
    let coords = scode_doc::DocCoords::new(text);
    let pos = coords.utf16_to_line_col(offset)?;
    let line = text.lines().nth(pos.line as usize).unwrap_or("");
    let chars: Vec<char> = line.chars().collect();
    let mut col16 = 0u32;
    let mut target: Option<usize> = None;
    for (index, c) in chars.iter().enumerate() {
        let width = u32::try_from(c.len_utf16()).unwrap_or(u32::MAX);
        if pos.column_utf16 < col16 + width {
            target = Some(index);
            break;
        }
        col16 += width;
    }
    let start_index = match target {
        Some(index) if is_word_char(chars[index]) => index,
        Some(_) => {
            return Err(ScodeError::new(
                ErrorCode::Unsupported,
                format!("no renameable word at utf16 offset {offset}"),
            ));
        }
        None => {
            let last = chars.len().checked_sub(1).ok_or_else(|| {
                ScodeError::new(
                    ErrorCode::Unsupported,
                    format!("no renameable word at utf16 offset {offset}"),
                )
            })?;
            if !is_word_char(chars[last]) {
                return Err(ScodeError::new(
                    ErrorCode::Unsupported,
                    format!("no renameable word at utf16 offset {offset}"),
                ));
            }
            last
        }
    };
    let mut start = start_index;
    while start > 0 && is_word_char(chars[start - 1]) {
        start -= 1;
    }
    let mut end = start_index + 1;
    while end < chars.len() && is_word_char(chars[end]) {
        end += 1;
    }
    let col_at = |index: usize| -> u32 {
        chars[..index]
            .iter()
            .map(|c| u32::try_from(c.len_utf16()).unwrap_or(0))
            .sum()
    };
    let range_start = LineCol::new(pos.line, col_at(start));
    let range_end = LineCol::new(pos.line, col_at(end));
    Ok(PrepareRename {
        range: Utf16Range {
            start: coords.line_col_to_utf16(range_start)?,
            end: coords.line_col_to_utf16(range_end)?,
        },
        placeholder: chars[start..end].iter().collect(),
    })
}

struct StreamSink {
    tx: mpsc::SyncSender<SearchStreamMsg>,
    hub: Arc<crate::types::CompletedHub>,
    dirty_paths: Vec<PathBuf>,
    delivered: usize,
    stopped: bool,
}

impl StreamSink {
    fn send_rows(&mut self, rows: Vec<FileMatch>) {
        if self.stopped || rows.is_empty() {
            return;
        }
        if self.tx.send(SearchStreamMsg::Rows(rows)).is_err() {
            self.stopped = true;
            return;
        }
        self.hub.notify_poll();
    }
}

impl MatchSink for StreamSink {
    fn on_file(&mut self, _path: &Path) -> bool {
        !self.stopped
    }

    fn on_match(&mut self, m: &FileMatch) -> bool {
        if !self.dirty_paths.contains(&m.path) {
            self.delivered += 1;
        }
        !self.stopped
    }

    fn on_file_done(&mut self, path: &Path, matches: &[FileMatch]) {
        if self.dirty_paths.iter().any(|p| p == path) {
            return;
        }
        self.send_rows(matches.to_vec());
    }
}

fn run_stream(
    index: Option<&dyn scode_index::FileIndex>,
    root: &Path,
    q: &TextQuery,
    dirty: &[(PathBuf, String)],
    token: &scode_search::CancelToken,
    sink: &mut StreamSink,
) -> ScodeResult<()> {
    scode_search::search_text(index, root, q, sink, token, 0)?;
    if q.max_results == 0 || sink.stopped {
        return Ok(());
    }
    let compiled = q.validate()?;
    for (path, text) in dirty {
        if sink.delivered >= q.max_results {
            break;
        }
        let remaining = q.max_results - sink.delivered;
        let mut slice_sink = scode_search::CollectSink::new();
        scode_search::search_slice_compiled(
            path,
            text.as_bytes(),
            &compiled,
            remaining,
            &mut slice_sink,
            token,
        )?;
        sink.delivered += slice_sink.matches.len();
        sink.send_rows(slice_sink.matches);
        if sink.stopped {
            break;
        }
    }
    Ok(())
}
