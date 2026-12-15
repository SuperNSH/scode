//! Cursor-based capabilities: syntax queries (highlight / folds /
//! brackets) and async LSP features delivered as
//! `PendingRequest<T>` + `AppEvent::Completed` (stale dropped).

use crate::App;
use crate::project::{apply_edits_locked, doc_locked};
use crate::state::{AppState, DocEntry};
use crate::types::{
    CompletedResult, DocHandle, EditOrigin, PendingRequest, RawCompleted, RenameReport,
};
use scode_lsp::client::Client;
use scode_lsp::features::{
    CodeActionOut, CompletionItemOut, DiagnosticOut, HoverOut, IncomingTextEdit, LocationOut,
    PlannedOp, uri_to_path,
};
use scode_proto::{
    ByteRange, ErrorCode, LineCol, LineColRange, RequestId, Revision, ScodeError, ScodeResult,
    TextEdit,
};
use scode_syntax::TokenBatch;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// Ensures the syntax tree matches the mirror (lazy reparse).
fn ensure_syntax(entry: &mut DocEntry) -> ScodeResult<()> {
    if !entry.syntax_stale {
        return Ok(());
    }
    entry.syntax_stale = false;
    if let Some(doc) = &mut entry.syntax {
        let text = entry.shadow.text();
        if doc.reparse(&text).is_err() {
            entry.syntax = None;
        }
    }
    Ok(())
}

fn not_found(what: &str) -> ScodeError {
    ScodeError::new(ErrorCode::NotFound, format!("{what} not found"))
}

