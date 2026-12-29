use crate::project::{MAX_DOC_BYTES, apply_edits_locked, open_document_locked_opts, save_locked};
use crate::state::{AppState, DocEntry, EncodingInfo};
use crate::types::{
    AppEvent, DirEntry, DirMeta, DocHandle, EditOrigin, ListOpts, OpenOpts, ProjectHandle,
    RecentProject, SaveReport, ShutdownReport, TabState, TrustState,
};
use crate::{
    App, canon, flush_all_sessions_locked, lsp_forward_delta, persist_session_locked,
    resolve_inside,
};
use scode_lsp::features::path_to_file_uri;
use scode_proto::{
    ChangeOrigin, DocDelta, ErrorCode, LineCol, Revision, ScodeError, ScodeResult, TextEdit,
};
use scode_workspace::{
    BackupManager, DocFileState, Encoding, Eol, decode, encode_checked, hash_bytes,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) const MAX_WINDOW_LAYOUT_BYTES: usize = 64 * 1024;
const BINARY_SNIFF_BYTES: usize = 8192;

fn not_found(what: &str) -> ScodeError {
    ScodeError::new(ErrorCode::NotFound, format!("{what} not found"))
}

fn detached_refusal(entry: &DocEntry, action: &str) -> ScodeError {
    ScodeError::conflict(format!(
        "{action} {}: the document is detached (its file was taken by another document); save it under a new path first",
        entry.reported_path().display()
    ))
}

pub(crate) fn is_binary_bytes(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return false;
    }
    let sniff = &bytes[..bytes.len().min(BINARY_SNIFF_BYTES)];
    sniff.contains(&0)
}

pub(crate) fn normalize_eol_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

fn eol_views(raw: &str) -> (Eol, Eol) {
    let bytes = raw.as_bytes();
    let (mut lf, mut crlf, mut cr) = (0usize, 0usize, 0usize);
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                if bytes.get(i + 1) == Some(&b'\n') {
                    crlf += 1;
                    i += 2;
                } else {
                    cr += 1;
                    i += 1;
                }
            }
            b'\n' => {
                lf += 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    let kinds = usize::from(lf > 0) + usize::from(crlf > 0) + usize::from(cr > 0);
    let detected = if kinds > 1 {
        Eol::Mixed
    } else if crlf > 0 {
        Eol::Crlf
    } else if cr > 0 {
        Eol::Cr
    } else {
        Eol::Lf
    };
    let dominant = if crlf > lf && crlf >= cr {
        Eol::Crlf
    } else if cr > lf && cr > crlf {
        Eol::Cr
    } else {
        Eol::Lf
    };
    (detected, dominant)
}

fn encoding_error(detail: String) -> ScodeError {
    ScodeError::new(ErrorCode::Encoding, detail)
}

pub(crate) fn decode_as_encoding(
    bytes: &[u8],
    encoding: Encoding,
) -> ScodeResult<(String, bool, Eol, Eol)> {
    let (raw, bom) = match encoding {
        Encoding::Utf8 | Encoding::Utf8Bom => {
            let has_bom = bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
            let rest = if has_bom { &bytes[3..] } else { bytes };
            let text = std::str::from_utf8(rest)
                .map_err(|e| encoding_error(format!("bytes are not valid UTF-8: {e}")))?;
            (text.to_string(), has_bom)
        }
        Encoding::Latin1 => (
            bytes.iter().map(|b| char::from(*b)).collect::<String>(),
            false,
        ),
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let little = encoding == Encoding::Utf16Le;
            let bom_prefix: &[u8] = if little { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] };
            let has_bom = bytes.starts_with(bom_prefix);
            let rest = if has_bom { &bytes[2..] } else { bytes };
            if !rest.len().is_multiple_of(2) {
                return Err(encoding_error(format!(
                    "UTF-16 byte length {} is odd",
                    rest.len()
                )));
            }
            let units = rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| {
                    if little {
                        u16::from_le_bytes(*pair)
                    } else {
                        u16::from_be_bytes(*pair)
                    }
                })
                .collect::<Vec<u16>>();
            let mut text = String::with_capacity(units.len());
            for ch in char::decode_utf16(units) {
                match ch {
                    Ok(ch) => text.push(ch),
                    Err(_) => {
                        return Err(encoding_error(
                            "bytes are not well-formed UTF-16 (unpaired surrogate)".to_string(),
                        ));
                    }
                }
            }
            (text, has_bom)
        }
        Encoding::Guessed => {
            let decoded = decode(bytes);
            return Ok((decoded.text, decoded.bom, decoded.eol, decoded.dominant_eol));
        }
    };
    let (eol, dominant_eol) = eol_views(&raw);
    Ok((normalize_eol_text(&raw), bom, eol, dominant_eol))
}

fn root_of(state: &AppState, project: ProjectHandle) -> ScodeResult<PathBuf> {
    state
        .projects
        .get(&project)
        .map(|proj| proj.root.clone())
        .ok_or_else(|| not_found("project"))
}

fn with_detail(err: ScodeError, detail: String) -> ScodeError {
    if err.detail.is_none() {
        err.with_detail(detail)
    } else {
        err
    }
}

fn pending_conflict(pending: bool) -> Option<ScodeError> {
    pending.then(|| {
        ScodeError::conflict(
            "editor value is ahead of the mirror (pending); drain via document_edited first",
        )
    })
}

impl App {
    /// Lists one directory level for the explorer: directories
    /// first, then name-sorted; hidden and ignored entries are
    /// filtered per `opts`; symlinks are listed without being
    /// followed. A missing directory is `E_NOT_FOUND` and a path
    /// outside the project root is `E_PERMISSION`.
    pub fn list_dir(
        &self,
        project: ProjectHandle,
        path: &Path,
        opts: &ListOpts,
    ) -> ScodeResult<Vec<DirEntry>> {
        let (root_c, fs, resolved, files_exclude) = {
            let state = self.state.lock();
            let root = root_of(&state, project)?;
            let resolved = resolve_inside(&root, path)?;
            (
                canon(&root),
                state.fs.clone(),
                resolved,
                state.settings.files_exclude.clone(),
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
        let filter = crate::listdir::ListFilter::new(&root_c, &resolved, opts, &files_exclude);
        let raw_entries = fs.read_dir(&resolved)?;
        let mut entries: Vec<DirEntry> = Vec::new();
        for entry in raw_entries {
            let rel = entry.path.strip_prefix(&root_c).unwrap_or(&entry.path);
            if !filter.accepts_raw(
                &entry.path,
                rel,
                entry.file_name.as_encoded_bytes(),
                entry.is_dir,
            ) {
                continue;
            }
            let (len, modified_ms) =
                std::fs::symlink_metadata(&entry.path).map_or((0, None), |meta| {
                    let len = if entry.is_dir { 0 } else { meta.len() };
                    let modified_ms = meta.modified().ok().and_then(|t| {
                        t.duration_since(std::time::UNIX_EPOCH)
                            .ok()
                            .and_then(|d| u64::try_from(d.as_millis()).ok())
                    });
                    (len, modified_ms)
                });
            entries.push(DirEntry {
                path: entry.path,
                name: entry.file_name.to_string_lossy().into_owned(),
                is_dir: entry.is_dir,
                len,
                modified_ms,
                meta: Some(DirMeta { len, modified_ms }),
            });
        }
        entries.sort_by(crate::listdir::cmp_entries);
        Ok(entries)
    }

    /// Converts a UTF-16 offset to a UTF-8 byte offset against
    /// the mirror. End-of-text is allowed; anything beyond (or
    /// splitting a surrogate pair) is `E_PARSE` with detail. A
    /// pending editor echo is `E_CONFLICT`.
    pub fn utf16_to_byte(&self, doc: DocHandle, off: u32) -> ScodeResult<u32> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        if let Some(err) = pending_conflict(entry.doc.pending()) {
            return Err(err);
        }
        let len16 = entry.doc.len_utf16();
        entry
            .doc
            .utf16_to_byte(off)
            .map_err(|e| with_detail(e, format!("utf16 offset {off}, document length {len16}")))
    }

    /// Converts a UTF-8 byte offset to a UTF-16 offset against
    /// the mirror. End-of-text is allowed; anything beyond (or
    /// not on a char boundary) is `E_PARSE` with detail. A
    /// pending editor echo is `E_CONFLICT`.
    pub fn byte_to_utf16(&self, doc: DocHandle, off: u32) -> ScodeResult<u32> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        if let Some(err) = pending_conflict(entry.doc.pending()) {
            return Err(err);
        }
        let len_bytes = entry.doc.len_bytes();
        entry
            .doc
            .byte_to_utf16(off)
            .map_err(|e| with_detail(e, format!("byte offset {off}, document length {len_bytes}")))
    }