/// Pre-validated plan actions (two-phase: validate all, then apply).
enum PreparedAction {
    EditOpen {
        doc: DocHandle,
        edits: Vec<TextEdit>,
    },
    EditClosed {
        path: PathBuf,
        new_bytes: Vec<u8>,
        original: Vec<u8>,
    },
    Create {
        path: PathBuf,
    },
    Delete {
        path: PathBuf,
        original: Vec<u8>,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
}

/// Applies an LSP `ApplyPlan` atomically from the app's side:
/// open documents through the mirror (`apply_edits`), closed
/// files through the workspace fs (encoding-preserving). All
/// validation happens before the first mutation; a mid-apply
/// failure rolls back closed-file actions (open-mirror edits are
/// pre-validated so they do not fail in the apply phase).
pub(crate) fn apply_plan_locked(
    state: &mut AppState,
    plan: &scode_lsp::features::ApplyPlan,
    origin: EditOrigin,
) -> ScodeResult<RenameReport> {
    let mut prepared: Vec<PreparedAction> = Vec::new();
    let mut report = RenameReport::default();
    for op in plan.ops() {
        match op {
            PlannedOp::Edit {
                uri,
                version,
                edits_desc,
            } => {
                let path = uri_to_path(uri)?;
                let path_c = crate::canon(&path);
                let open = state
                    .docs
                    .values()
                    .find(|d| d.path == path_c)
                    .map(|d| d.handle);
                if let Some(doc) = open {
                    let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
                    if entry.shadow.pending {
                        return Err(ScodeError::conflict(
                            "plan edit for a document with pending editor edits",
                        ));
                    }
                    if let Some(expected) = version {
                        let current = i32::try_from(entry.shadow.rev.as_u64())
                            .ok()
                            .and_then(|r| r.checked_add(1));
                        if current != Some(*expected) {
                            return Err(ScodeError::conflict(format!(
                                "version mismatch for {}: plan expects {expected}, current is {current:?}",
                                path.display()
                            )));
                        }
                    }
                    let mut edits: Vec<TextEdit> = Vec::new();
                    // Pair sorted ranges back to their texts.
                    let mut pairs: Vec<(LineColRange, Box<str>)> = edits_desc
                        .iter()
                        .map(|e| (e.range, e.new_text.clone()))
                        .collect();
                    pairs.sort_by_key(|(r, _)| r.start);
                    let mut prev_end = 0u32;
                    for (range, new_text) in &pairs {
                        let s = entry.shadow.line_col_to_utf16(range.start)?;
                        let en = entry.shadow.line_col_to_utf16(range.end)?;
                        if s < prev_end {
                            return Err(ScodeError::invalid_range("overlapping plan edits"));
                        }
                        prev_end = en;
                        edits.push(TextEdit {
                            start_utf16: s,
                            end_utf16: en,
                            new_text: new_text.clone().into(),
                        });
                    }
                    prepared.push(PreparedAction::EditOpen { doc, edits });
                } else {
                    if version.is_some() {
                        return Err(ScodeError::conflict(format!(
                            "versioned edit for closed file {} cannot be verified",
                            path.display()
                        )));
                    }
                    let bytes = state.fs.read(&path_c, crate::project::MAX_DOC_BYTES)?;
                    let original = bytes.as_slice().to_vec();
                    let decoded = scode_workspace::decode(&original);
                    let coords = scode_doc::DocCoords::new(&decoded.text);
                    let mut result = decoded.text.clone();
                    let mut desc: Vec<&IncomingTextEdit> = edits_desc.iter().collect();
                    desc.sort_by_key(|a| std::cmp::Reverse(a.range.start));
                    for e in desc {
                        let s = coords.line_col_to_byte(e.range.start)? as usize;
                        let en = coords.line_col_to_byte(e.range.end)? as usize;
                        if s > en
                            || en > result.len()
                            || !result.is_char_boundary(s)
                            || !result.is_char_boundary(en)
                        {
                            return Err(ScodeError::invalid_range(format!(
                                "plan edit range for {} out of bounds",
                                path.display()
                            )));
                        }
                        result.replace_range(s..en, &e.new_text);
                    }
                    let mut templ = decoded;
                    templ.text = result;
                    let eol = if templ.dominant_eol == scode_workspace::Eol::Mixed {
                        scode_workspace::Eol::Lf
                    } else {
                        templ.dominant_eol
                    };
                    let new_bytes = scode_workspace::encode_checked(&templ, eol, false)?;
                    prepared.push(PreparedAction::EditClosed {
                        path: path_c,
                        new_bytes,
                        original,
                    });
                }
            }
            PlannedOp::Create { uri } => {
                let path_c = crate::canon(&uri_to_path(uri)?);
                if state.fs.metadata(&path_c).is_ok() {
                    return Err(ScodeError::conflict(format!(
                        "file already exists: {}",
                        path_c.display()
                    )));
                }
                prepared.push(PreparedAction::Create { path: path_c });
            }
            PlannedOp::Delete { uri } => {
                let path_c = crate::canon(&uri_to_path(uri)?);
                let bytes = state.fs.read(&path_c, crate::project::MAX_DOC_BYTES)?;
                prepared.push(PreparedAction::Delete {
                    path: path_c,
                    original: bytes.as_slice().to_vec(),
                });
            }
            PlannedOp::Rename { old_uri, new_uri } => {
                let from = crate::canon(&uri_to_path(old_uri)?);
                let to = crate::canon(&uri_to_path(new_uri)?);
                if state.fs.metadata(&to).is_ok() {
                    return Err(ScodeError::conflict(format!(
                        "rename target already exists: {}",
                        to.display()
                    )));
                }
                prepared.push(PreparedAction::Rename { from, to });
            }
        }
    }
    // Apply phase with rollback of closed-file actions.
    let mut applied_closed: Vec<usize> = Vec::new();
    for (idx, action) in prepared.iter().enumerate() {
        let result: ScodeResult<()> = (|| match action {
            PreparedAction::EditOpen { doc, edits } => {
                let applied = apply_edits_locked(state, *doc, edits, origin)?;
                report.open_edits.push((*doc, applied.clone()));
                report.edits_applied = report.edits_applied.saturating_add(applied.len());
                Ok(())
            }
            PreparedAction::EditClosed {
                path, new_bytes, ..
            } => {
                state
                    .fs
                    .write_atomic(path, new_bytes, scode_workspace::WriteOptions::default())?;
                applied_closed.push(idx);
                report.files_edited.push(path.clone());
                Ok(())
            }
            PreparedAction::Create { path } => {
                state
                    .fs
                    .create_new(path, b"", scode_workspace::WriteOptions::default())?;
                applied_closed.push(idx);
                Ok(())
            }
            PreparedAction::Delete { path, .. } => {
                state.fs.remove(path, true)?;
                applied_closed.push(idx);
                Ok(())
            }
            PreparedAction::Rename { from, to } => {
                state.fs.rename(from, to)?;
                applied_closed.push(idx);
                Ok(())
            }
        })();
        if let Err(e) = result {
            // Roll back closed-file actions applied so far, in reverse.
            for done in applied_closed.iter().rev() {
                match &prepared[*done] {
                    PreparedAction::EditClosed { path, original, .. } => {
                        let _ = state.fs.write_atomic(
                            path,
                            original,
                            scode_workspace::WriteOptions::default(),
                        );
                    }
                    PreparedAction::Create { path } => {
                        let _ = state.fs.remove(path, false);
                    }
                    PreparedAction::Delete { path, original } => {
                        let _ = state.fs.write_atomic(
                            path,
                            original,
                            scode_workspace::WriteOptions::default(),
                        );
                    }
                    PreparedAction::Rename { from, to } => {
                        let _ = state.fs.rename(to, from);
                    }
                    PreparedAction::EditOpen { .. } => {}
                }
            }
            return Err(e);
        }
    }
    Ok(report)
}

async fn wait_ready(
    client: &Client,
    recipes: &scode_lsp::router::Recipes,
    lang: &str,
    timeout: Duration,
) -> ScodeResult<()> {
    let servers = recipes.servers_for_language(lang, &[]);
    if servers.is_empty() {
        return Err(ScodeError::new(
            ErrorCode::Unsupported,
            format!("no language server for `{lang}`"),
        ));
    }
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let st = client.status();
        if st.iter().any(|s| {
            servers.iter().any(|id| id.as_ref() == s.server_id.as_ref())
                && s.state == scode_lsp::server::ServerState::Ready
        }) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(
                ScodeError::new(ErrorCode::Lsp, format!("server for `{lang}` not ready"))
                    .with_retryable(true),
            );
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn cancel_wait(flag: Arc<AtomicBool>) {
    loop {
        if flag.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

struct Registration<T> {
    pending: PendingRequest<T>,
    tx: mpsc::Sender<ScodeResult<T>>,
    flag: Arc<AtomicBool>,
}

impl App {
    fn register<T>(&self, doc: DocHandle, rev: Revision) -> Registration<T> {
        let id = {
            let mut state = self.state.lock();
            let id = RequestId::new(state.next_request);
            state.next_request = state.next_request.saturating_add(1);
            id
        };
        let flag = Arc::new(AtomicBool::new(false));
        self.hub
            .cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, flag.clone());
        let (tx, rx) = mpsc::channel();
        Registration {
            pending: PendingRequest::new(id, doc, rev, rx),
            tx,
            flag,
        }
    }

    /// Highlights `range` within `budget` (plain text: an empty
    /// complete batch).
    pub fn highlight(
        &self,
        doc: DocHandle,
        range: ByteRange,
        budget: Duration,
    ) -> ScodeResult<TokenBatch> {
        let mut state = self.state.lock();
        let entry = doc_locked(&mut state, doc)?;
        if entry.syntax.is_none() {
            return Ok(TokenBatch {
                tokens: Vec::new(),
                complete: true,
                next_from: range.end,
            });
        }
        ensure_syntax(entry)?;
        let syntax = entry
            .syntax
            .as_ref()
            .ok_or_else(|| not_found("syntax document"))?;
        Ok(syntax.highlight(range, budget))
    }

    /// Fold ranges for a document (empty for plain text).
    pub fn folds(&self, doc: DocHandle) -> ScodeResult<Vec<ByteRange>> {
        let mut state = self.state.lock();
        let entry = doc_locked(&mut state, doc)?;
        if entry.syntax.is_none() {
            return Ok(Vec::new());
        }
        ensure_syntax(entry)?;
        entry
            .syntax
            .as_ref()
            .ok_or_else(|| not_found("syntax document"))?
            .folds()
    }

    /// Matching bracket pair at a byte offset, if any.
    pub fn bracket_at(
        &self,
        doc: DocHandle,
        offset: u32,
    ) -> ScodeResult<Option<(ByteRange, ByteRange)>> {
        let mut state = self.state.lock();
        let entry = doc_locked(&mut state, doc)?;
        if entry.syntax.is_none() {
            return Ok(None);
        }
        ensure_syntax(entry)?;
        entry
            .syntax
            .as_ref()
            .ok_or_else(|| not_found("syntax document"))?
            .brackets_at(offset)
    }

    /// Whether the server has published diagnostics for a
    /// document at least once (an empty publish counts; this
    /// distinguishes "no diagnostics" from "not published yet").
    #[must_use]
    pub fn has_diagnostics(&self, doc: DocHandle) -> bool {
        let state = self.state.lock();
        let Some(entry) = state.docs.get(&doc) else {
            return false;
        };
        let Some(proj) = state.projects.get(&entry.project) else {
            return false;
        };
        match &proj.client {
            Some(client) => {
                client.has_diagnostics(&scode_lsp::features::path_to_file_uri(&entry.path))
            }
            None => false,
        }
    }

    /// Latest diagnostics for a document (empty when none/LSP off).
    #[must_use]
    pub fn diagnostics(&self, doc: DocHandle) -> Vec<DiagnosticOut> {
        let state = self.state.lock();
        match state.docs.get(&doc) {
            Some(e) => e.last_diagnostics.clone(),
            None => Vec::new(),
        }
    }

    fn lsp_for(
        &self,
        doc: DocHandle,
    ) -> ScodeResult<(
        Arc<Client>,
        scode_proto::DocId,
        String,
        Revision,
        scode_lsp::router::Recipes,
    )> {
        let state = self.state.lock();
        let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        let proj = state
            .projects
            .get(&entry.project)
            .ok_or_else(|| not_found("project"))?;
        let client = proj.client.clone().ok_or_else(|| {
            if proj.trusted {
                ScodeError::new(ErrorCode::Unsupported, "no LSP client configured")
            } else {
                ScodeError::new(ErrorCode::Permission, "LSP disabled (untrusted project)")
            }
        })?;
        let lang = entry.language_name.clone().ok_or_else(|| {
            ScodeError::new(
                ErrorCode::Unsupported,
                "no language server for plain-text document",
            )
        })?;
        Ok((
            client,
            entry.doc_id,
            lang,
            entry.shadow.rev,
            proj.recipes.clone(),
        ))
    }

    /// Completion at a UTF-16 position (async; see PendingRequest).
    pub fn completion(
        &self,
        doc: DocHandle,
        pos: LineCol,
    ) -> ScodeResult<PendingRequest<Vec<CompletionItemOut>>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let timeout = self.state.lock().request_timeout;
        let reg: Registration<Vec<CompletionItemOut>> = self.register(doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        self.runtime.spawn(async move {
            let mut result: ScodeResult<Vec<CompletionItemOut>> = async {
                wait_ready(&client, &recipes, &lang, timeout).await?;
                let fut = client.completion(doc_id, pos);
                tokio::select! {
                    biased;
                    _ = cancel_wait(flag) => Err(ScodeError::cancelled()),
                    v = fut => v,
                }
            }
            .await;
            if result.is_ok() {
                let fresh = !hub.is_cancelled(req_id)
                    && state_arc.lock().docs.get(&doc).map(|e| e.shadow.rev) == Some(rev);
                if !fresh {
                    result = Err(ScodeError::cancelled());
                }
            }
            let completed = match &result {
                Ok(v) => CompletedResult::Completion(v.clone()),
                Err(e) => CompletedResult::Error(e.clone()),
            };
            let _ = tx.send(result);
            hub.push(RawCompleted {
                request: req_id,
                doc,
                rev,
                effective_rev: rev,
                result: completed,
            });
        });
        Ok(pending)
    }

    /// Hover at a UTF-16 position (async).
    pub fn hover(
        &self,
        doc: DocHandle,
        pos: LineCol,
    ) -> ScodeResult<PendingRequest<Option<HoverOut>>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let timeout = self.state.lock().request_timeout;
        let reg: Registration<Option<HoverOut>> = self.register(doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        self.runtime.spawn(async move {
            let mut result: ScodeResult<Option<HoverOut>> = async {
                wait_ready(&client, &recipes, &lang, timeout).await?;
                let fut = client.hover(doc_id, pos);
                tokio::select! {
                    biased;
                    _ = cancel_wait(flag) => Err(ScodeError::cancelled()),
                    v = fut => v,
                }
            }
            .await;
            if result.is_ok() {
                let fresh = !hub.is_cancelled(req_id)
                    && state_arc.lock().docs.get(&doc).map(|e| e.shadow.rev) == Some(rev);
                if !fresh {
                    result = Err(ScodeError::cancelled());
                }
            }
            let completed = match &result {
                Ok(v) => CompletedResult::Hover(v.clone()),
                Err(e) => CompletedResult::Error(e.clone()),
            };
            let _ = tx.send(result);
            hub.push(RawCompleted {
                request: req_id,
                doc,
                rev,
                effective_rev: rev,
                result: completed,
            });
        });
        Ok(pending)
    }

    /// Definition locations at a UTF-16 position (async).
    pub fn definition(
        &self,
        doc: DocHandle,
        pos: LineCol,
    ) -> ScodeResult<PendingRequest<Vec<LocationOut>>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let timeout = self.state.lock().request_timeout;
        let reg: Registration<Vec<LocationOut>> = self.register(doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        self.runtime.spawn(async move {
            let mut result: ScodeResult<Vec<LocationOut>> = async {
                wait_ready(&client, &recipes, &lang, timeout).await?;
                let fut = client.definition(doc_id, pos);
                tokio::select! {
                    biased;
                    _ = cancel_wait(flag) => Err(ScodeError::cancelled()),
                    v = fut => v,
                }
            }
            .await;
            if result.is_ok() {
                let fresh = !hub.is_cancelled(req_id)
                    && state_arc.lock().docs.get(&doc).map(|e| e.shadow.rev) == Some(rev);
                if !fresh {
                    result = Err(ScodeError::cancelled());
                }
            }
            let completed = match &result {
                Ok(v) => CompletedResult::Definition(v.clone()),
                Err(e) => CompletedResult::Error(e.clone()),
            };
            let _ = tx.send(result);
            hub.push(RawCompleted {
                request: req_id,
                doc,
                rev,
                effective_rev: rev,
                result: completed,
            });
        });
        Ok(pending)
    }

    /// Reference locations at a UTF-16 position (async).
    pub fn references(
        &self,
        doc: DocHandle,
        pos: LineCol,
    ) -> ScodeResult<PendingRequest<Vec<LocationOut>>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let timeout = self.state.lock().request_timeout;
        let reg: Registration<Vec<LocationOut>> = self.register(doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        self.runtime.spawn(async move {
            let mut result: ScodeResult<Vec<LocationOut>> = async {
                wait_ready(&client, &recipes, &lang, timeout).await?;
                let fut = client.references(doc_id, pos);
                tokio::select! {
                    biased;
                    _ = cancel_wait(flag) => Err(ScodeError::cancelled()),
                    v = fut => v,
                }
            }
            .await;
            if result.is_ok() {
                let fresh = !hub.is_cancelled(req_id)
                    && state_arc.lock().docs.get(&doc).map(|e| e.shadow.rev) == Some(rev);
                if !fresh {
                    result = Err(ScodeError::cancelled());
                }
            }
            let completed = match &result {
                Ok(v) => CompletedResult::References(v.clone()),
                Err(e) => CompletedResult::Error(e.clone()),
            };
            let _ = tx.send(result);
            hub.push(RawCompleted {
                request: req_id,
                doc,
                rev,
                effective_rev: rev,
                result: completed,
            });
        });
        Ok(pending)
    }

    /// Symbol rename (async): plans via the server, then applies
    /// atomically (open docs via the mirror, closed via fs).
    pub fn rename_symbol(
        &self,
        doc: DocHandle,
        pos: LineCol,
        new_name: &str,
    ) -> ScodeResult<PendingRequest<RenameReport>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let timeout = self.state.lock().request_timeout;
        let reg: Registration<RenameReport> = self.register(doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        let new_name = new_name.to_string();
        self.runtime.spawn(async move {
            let mut result: ScodeResult<RenameReport> = async {
                wait_ready(&client, &recipes, &lang, timeout).await?;
                let fut = client.rename(doc_id, pos, &new_name);
                let plan = tokio::select! {
                    biased;
                    _ = cancel_wait(flag.clone()) => return Err(ScodeError::cancelled()),
                    v = fut => v?,
                };
                if flag.load(Ordering::SeqCst) {
                    return Err(ScodeError::cancelled());
                }
                let mut state = state_arc.lock();
                apply_plan_locked(&mut state, &plan, EditOrigin::Rename)
            }
            .await;
            let effective_rev = if result.is_ok() {
                state_arc
                    .lock()
                    .docs
                    .get(&doc)
                    .map(|e| e.shadow.rev)
                    .unwrap_or(rev)
            } else {
                rev
            };
            if result.is_ok() {
                let cur = state_arc.lock().docs.get(&doc).map(|e| e.shadow.rev);
                if hub.is_cancelled(req_id) || cur != Some(effective_rev) {
                    result = Err(ScodeError::cancelled());
                }
            }
            let completed = match &result {
                Ok(v) => CompletedResult::Rename(v.clone()),
                Err(e) => CompletedResult::Error(e.clone()),
            };
            let _ = tx.send(result);
            hub.push(RawCompleted {
                request: req_id,
                doc,
                rev,
                effective_rev,
                result: completed,
            });
        });
        Ok(pending)
    }

    /// Formats a document (async): applies the server edits to
    /// the mirror and returns them for the Editor.
    pub fn format_document(&self, doc: DocHandle) -> ScodeResult<PendingRequest<Vec<TextEdit>>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let timeout = self.state.lock().request_timeout;
        let reg: Registration<Vec<TextEdit>> = self.register(doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        self.runtime.spawn(async move {
            let mut result: ScodeResult<Vec<TextEdit>> = async {
                wait_ready(&client, &recipes, &lang, timeout).await?;
                let fut = client.formatting(doc_id);
                let incoming: Vec<IncomingTextEdit> = tokio::select! {
                    biased;
                    _ = cancel_wait(flag.clone()) => return Err(ScodeError::cancelled()),
                    v = fut => v?,
                };
                if flag.load(Ordering::SeqCst) {
                    return Err(ScodeError::cancelled());
                }
                if incoming.is_empty() {
                    return Ok(Vec::new());
                }
                let mut state = state_arc.lock();
                let mut pairs: Vec<(LineColRange, Box<str>)> = incoming
                    .into_iter()
                    .map(|e| (e.range, e.new_text))
                    .collect();
                pairs.sort_by_key(|(r, _)| r.start);
                let mut edits: Vec<TextEdit> = Vec::new();
                {
                    let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
                    for (range, new_text) in &pairs {
                        edits.push(TextEdit {
                            start_utf16: entry.shadow.line_col_to_utf16(range.start)?,
                            end_utf16: entry.shadow.line_col_to_utf16(range.end)?,
                            new_text: new_text.clone().into(),
                        });
                    }
                }
                apply_edits_locked(&mut state, doc, &edits, EditOrigin::Format)
            }
            .await;
            let effective_rev = if result.is_ok() {
                state_arc
                    .lock()
                    .docs
                    .get(&doc)
                    .map(|e| e.shadow.rev)
                    .unwrap_or(rev)
            } else {
                rev
            };
            if result.is_ok() {
                let cur = state_arc.lock().docs.get(&doc).map(|e| e.shadow.rev);
                if hub.is_cancelled(req_id) || cur != Some(effective_rev) {
                    result = Err(ScodeError::cancelled());
                }
            }
            let completed = match &result {
                Ok(v) => CompletedResult::Format(v.clone()),
                Err(e) => CompletedResult::Error(e.clone()),
            };
            let _ = tx.send(result);
            hub.push(RawCompleted {
                request: req_id,
                doc,
                rev,
                effective_rev,
                result: completed,
            });
        });
        Ok(pending)
    }

    /// Code actions for a range (async). The offered actions are
    /// remembered per document for `apply_code_action`.
    pub fn code_actions(
        &self,
        doc: DocHandle,
        range: LineColRange,
    ) -> ScodeResult<PendingRequest<Vec<CodeActionOut>>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let timeout = self.state.lock().request_timeout;
        let reg: Registration<Vec<CodeActionOut>> = self.register(doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        self.runtime.spawn(async move {
            let mut result: ScodeResult<Vec<CodeActionOut>> = async {
                wait_ready(&client, &recipes, &lang, timeout).await?;
                let fut = client.code_action(doc_id, range, range.start);
                let actions = tokio::select! {
                    biased;
                    _ = cancel_wait(flag.clone()) => return Err(ScodeError::cancelled()),
                    v = fut => v?,
                };
                if flag.load(Ordering::SeqCst) {
                    return Err(ScodeError::cancelled());
                }
                {
                    let mut state = state_arc.lock();
                    if let Some(entry) = state.docs.get_mut(&doc) {
                        entry.last_code_actions = actions.clone();
                    }
                }
                Ok(actions)
            }
            .await;
            if result.is_ok() {
                let fresh = !hub.is_cancelled(req_id)
                    && state_arc.lock().docs.get(&doc).map(|e| e.shadow.rev) == Some(rev);
                if !fresh {
                    result = Err(ScodeError::cancelled());
                }
            }
            let completed = match &result {
                Ok(v) => CompletedResult::CodeActions(v.clone()),
                Err(e) => CompletedResult::Error(e.clone()),
            };
            let _ = tx.send(result);
            hub.push(RawCompleted {
                request: req_id,
                doc,
                rev,
                effective_rev: rev,
                result: completed,
            });
        });
        Ok(pending)
    }

    /// Applies a previously offered code action by index.
    ///
    /// Limitation (honest): `scode-lsp`'s P0 `CodeActionOut`
    /// carries only title/kind — server edit/command payloads
    /// are dropped by that type, so there is no edit for the app
    /// to apply. A valid index therefore returns an empty edit
    /// list (the bridge executes command actions); an
    /// out-of-range index is `E_PARSE`.
    pub fn apply_code_action(&self, doc: DocHandle, index: usize) -> ScodeResult<Vec<TextEdit>> {
        let state = self.state.lock();
        let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        match entry.last_code_actions.get(index) {
            Some(_) => Ok(Vec::new()),
            None => Err(ScodeError::invalid_range(format!(
                "code action index {index} out of range ({} offered)",
                entry.last_code_actions.len()
            ))),
        }
    }

    /// Cancels a pending request by app request id. Returns
    /// `true` when the request is (still) registered; its
    /// completion surfaces as `StaleDropped`, never `Completed`.
    #[must_use]
    pub fn cancel(&self, req: RequestId) -> bool {
        match self.hub.flag(req) {
            Some(flag) => {
                flag.store(true, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    /// Current LSP server statuses for a project (empty when the
    /// project is unknown or the client was never created).
    #[must_use]
    pub fn lsp_status(
        &self,
        p: crate::types::ProjectHandle,
    ) -> Vec<scode_lsp::server::ServerStatus> {
        let state = self.state.lock();
        match state.projects.get(&p) {
            Some(proj) => match &proj.client {
                Some(c) => c.status(),
                None => {
                    if proj.trusted {
                        Vec::new()
                    } else {
                        vec![scode_lsp::client::Client::restricted_status()]
                    }
                }
            },
            None => Vec::new(),
        }
    }
}