    /// Converts a UTF-8 byte offset to a line/UTF-16-column
    /// position against the mirror. Beyond end-of-text is
    /// `E_PARSE` with detail; a pending editor echo is
    /// `E_CONFLICT`.
    pub fn byte_to_line_col(&self, doc: DocHandle, off: u32) -> ScodeResult<LineCol> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        if let Some(err) = pending_conflict(entry.doc.pending()) {
            return Err(err);
        }
        let len_bytes = entry.doc.len_bytes();
        entry
            .doc
            .byte_to_line_col(off)
            .map_err(|e| with_detail(e, format!("byte offset {off}, document length {len_bytes}")))
    }

    /// Converts a line/UTF-16-column position to a UTF-16
    /// offset against the mirror. A line or column beyond the
    /// document is `E_PARSE` with detail; a pending editor echo
    /// is `E_CONFLICT`.
    pub fn line_col_to_utf16(&self, doc: DocHandle, lc: LineCol) -> ScodeResult<u32> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        if let Some(err) = pending_conflict(entry.doc.pending()) {
            return Err(err);
        }
        let lines = entry.doc.len_lines();
        if lc.line as usize >= lines {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!("line {} exceeds document line count {lines}", lc.line),
            )
            .with_detail(format!("line {}, line count {lines}", lc.line)));
        }
        let line_text = entry
            .doc
            .line_text(lc.line)
            .map_err(|e| with_detail(e, format!("line {}", lc.line)))?;
        let line_len16 = u32::try_from(line_text.encode_utf16().count()).unwrap_or(u32::MAX);
        if lc.column_utf16 > line_len16 {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!(
                    "column {} exceeds line {} length {line_len16}",
                    lc.column_utf16, lc.line
                ),
            )
            .with_detail(format!(
                "line {}, column {}, line length {line_len16}",
                lc.line, lc.column_utf16
            )));
        }
        entry
            .doc
            .line_col_to_utf16(lc)
            .map_err(|e| with_detail(e, format!("line {}, column {}", lc.line, lc.column_utf16)))
    }

    /// Saves the open document to a new path with its encoding
    /// and EOL, then re-paths the open document (same handle and
    /// revision, dirty cleared); the old file is untouched. An
    /// existing target requires `overwrite`; a target outside
    /// the root is `E_PERMISSION`.
    pub fn save_as(
        &self,
        project: ProjectHandle,
        doc: DocHandle,
        path: &Path,
        overwrite: bool,
    ) -> ScodeResult<SaveReport> {
        let mut state = self.state.lock();
        let root = root_of(&state, project)?;
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        if entry.project != project {
            return Err(not_found("document in project"));
        }
        if entry.is_read_only() {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                format!("{} is read-only", entry.reported_path().display()),
            ));
        }
        let entry_path = entry.path.clone();
        let target = resolve_inside(&root, path)?;
        if target == entry_path {
            return save_locked(&mut state, doc, false);
        }
        let (snapshot, shared_was_pending) = {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            let shared = entry.doc.is_shared();
            if !shared && let Some(err) = pending_conflict(entry.doc.pending()) {
                return Err(err);
            }
            let snapshot = entry.doc.snapshot();
            let shared_was_pending = shared && entry.doc.pending();
            (snapshot, shared_was_pending)
        };
        if state
            .docs
            .values()
            .any(|d| d.handle != doc && d.path == target)
        {
            return Err(ScodeError::conflict(format!(
                "save_as target {} is open in another document",
                target.display()
            )));
        }
        let target_meta = state.fs.metadata(&target).ok();
        let existed = target_meta.is_some();
        if let Some(meta) = &target_meta
            && meta.is_dir
        {
            return Err(ScodeError::conflict(format!(
                "save_as target {} is a directory",
                target.display()
            )));
        }
        if existed && !overwrite {
            return Err(ScodeError::conflict(format!(
                "save_as target {} already exists (pass overwrite to replace it)",
                target.display()
            )));
        }
        let (rev, template, save_eol) = {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            (
                snapshot.revision(),
                entry.encoding.decoded_with(snapshot.text().to_string()),
                entry.encoding.save_eol(),
            )
        };
        let bytes = encode_checked(&template, save_eol, false)?;
        if let Some(parent) = target.parent() {
            state.fs.create_dir_all(parent)?;
        }
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if existed {
            let original = state.fs.read(&target, MAX_DOC_BYTES)?.as_slice().to_vec();
            let backups = BackupManager::new(state.paths.backups_dir());
            backups.backup_before_first_write(&target, &original, now_secs)?;
        }
        let report =
            state
                .fs
                .write_atomic(&target, &bytes, scode_workspace::WriteOptions::default())?;
        if existed {
            let backups = BackupManager::new(state.paths.backups_dir());
            let _ = backups.mark_saved(&target, now_secs);
        }
        let binary = is_binary_bytes(&bytes);
        let (lang, doc_id, old_path, marked) = {
            let entry = state
                .docs
                .get_mut(&doc)
                .ok_or_else(|| not_found("document"))?;
            let old_path = entry.path.clone();
            entry.path = target.clone();
            entry.path_is_symlink = target_meta.is_some_and(|meta| meta.is_symlink);
            let mut file_state = DocFileState::from_disk_with_edges(
                target.clone(),
                report.hash,
                scode_workspace::edge_hashes(&bytes),
                report.modified,
            );
            file_state.disk_len = Some(report.bytes_written);
            entry.file_state = file_state;
            let marked = entry.doc.mark_saved_current(rev);
            entry.clear_code_actions();
            entry.backup = None;
            entry.move_prompt = crate::state::MovePrompt::None;
            entry.detached_origin = None;
            entry.binary = binary;
            (entry.language_name.clone(), entry.doc_id, old_path, marked)
        };
        if shared_was_pending && !marked {
            crate::shared::drain_shared_doc_locked(&mut state, doc);
        }
        let len16 = state
            .docs
            .get(&doc)
            .map(|e| e.doc.len_utf16())
            .unwrap_or_default();
        crate::state::refresh_readonly_path(&mut state, &old_path);
        crate::state::refresh_readonly_path(&mut state, &target);
        if let Some(client) = state.live_client(project) {
            let _ = client.close_document(doc_id);
            if let Some(lang) = &lang {
                let uri = path_to_file_uri(&target);
                let saved_text = state
                    .docs
                    .get(&doc)
                    .map(|e| e.doc.text())
                    .unwrap_or_default();
                let _ = client.open_document(doc_id, &uri, lang, &saved_text);
                let realign = DocDelta::new(
                    doc_id,
                    Revision::ZERO,
                    rev,
                    ChangeOrigin::Resync,
                    scode_proto::EditList::new(),
                    len16,
                );
                let _ = client.did_change(&realign);
            }
        }
        if let Some(proj) = state.projects.get(&project)
            && let Some(index) = &proj.index
        {
            index.record_open(&target);
        }
        persist_session_locked(&mut state, project);
        Ok(SaveReport {
            path: target,
            bytes_written: report.bytes_written,
            hash: report.hash,
            revision: rev,
            overwrote_external: existed,
            consented: existed && overwrite,
        })
    }

    /// Re-decodes a clean document from disk with the chosen
    /// encoding under the same handle (new revision,
    /// `DocumentReloaded` event, encoding kept for later
    /// saves). A dirty document is `E_CONFLICT` with nothing
    /// changed; undecodable bytes are `E_ENCODING` with the
    /// document untouched.
    pub fn reopen_with_encoding(
        &self,
        project: ProjectHandle,
        doc: DocHandle,
        encoding: Encoding,
    ) -> ScodeResult<DocHandle> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let path = {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            if entry.project != project {
                return Err(not_found("document in project"));
            }
            if entry.is_detached() {
                return Err(detached_refusal(entry, "reopen_with_encoding"));
            }
            if entry.doc.pending() || entry.doc.is_dirty() {
                return Err(ScodeError::conflict(
                    "reopen_with_encoding requires a clean document (save or discard changes first)",
                ));
            }
            entry.path.clone()
        };
        let bytes = state.fs.read(&path, MAX_DOC_BYTES)?.as_slice().to_vec();
        let (raw_text, bom, guessed_label, eol, dominant_eol, store_encoding) =
            if encoding == Encoding::Guessed {
                let decoded = decode(&bytes);
                let guessed_label = decoded.guessed_label.clone();
                (
                    decoded.text,
                    decoded.bom,
                    guessed_label,
                    decoded.eol,
                    decoded.dominant_eol,
                    decoded.encoding,
                )
            } else {
                let (text, bom, eol, dominant_eol) = decode_as_encoding(&bytes, encoding)?;
                (text, bom, None, eol, dominant_eol, encoding)
            };
        let hash = hash_bytes(&bytes);
        let disk_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let mtime = state.fs.metadata(&path).ok().and_then(|m| m.modified);
        let binary = is_binary_bytes(&bytes);
        let resync_delta = {
            let entry = state
                .docs
                .get_mut(&doc)
                .ok_or_else(|| not_found("document"))?;
            let pre_text = if entry.syntax.is_some() {
                entry.doc.text()
            } else {
                String::new()
            };
            let resync_text = entry.resync_text(&raw_text, dominant_eol);
            let delta =
                entry
                    .doc
                    .resync(entry.doc_id, &resync_text, ChangeOrigin::ExternalReload)?;
            if entry.syntax.is_some()
                && let Ok(ies) =
                    crate::features::input_edits_for_delta(&pre_text, delta.edits_slice())
                && let Some(syntax) = &mut entry.syntax
            {
                syntax.edited(&ies);
            }
            entry.syntax_stale = true;
            entry.encoding.encoding = store_encoding;
            entry.encoding.bom = bom;
            entry.encoding.lossy = false;
            entry.encoding.eol = eol;
            entry.encoding.dominant_eol = dominant_eol;
            entry.encoding.guessed_label = guessed_label;
            entry.encoding.explicit = true;
            entry.binary = binary;
            entry.file_state.external_write_observed_with_identity(
                hash,
                Some(disk_len),
                scode_workspace::edge_hashes(&bytes),
                mtime,
            );
            entry.move_prompt = crate::state::MovePrompt::None;
            entry.doc.mark_saved_current(delta.to);
            delta
        };
        let rev = resync_delta.to;
        {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            lsp_forward_delta(&state, entry, &resync_delta);
        }
        state
            .events
            .push_back(AppEvent::DocumentReloaded { doc, rev });
        Ok(doc)
    }

    /// Sets the save EOL and returns UTF-16 edits rewriting the
    /// mirror line endings to it for the Editor to apply (the
    /// mirror is updated in step, like `apply_edits`; the next
    /// echo reconciles). No endings to rewrite returns an empty
    /// list and still sets the save EOL.
    pub fn set_eol(
        &self,
        project: ProjectHandle,
        doc: DocHandle,
        eol: Eol,
    ) -> ScodeResult<Vec<TextEdit>> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            if entry.project != project {
                return Err(not_found("document in project"));
            }
            if let Some(err) = pending_conflict(entry.doc.pending()) {
                return Err(err);
            }
        }
        let concrete = if eol == Eol::Mixed { Eol::Lf } else { eol };
        let target = concrete.as_str();
        let text = state
            .docs
            .get(&doc)
            .ok_or_else(|| not_found("document"))?
            .doc
            .text();
        let bytes = text.as_bytes();
        let mut edits: Vec<TextEdit> = Vec::new();
        let mut pos16 = 0u32;
        let mut i = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'\r' => {
                    let is_crlf = bytes.get(i + 1) == Some(&b'\n');
                    let seq_len = if is_crlf { 2 } else { 1 };
                    let seq = if is_crlf { "\r\n" } else { "\r" };
                    if seq != target {
                        edits.push(TextEdit {
                            start_utf16: pos16,
                            end_utf16: pos16 + u32::try_from(seq_len).unwrap_or(0),
                            new_text: target.into(),
                        });
                    }
                    pos16 += u32::try_from(seq_len).unwrap_or(0);
                    i += seq_len;
                }
                b'\n' => {
                    if target != "\n" {
                        edits.push(TextEdit {
                            start_utf16: pos16,
                            end_utf16: pos16 + 1,
                            new_text: target.into(),
                        });
                    }
                    pos16 += 1;
                    i += 1;
                }
                _ => {
                    let ch = text[i..].chars().next().ok_or_else(|| {
                        ScodeError::new(ErrorCode::Internal, "set_eol scan desync")
                    })?;
                    pos16 += ch.len_utf16() as u32;
                    i += ch.len_utf8();
                }
            }
        }
        let applied = apply_edits_locked(&mut state, doc, &edits, EditOrigin::Programmatic)?;
        let entry = state
            .docs
            .get_mut(&doc)
            .ok_or_else(|| not_found("document"))?;
        entry.encoding.eol = eol;
        entry.encoding.dominant_eol = concrete;
        Ok(if entry.doc.is_shared() {
            Vec::new()
        } else {
            applied
        })
    }

    /// Returns the current on-disk text decoded with the
    /// document encoding (Compare view). A missing file is
    /// `E_NOT_FOUND`. This reads the disk, so it is async by
    /// nature.
    pub fn disk_text(&self, project: ProjectHandle, doc: DocHandle) -> ScodeResult<String> {
        let (path, encoding) = {
            let state = self.state.lock();
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            if entry.project != project {
                return Err(not_found("document in project"));
            }
            if entry.is_detached() {
                return Err(ScodeError::new(
                    ErrorCode::NotFound,
                    format!(
                        "{}: the document is detached; it has no file to read from",
                        entry.reported_path().display()
                    ),
                ));
            }
            (entry.path.clone(), entry.encoding.encoding)
        };
        let bytes = {
            let state = self.state.lock();
            state.fs.read(&path, MAX_DOC_BYTES)?.as_slice().to_vec()
        };
        match encoding {
            Encoding::Guessed => Ok(decode(&bytes).text),
            concrete => Ok(decode_as_encoding(&bytes, concrete)?.0),
        }
    }

    /// Restores the offered crash backup over the document
    /// file and reloads a clean mirror (`DocumentReloaded`),
    /// then deletes the backup. A dirty document is
    /// `E_CONFLICT` and nothing changes.
    pub fn restore_backup(&self, project: ProjectHandle, doc: DocHandle) -> ScodeResult<()> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let path = {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            if entry.project != project {
                return Err(not_found("document in project"));
            }
            if entry.is_detached() {
                return Err(detached_refusal(entry, "restore_backup"));
            }
            if entry.doc.pending() || entry.doc.is_dirty() {
                return Err(ScodeError::conflict(
                    "restore_backup requires a clean document (save or discard changes first)",
                ));
            }
            entry.path.clone()
        };
        let Some(info) = find_backup_for(&state, &path)? else {
            if let Some(entry) = state.docs.get_mut(&doc) {
                entry.backup = None;
            }
            return Err(not_found("backup offered for document"));
        };
        let backup_bytes = state
            .fs
            .read(&info.backup_path, MAX_DOC_BYTES)?
            .as_slice()
            .to_vec();
        let backups = BackupManager::new(state.paths.backups_dir());
        backups.restore_backup(&info)?;
        backups.remove_backup(&info.doc_path)?;
        let decoded = decode(&backup_bytes);
        let hash = hash_bytes(&backup_bytes);
        let disk_len = u64::try_from(backup_bytes.len()).unwrap_or(u64::MAX);
        let mtime = state.fs.metadata(&path).ok().and_then(|m| m.modified);
        let binary = is_binary_bytes(&backup_bytes);
        let resync_delta = {
            let entry = state
                .docs
                .get_mut(&doc)
                .ok_or_else(|| not_found("document"))?;
            let pre_text = if entry.syntax.is_some() {
                entry.doc.text()
            } else {
                String::new()
            };
            let resync_text = entry.resync_text(&decoded.text, decoded.dominant_eol);
            let delta =
                entry
                    .doc
                    .resync(entry.doc_id, &resync_text, ChangeOrigin::ExternalReload)?;
            if entry.syntax.is_some()
                && let Ok(ies) =
                    crate::features::input_edits_for_delta(&pre_text, delta.edits_slice())
                && let Some(syntax) = &mut entry.syntax
            {
                syntax.edited(&ies);
            }
            entry.syntax_stale = true;
            entry.encoding = EncodingInfo::from_decoded(&decoded);
            entry.binary = binary;
            entry.backup = None;
            entry.file_state.external_write_observed_with_identity(
                hash,
                Some(disk_len),
                scode_workspace::edge_hashes(&backup_bytes),
                mtime,
            );
            entry.move_prompt = crate::state::MovePrompt::None;
            entry.doc.mark_saved_current(delta.to);
            delta
        };
        let rev = resync_delta.to;
        {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            lsp_forward_delta(&state, entry, &resync_delta);
        }
        state
            .events
            .push_back(AppEvent::DocumentReloaded { doc, rev });
        Ok(())
    }

    /// Deletes the offered crash backup for a document,
    /// leaving the document and its mirror untouched.
    pub fn discard_backup(&self, project: ProjectHandle, doc: DocHandle) -> ScodeResult<()> {
        let mut state = self.state.lock();
        let path = {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            if entry.project != project {
                return Err(not_found("document in project"));
            }
            if entry.is_detached() {
                return Err(detached_refusal(entry, "discard_backup"));
            }
            entry.path.clone()
        };
        if find_backup_for(&state, &path)?.is_none() {
            if let Some(entry) = state.docs.get_mut(&doc) {
                entry.backup = None;
            }
            return Err(not_found("backup offered for document"));
        }
        let backups = BackupManager::new(state.paths.backups_dir());
        backups.remove_backup(&path)?;
        if let Some(entry) = state.docs.get_mut(&doc) {
            entry.backup = None;
        }
        Ok(())
    }

    /// Opens a document with explicit options; a binary file
    /// (NUL in the first 8 KiB, UTF-16 exempt) is refused with
    /// `E_UNSUPPORTED` unless `allow_binary` is set.
    pub fn open_document_with(
        &self,
        project: ProjectHandle,
        path: &Path,
        opts: &OpenOpts,
    ) -> ScodeResult<DocHandle> {
        let mut state = self.state.lock();
        open_document_locked_opts(&mut state, project, path, true, opts)
    }

    /// Stores per-tab UI state for a document; persisted
    /// through the debounced session writer and restored on
    /// open.
    pub fn set_tab_state(
        &self,
        project: ProjectHandle,
        doc: DocHandle,
        tab_state: TabState,
    ) -> ScodeResult<()> {
        let mut state = self.state.lock();
        {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            if entry.project != project {
                return Err(not_found("document in project"));
            }
        }
        if let Some(override_lang) = tab_state.language_override.as_deref()
            && !crate::intel::known_language(&state, project, override_lang)
        {
            let message =
                format!("unknown language id {override_lang:?} (no syntax pack or LSP recipe)");
            return Err(with_detail(
                ScodeError::new(ErrorCode::Parse, message.clone()),
                message,
            ));
        }
        let entry = state
            .docs
            .get_mut(&doc)
            .ok_or_else(|| not_found("document"))?;
        entry.tab_state = tab_state;
        persist_session_locked(&mut state, project);
        Ok(())
    }

    /// Returns the stored per-tab UI state for a document.
    pub fn tab_state(&self, doc: DocHandle) -> ScodeResult<TabState> {
        let state = self.state.lock();
        let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        Ok(entry.tab_state.clone())
    }

    /// Stores the opaque window-layout string for a project
    /// (at most 64 KiB, validated only for size); persisted
    /// through the debounced session writer.
    pub fn set_window_layout(
        &self,
        project: ProjectHandle,
        layout_json: String,
    ) -> ScodeResult<()> {
        if layout_json.len() > MAX_WINDOW_LAYOUT_BYTES {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!(
                    "window layout {} bytes exceeds {MAX_WINDOW_LAYOUT_BYTES} byte cap",
                    layout_json.len()
                ),
            )
            .with_detail(format!(
                "{} bytes over {MAX_WINDOW_LAYOUT_BYTES}",
                layout_json.len() - MAX_WINDOW_LAYOUT_BYTES
            )));
        }
        let mut state = self.state.lock();
        let proj = state
            .projects
            .get_mut(&project)
            .ok_or_else(|| not_found("project"))?;
        proj.window_layout = Some(layout_json);
        persist_session_locked(&mut state, project);
        Ok(())
    }

    /// Returns the stored window-layout string for a project,
    /// when any was set.
    pub fn window_layout(&self, project: ProjectHandle) -> ScodeResult<Option<String>> {
        let state = self.state.lock();
        let proj = state
            .projects
            .get(&project)
            .ok_or_else(|| not_found("project"))?;
        Ok(proj.window_layout.clone())
    }

    /// Returns recent workspaces, newest first (cap 20),
    /// recorded on every successful project open and persisted
    /// in the session store. A root that no longer exists is
    /// still listed; the UI decides.
    #[must_use]
    pub fn recent_projects(&self) -> Vec<RecentProject> {
        self.state.lock().recents.clone()
    }

    /// Clears the recent-workspaces list and persists the change.
    pub fn clear_recent_projects(&self) {
        let mut state = self.state.lock();
        state.recents.clear();
        crate::write_ext_store_locked(&state);
    }

    /// Returns the trust state of `root` from the trust store:
    /// the longest-prefix decision wins, no decision is
    /// `Undecided`, and the result never reports trusted
    /// unless a granting decision applies.
    #[must_use]
    pub fn trust_state(&self, root: &Path) -> TrustState {
        let target = canon(root);
        let state = self.state.lock();
        match state.trust.decision_for(&target) {
            Some((parent, true)) => TrustState::Trusted { parent },
            Some((_, false)) => TrustState::Untrusted,
            None => TrustState::Undecided,
        }
    }

    /// Explicit quit (030 section 7): flushes every session
    /// synchronously, stops language servers within `timeout`
    /// (clients still running at the deadline count as killed
    /// and are dropped with the runtime), then drops the app.
    /// `Drop` keeps the previous best-effort behaviour as the
    /// fallback for apps never shut down explicitly.
    pub fn shutdown(mut self, timeout: Duration) -> ShutdownReport {
        let start = Instant::now();
        let clients: Vec<std::sync::Arc<scode_lsp::client::Client>> = {
            let mut state = self.state.lock();
            flush_all_sessions_locked(&mut state);
            state
                .projects
                .values_mut()
                .filter_map(|proj| proj.client.take())
                .collect()
        };
        let mut servers_stopped = 0usize;
        let mut killed = 0usize;
        if let Some(runtime) = self.runtime.take() {
            if !clients.is_empty() {
                let deadline = start + timeout;
                let runtime_ref = &runtime;
                let stopped = &mut servers_stopped;
                let killed_ref = &mut killed;
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    runtime_ref.block_on(async {
                        for client in &clients {
                            let remaining = deadline.saturating_duration_since(Instant::now());
                            if remaining.is_zero() {
                                *killed_ref += 1;
                                continue;
                            }
                            match tokio::time::timeout(remaining, client.shutdown()).await {
                                Ok(Ok(())) => *stopped += 1,
                                _ => *killed_ref += 1,
                            }
                        }
                    });
                }));
            }
            let remaining = (start + timeout).saturating_duration_since(Instant::now());
            runtime.shutdown_timeout(remaining);
        } else {
            killed = clients.len();
        }
        ShutdownReport {
            servers_stopped,
            killed,
            elapsed_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        }
    }
}

fn find_backup_for(
    state: &AppState,
    doc_path: &Path,
) -> ScodeResult<Option<scode_workspace::BackupInfo>> {
    let backups = BackupManager::new(state.paths.backups_dir());
    let infos = backups.find_newer_backups()?;
    let target = canon(doc_path);
    Ok(infos
        .into_iter()
        .find(|info| canon(&info.doc_path) == target))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit_tmp(label: &str) -> PathBuf {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join("cache/tmp"))
                    .filter(|p| !p.as_os_str().is_empty())
            })
            .unwrap_or_else(|| PathBuf::from("target/w32-unit"));
        let dir = base.join(format!(
            "{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("proj")).expect("unit proj");
        std::fs::create_dir_all(dir.join("storage")).expect("unit storage");
        dir
    }

    #[test]
    fn w32_g2_pending_conversions_conflict() {
        let dir = unit_tmp("w32-g2-pending");
        let root = dir.join("proj");
        std::fs::write(root.join("a.txt"), "hello\n").expect("unit file");
        let app =
            App::new(crate::AppConfig::with_storage_root(dir.join("storage"))).expect("unit app");
        let project = app
            .open_project(&root, crate::types::TrustDecision::Untrusted)
            .expect("unit project");
        let doc = app
            .open_document(project, &root.join("a.txt"))
            .expect("unit doc");
        {
            let mut state = app.state.lock();
            let entry = state.docs.get_mut(&doc).expect("unit entry");
            if let crate::state::DocumentRef::Headless(shadow) = &mut entry.doc {
                shadow.pending = true;
            }
        }
        for err in [
            app.utf16_to_byte(doc, 0)
                .expect_err("pending utf16_to_byte"),
            app.byte_to_utf16(doc, 0)
                .expect_err("pending byte_to_utf16"),
            app.byte_to_line_col(doc, 0)
                .expect_err("pending byte_to_line_col"),
            app.line_col_to_utf16(doc, LineCol::new(0, 0))
                .expect_err("pending line_col_to_utf16"),
        ] {
            assert_eq!(err.code, ErrorCode::Conflict, "{err:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
